//! The native build engine (Phase 3.5): rosup builds and tests workspace
//! packages itself instead of calling colcon.
//!
//! Pipeline: package discovery (the caller passes the project's packages)
//! → dependency graph (`topo`) → selection (`selection`) → parallel
//! executor (`executor`) → per package: fingerprint check, build task
//! (built-in, `rosup-task-<type>` subprocess, or the PyO3 bridge), colcon
//! post-install layer, fingerprint save → top-level `setup.*` scripts.
//!
//! The output layout is colcon's: `build/<pkg>/` and an isolated
//! `install/<pkg>/` (or a merged `install/`), so `install/setup.bash`,
//! `ros2 run`, and a later `colcon build` work on it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use thiserror::Error;

use super::executor::{BuildOutcome, BuildResult, BuildSummary, Executor, OnError, ProgressEvent};
use super::fingerprint::{self, Fingerprint, FingerprintInputs};
use super::install_scripts;
use super::selection::{SelectionFilter, apply_selection};
use super::task::output::{self, PackageLog};
use super::task::{self, BuildContext, BuildTask};
use super::topo::{BuildGraph, PackageNode, TopoError};
use crate::package_xml::{Dependency, PackageManifest};
use crate::profile::ResolvedProfile;
use crate::ros_env;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error(transparent)]
    Topo(#[from] TopoError),
    #[error("no packages selected")]
    NothingSelected,
    #[error("{failed} package(s) failed")]
    Failed { failed: usize },
    #[error("failed to write install scripts: {0}")]
    InstallScripts(String),
}

/// What to build and how.
pub struct EngineOptions<'a> {
    pub project_root: &'a Path,
    /// The project's packages with their source directories.
    pub packages: Vec<(PathBuf, PackageManifest)>,
    pub selection: SelectionFilter,
    pub profile: &'a ResolvedProfile,
    /// Environment of the build (base distro, overlays, dep layer).
    pub env: HashMap<String, String>,
    /// One `install/` prefix for all packages instead of `install/<pkg>`.
    pub merge_install: bool,
    pub on_error: OnError,
    /// Packages left out because a dependency outside the workspace did not
    /// build, each with that dependency: counted as skipped in the summary.
    pub blocked: Vec<(String, String)>,
    /// Testing: run a package's failing tests again, up to this many times.
    pub retest_until_pass: usize,
}

impl EngineOptions<'_> {
    fn build_base(&self) -> PathBuf {
        self.profile.build_base(self.project_root)
    }

    fn install_base(&self) -> PathBuf {
        self.profile.install_base(self.project_root)
    }

    fn pkg_prefix(&self, pkg: &str) -> PathBuf {
        if self.merge_install {
            self.install_base()
        } else {
            self.install_base().join(pkg)
        }
    }
}

/// Build the selected packages.
pub fn build(opts: &EngineOptions<'_>) -> Result<BuildSummary, EngineError> {
    run(opts, Verb::Build)
}

/// Test the selected packages (they must have been built).
pub fn test(opts: &EngineOptions<'_>) -> Result<BuildSummary, EngineError> {
    run(opts, Verb::Test)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Verb {
    Build,
    Test,
}

fn names(deps: &[Dependency]) -> impl Iterator<Item = String> + '_ {
    deps.iter().map(|d| d.name.clone())
}

/// A graph node for a package, ordered by its build and run dependencies.
/// With `with_tests`, test dependencies count as build dependencies, as in
/// colcon: a workspace package's tests are built with it (`BUILD_TESTING`
/// is on), so its test dependencies must be built and in its environment
/// first. Dependencies built into the artifact cache skip their tests and
/// pass `false`.
pub fn node_for(dir: &Path, m: &PackageManifest, with_tests: bool) -> PackageNode {
    let d = &m.deps;
    let build_deps: HashSet<String> = names(&d.depend)
        .chain(names(&d.build_depend))
        .chain(names(&d.buildtool_depend))
        .chain(names(&d.build_export_depend))
        .chain(names(&d.test_depend).filter(|_| with_tests))
        .collect();
    let all_deps: HashSet<String> = build_deps
        .iter()
        .cloned()
        .chain(names(&d.exec_depend))
        .chain(names(&d.buildtool_export_depend))
        .collect();
    PackageNode {
        name: m.name.clone(),
        path: dir.to_path_buf(),
        build_type: Some(build_type(dir, m)),
        build_deps,
        all_deps,
    }
}

/// `<export><build_type>`, else guessed from the files like colcon does.
fn build_type(dir: &Path, m: &PackageManifest) -> String {
    if let Some(t) = &m.build_type {
        return t.clone();
    }
    if dir.join("CMakeLists.txt").exists() {
        "ament_cmake".to_owned()
    } else if dir.join("setup.py").exists() {
        "ament_python".to_owned()
    } else {
        "ament_cmake".to_owned()
    }
}

fn run(opts: &EngineOptions<'_>, verb: Verb) -> Result<BuildSummary, EngineError> {
    let all: Vec<PackageNode> = opts
        .packages
        .iter()
        .map(|(dir, m)| node_for(dir, m, true))
        .collect();
    let by_name: HashMap<&str, &PackageNode> = all.iter().map(|n| (n.name.as_str(), n)).collect();
    #[cfg(feature = "pyo3")]
    super::task::pyo3_bridge::set_workspace(all.iter().map(|n| n.path.clone()).collect());
    let runtime_deps: HashMap<&str, Vec<String>> = opts
        .packages
        .iter()
        .map(|(_, m)| {
            let mut deps: Vec<String> = names(&m.deps.depend)
                .chain(names(&m.deps.exec_depend))
                .chain(names(&m.deps.build_export_depend))
                .chain(names(&m.deps.buildtool_export_depend))
                .collect();
            deps.sort();
            deps.dedup();
            (m.name.as_str(), deps)
        })
        .collect();

    // Topological position of every package (for ordering dep prefixes).
    let order: HashMap<String, usize> = BuildGraph::new(all.clone())?
        .drain_sequential()
        .into_iter()
        .enumerate()
        .map(|(i, n)| (n.name, i))
        .collect();

    let selected = apply_selection(&all, &opts.selection);
    if selected.is_empty() {
        return Err(EngineError::NothingSelected);
    }
    let selected_names: Vec<String> = selected.iter().map(|n| n.name.clone()).collect();
    // Tests of one package do not need another's to pass (colcon test runs
    // them all): a failing test must not skip its dependents' tests.
    let selected = if verb == Verb::Test {
        selected
            .into_iter()
            .map(|mut n| {
                n.build_deps.clear();
                n.all_deps.clear();
                n
            })
            .collect()
    } else {
        selected
    };
    let mut graph = BuildGraph::new(selected)?;

    let workers = opts.profile.parallel_jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(std::num::NonZero::get)
            .unwrap_or(1)
    });
    let executor = Executor::new(workers.max(1), opts.on_error);
    let python_version = OnceLock::new();
    let logs = RunLogs::new(opts.project_root, verb);
    if verb == Verb::Build {
        mark_output_dirs(opts)?;
    }

    let build_fn = |node: &PackageNode| -> Result<BuildOutcome, String> {
        let deps = closure(&node.name, &by_name, &order);
        let ctx = context(opts, node, &deps, &runtime_deps, &python_version, verb);
        let task = task::for_build_type(
            node.build_type.as_deref().unwrap_or("ament_cmake"),
            ctx.env.get("PATH").map(String::as_str),
        )
        .map_err(|e| e.to_string())?;
        match verb {
            Verb::Build => build_one(opts, node, &deps, &ctx, task.as_ref(), &logs),
            Verb::Test => {
                if !ctx.build_base.is_dir() {
                    return Err(not_built(opts, &node.name));
                }
                run_logged(&node.name, logs.package(&node.name), false, || {
                    let mut result = task.test(&ctx).map_err(|e| e.to_string());
                    for attempt in 1..=opts.retest_until_pass {
                        if result.is_ok() {
                            break;
                        }
                        eprintln!(
                            "Retest   >>> {} (attempt {} of {})",
                            node.name,
                            attempt + 1,
                            opts.retest_until_pass + 1
                        );
                        result = task.test(&ctx).map_err(|e| e.to_string());
                    }
                    result
                })
                .map(|()| BuildOutcome::Built)
            }
        }
    };
    if verb == Verb::Build {
        note_overrides(opts, &selected_names);
    }
    let started = std::time::SystemTime::now();
    let reporter = Progress::start(verb);
    let mut summary = executor.execute(&mut graph, build_fn, |e| reporter.event(e));
    reporter.stop();
    summary
        .results
        .extend(opts.blocked.iter().map(|(name, dep)| BuildResult::Skipped {
            name: name.clone(),
            reason: format!("dependency {dep} did not build"),
        }));
    print_summary(&summary, verb, &selected_names);
    if verb == Verb::Test {
        print_test_counts(opts, &selected_names, started);
    }

    if verb == Verb::Build {
        write_install_scripts(opts)?;
        warn_leftover_installs(opts, &all);
    }
    if summary.has_failures() {
        return Err(EngineError::Failed {
            failed: summary.failed(),
        });
    }
    Ok(summary)
}

/// Workspace packages `pkg` depends on, transitively, in topological order.
fn closure(
    pkg: &str,
    by_name: &HashMap<&str, &PackageNode>,
    order: &HashMap<String, usize>,
) -> Vec<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut stack: Vec<String> = vec![pkg.to_owned()];
    while let Some(n) = stack.pop() {
        let Some(node) = by_name.get(n.as_str()) else {
            continue;
        };
        for d in &node.all_deps {
            if by_name.contains_key(d.as_str()) && seen.insert(d.clone()) {
                stack.push(d.clone());
            }
        }
    }
    seen.remove(pkg);
    let mut deps: Vec<String> = seen.into_iter().collect();
    deps.sort_by_key(|d| order.get(d).copied().unwrap_or(usize::MAX));
    deps
}

fn context(
    opts: &EngineOptions<'_>,
    node: &PackageNode,
    deps: &[String],
    runtime_deps: &HashMap<&str, Vec<String>>,
    python_version: &OnceLock<Option<String>>,
    verb: Verb,
) -> BuildContext {
    let settings = opts.profile.for_package(&node.name);

    // Environment: the build environment, the profile's variables, then
    // each workspace dependency's install prefix in topological order (and
    // the package itself when testing).
    let mut env: ros_env::Env = opts.env.clone().into_iter().collect();
    env.extend(settings.final_env());
    let mut hooks = Vec::new();
    let mut prefixes = Vec::new();
    let mut apply: Vec<&str> = deps.iter().map(String::as_str).collect();
    if verb == Verb::Test {
        apply.push(&node.name);
    }
    for dep in apply {
        let prefix = opts.pkg_prefix(dep);
        if prefix.join("share").join(dep).exists() {
            ros_env::apply_package(&mut env, &prefix, dep, &mut hooks);
            if !prefixes.contains(&prefix) && dep != node.name {
                prefixes.push(prefix);
            }
        }
    }

    let is_python = node.build_type.as_deref() == Some("ament_python");
    BuildContext {
        pkg_name: node.name.clone(),
        source_path: node.path.clone(),
        build_base: opts.build_base().join(&node.name),
        install_base: opts.pkg_prefix(&node.name),
        symlink_install: opts.profile.symlink_install,
        cmake_args: settings.final_cmake_args(&opts.profile.mixins),
        cargo_args: cargo_args(node, settings),
        workspace_root: Some(opts.project_root.to_path_buf()),
        parallel_jobs: settings.compile_jobs,
        dep_install_paths: prefixes,
        env: env.into_iter().collect(),
        python_version: if is_python {
            python_version.get_or_init(detect_python_version).clone()
        } else {
            None
        },
        runtime_deps: runtime_deps
            .get(node.name.as_str())
            .cloned()
            .unwrap_or_default(),
    }
}

/// cargo arguments for a Rust package, none for the others.
pub(crate) fn cargo_args(node: &PackageNode, settings: &crate::profile::Settings) -> Vec<String> {
    if node
        .build_type
        .as_deref()
        .is_some_and(task::colcon_fallback::is_cargo)
    {
        settings.final_cargo_args()
    } else {
        Vec::new()
    }
}

/// The log directory of one run, in colcon's layout:
/// `log/<verb>_<time>/<pkg>/`, with `log/latest_<verb>` and `log/latest`
/// pointing at it. Created when the first package runs a command, so a
/// build with nothing to do leaves no directory behind.
struct RunLogs {
    root: PathBuf,
    verb: &'static str,
    dir: OnceLock<Option<PathBuf>>,
}

impl RunLogs {
    fn new(project_root: &Path, verb: Verb) -> Self {
        Self {
            root: project_root.join("log"),
            verb: match verb {
                Verb::Build => "build",
                Verb::Test => "test",
            },
            dir: OnceLock::new(),
        }
    }

    fn package(&self, pkg: &str) -> Option<PackageLog> {
        let dir = self.dir.get_or_init(|| match self.create() {
            Ok(dir) => Some(dir),
            Err(e) => {
                tracing::warn!("cannot write logs to {}: {e}", self.root.display());
                None
            }
        });
        PackageLog::create(&dir.as_ref()?.join(pkg)).ok()
    }

    fn create(&self) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(&self.root)?;
        std::fs::write(self.root.join("COLCON_IGNORE"), "")?;
        std::fs::write(self.root.join("AMENT_IGNORE"), "")?;
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
        let name = format!("{}_{millis}", self.verb);
        let dir = self.root.join(&name);
        std::fs::create_dir_all(&dir)?;
        let latest = format!("latest_{}", self.verb);
        for (link, target) in [(latest.as_str(), name.as_str()), ("latest", &latest)] {
            let link = self.root.join(link);
            let _ = std::fs::remove_file(&link);
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &link)?;
        }
        Ok(dir)
    }
}

/// The package that already showed exactly `stderr` in this run, if any;
/// else `name` is recorded as showing it.
fn first_with_same_stderr(name: &str, stderr: &str) -> Option<String> {
    use std::hash::{Hash, Hasher};
    use std::sync::Mutex;
    static SEEN: Mutex<Option<HashMap<u64, String>>> = Mutex::new(None);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    stderr.hash(&mut hasher);
    let key = hasher.finish();
    let mut seen = SEEN.lock().ok()?;
    let seen = seen.get_or_insert_with(HashMap::new);
    match seen.get(&key) {
        Some(first) if first != name => Some(first.clone()),
        Some(_) => None,
        None => {
            seen.insert(key, name.to_owned());
            None
        }
    }
}

/// Lines of output shown when a package fails.
const FAILURE_LINES: usize = 60;

/// Run `f` with the package's commands writing to its log. A failure shows
/// the end of the output and where the rest is; a success shows what the
/// commands wrote to stderr (warnings), as colcon does.
pub(crate) fn run_logged<T>(
    name: &str,
    log: Option<PackageLog>,
    show_warnings: bool,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let Some(log) = log else {
        return f();
    };
    let result = output::with_log(&log, f);
    match &result {
        Ok(_) => {
            let stderr = log.stderr_text();
            if show_warnings && !output::streaming() && !stderr.trim().is_empty() {
                match first_with_same_stderr(name, &stderr) {
                    // The same block over and over (a user-site Python
                    // package warning on every package, say) hides the rest.
                    Some(first) => eprintln!("--- stderr: {name}: the same as {first}'s"),
                    None => eprint!(
                        "--- stderr: {name}\n{}---\n",
                        PackageLog::tail(&stderr, 200)
                    ),
                }
            }
        }
        Err(_) => {
            let shown = if output::streaming() {
                String::new()
            } else {
                // Compilers and cmake report on stderr, where the errors of
                // a parallel make are not mixed with its progress lines;
                // test runners report on stdout.
                let stderr = log.stderr_text();
                if show_warnings && !stderr.trim().is_empty() {
                    PackageLog::tail(&stderr, FAILURE_LINES)
                } else {
                    log.combined_tail(FAILURE_LINES)
                }
            };
            eprint!(
                "--- output: {name}\n{shown}--- full log: {}\n",
                log.combined_path().display()
            );
        }
    }
    result
}

fn build_one(
    opts: &EngineOptions<'_>,
    node: &PackageNode,
    deps: &[String],
    ctx: &BuildContext,
    task: &dyn BuildTask,
    logs: &RunLogs,
) -> Result<BuildOutcome, String> {
    // The fingerprint covers sources, configuration, and the fingerprints
    // of workspace dependencies.
    let dep_fps: BTreeMap<String, String> = deps
        .iter()
        .filter_map(|d| {
            Fingerprint::load(&opts.build_base().join(d)).map(|f| (d.clone(), f.summary_hash()))
        })
        .collect();
    let mut config = ctx.cmake_args.clone();
    config.extend(
        opts.profile
            .for_package(&node.name)
            .final_env()
            .iter()
            // The compiler job count does not change what is built.
            .filter(|(k, _)| !crate::profile::is_parallelism_var(k))
            .map(|(k, v)| format!("env:{k}={v}")),
    );
    config.push(format!(
        "build_type:{}",
        node.build_type.as_deref().unwrap_or("")
    ));
    config.push(format!("merge_install:{}", opts.merge_install));
    config.push(format!("layout:{}", super::post_install::LAYOUT_VERSION));
    config.extend(ctx.cargo_args.iter().map(|a| format!("cargo:{a}")));
    // Switching overlays or source dependencies changes what the package
    // builds against: rebuild it (#6).
    config.extend(
        task::dep_env_key(&ctx.env)
            .lines()
            .map(|l| format!("depenv:{l}")),
    );
    let inputs = FingerprintInputs {
        source_path: &node.path,
        cmake_args: &config,
        symlink_install: ctx.symlink_install,
        dep_fingerprints: &dep_fps,
    };
    let installed = ctx.install_base.join("share").join(&node.name).exists();
    if installed && !fingerprint::should_rebuild(&inputs, &ctx.build_base) {
        return Ok(BuildOutcome::Cached);
    }

    run_logged(&node.name, logs.package(&node.name), true, || {
        task.build(ctx).map_err(|e| e.to_string())
    })?;
    Fingerprint::compute(&inputs)
        .save(&ctx.build_base)
        .map_err(|e| format!("failed to save fingerprint: {e}"))?;
    Ok(BuildOutcome::Built)
}

/// Top-level `setup.*` / `local_setup.*`, chaining the prefixes of the
/// build environment like colcon does.
fn write_install_scripts(opts: &EngineOptions<'_>) -> Result<(), EngineError> {
    let install = opts.install_base();
    let own = install.display().to_string();
    let mut chained: Vec<String> = Vec::new();
    for var in ["COLCON_PREFIX_PATH", "AMENT_PREFIX_PATH"] {
        for p in opts
            .env
            .get(var)
            .map(String::as_str)
            .unwrap_or("")
            .split(':')
        {
            let underlay = Path::new(p);
            if p.is_empty()
                || p.starts_with(&own)
                || !underlay.join("local_setup.sh").exists()
                || chained.iter().any(|c| c == p)
            {
                continue;
            }
            chained.push(p.to_owned());
        }
    }
    // Underlay first.
    chained.reverse();
    install_scripts::generate_install_scripts_with_layout(&install, &chained, opts.merge_install)
        .map_err(|e| EngineError::InstallScripts(e.to_string()))?;
    Ok(())
}

/// Workspace packages that override an installed copy (in the base distro
/// or an overlay), as colcon warns. Said on a package's first build only,
/// so it does not repeat on every build.
fn note_overrides(opts: &EngineOptions<'_>, names: &[String]) {
    let prefixes = opts
        .env
        .get("AMENT_PREFIX_PATH")
        .cloned()
        .unwrap_or_default();
    let mut overrides: Vec<String> = names
        .iter()
        .filter(|n| !opts.build_base().join(n).exists())
        .filter_map(|n| {
            prefixes
                .split(':')
                .filter(|p| !p.is_empty())
                .find(|p| {
                    Path::new(p)
                        .join("share/ament_index/resource_index/packages")
                        .join(n)
                        .exists()
                })
                .map(|p| format!("{n} ({p})"))
        })
        .collect();
    if overrides.is_empty() {
        return;
    }
    overrides.sort();
    eprintln!(
        "note: workspace package(s) override installed copies: {}. Installed packages \
         built against those copies keep using them",
        overrides.join(", ")
    );
}

/// Packages installed in this profile's install tree that are no longer
/// in the workspace (moved out, excluded). The install tree still puts them
/// on the run-time environment, ahead of an installed copy that the build
/// now uses instead (real-world check C2).
fn warn_leftover_installs(opts: &EngineOptions<'_>, all: &[PackageNode]) {
    if opts.merge_install {
        return;
    }
    let members: HashSet<&str> = all.iter().map(|n| n.name.as_str()).collect();
    let install = opts.install_base();
    let Ok(entries) = std::fs::read_dir(&install) else {
        return;
    };
    let mut stale: Vec<String> = entries
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|name| {
            !members.contains(name.as_str())
                && install
                    .join(name)
                    .join("share/colcon-core/packages")
                    .join(name)
                    .is_file()
        })
        .collect();
    if stale.is_empty() {
        return;
    }
    stale.sort();
    eprintln!(
        "warning: {} holds package(s) that are no longer in the workspace: {}. They are \
         still on the environment of `rosup run`, `launch` and `shell`, ahead of any \
         installed copy; `rosup clean -p {}` removes them",
        install
            .strip_prefix(opts.project_root)
            .unwrap_or(&install)
            .display(),
        stale.join(", "),
        stale.join(" ")
    );
}

/// Keep package scans (colcon's and rosdep's) out of the output
/// directories. Done before anything is built, so that it also holds during
/// a build and after an interrupted one: installed `package.xml` files would
/// otherwise count as second copies of the packages. `AMENT_IGNORE` keeps
/// the ament linters' file crawl out too: in a single-package project the
/// output directories sit inside the package's source.
fn mark_output_dirs(opts: &EngineOptions<'_>) -> Result<(), EngineError> {
    for dir in [opts.build_base(), opts.install_base()] {
        std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(dir.join("COLCON_IGNORE"), ""))
            .and_then(|()| std::fs::write(dir.join("AMENT_IGNORE"), ""))
            .map_err(|e| EngineError::InstallScripts(e.to_string()))?;
    }
    Ok(())
}

fn detect_python_version() -> Option<String> {
    let out = std::process::Command::new("python3")
        .args([
            "-c",
            "import sys; print(f'{sys.version_info[0]}.{sys.version_info[1]}')",
        ])
        .output()
        .ok()?;
    let v = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (!v.is_empty()).then_some(v)
}

/// An error for a progress line: the first line, cut when a command line
/// makes it long (the log directory has all of it).
pub(crate) fn brief(error: &str) -> String {
    const MAX: usize = 200;
    // A command with a multi-line argument (`python3 -c "\n..."`) spans
    // lines: fold it onto one.
    let folded;
    let line = if error.starts_with("command `") && error.contains("` failed with exit code ") {
        folded = error.lines().collect::<Vec<_>>().join(" ");
        let end = folded
            .find("` failed with exit code ")
            .map(|i| {
                let rest = &folded[i + "` failed with exit code ".len()..];
                i + "` failed with exit code ".len()
                    + rest
                        .find(|c: char| !c.is_ascii_digit() && c != '-')
                        .unwrap_or(rest.len())
            })
            .unwrap_or(folded.len());
        let one: String = folded[..end]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        one.replace("command ` ", "command `")
    } else {
        error
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or_default()
            .to_owned()
    };
    let line = line.as_str();
    if let Some((command, code)) = line
        .strip_prefix("command `")
        .and_then(|l| l.rsplit_once("` failed with exit code "))
        && line.len() > MAX
    {
        let start: String = command.chars().take(MAX / 2).collect();
        return format!("command `{start}...` failed with exit code {code}");
    }
    line.to_owned()
}

/// Progress output. "Starting" is printed once a package has run for a
/// moment, so an up-to-date package shows only its "Cached" line; while
/// packages run, a line every 30 s names them (as colcon's does), so a long
/// compile is not silent.
struct Progress {
    verb: Verb,
    state: std::sync::Arc<std::sync::Mutex<HashMap<String, (std::time::Instant, bool)>>>,
    done: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ticker: Option<std::thread::JoinHandle<()>>,
}

const ANNOUNCE_AFTER: std::time::Duration = std::time::Duration::from_millis(300);
const STATUS_EVERY: std::time::Duration = std::time::Duration::from_secs(30);

impl Progress {
    fn start(verb: Verb) -> Self {
        let state: std::sync::Arc<std::sync::Mutex<HashMap<String, (std::time::Instant, bool)>>> =
            std::sync::Arc::new(std::sync::Mutex::new(HashMap::new()));
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (st, dn) = (state.clone(), done.clone());
        let ticker = std::thread::spawn(move || {
            let mut last_status = std::time::Instant::now();
            while !dn.load(std::sync::atomic::Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(100));
                let Ok(mut running) = st.lock() else { return };
                let now = std::time::Instant::now();
                let mut fresh: Vec<&String> = running
                    .iter_mut()
                    .filter(|(_, (t, announced))| !*announced && now - *t >= ANNOUNCE_AFTER)
                    .map(|(name, (_, announced))| {
                        *announced = true;
                        name
                    })
                    .collect();
                fresh.sort();
                for name in fresh {
                    eprintln!("Starting >>> {name} ({})", Self::action(verb));
                }
                if now - last_status >= STATUS_EVERY && !running.is_empty() {
                    let mut names: Vec<String> = running
                        .iter()
                        .map(|(n, (t, _))| format!("{n} - {}s", (now - *t).as_secs()))
                        .collect();
                    names.sort();
                    eprintln!("[{} running: {}]", running.len(), names.join(", "));
                    last_status = now;
                }
            }
        });
        Self {
            verb,
            state,
            done,
            ticker: Some(ticker),
        }
    }

    fn action(verb: Verb) -> &'static str {
        match verb {
            Verb::Build => "Building",
            Verb::Test => "Testing",
        }
    }

    fn event(&self, event: &ProgressEvent<'_>) {
        let Ok(mut running) = self.state.lock() else {
            return;
        };
        let mut finish = |name: &str, cached: bool| {
            let announced = running.remove(name).is_some_and(|(_, a)| a);
            if !announced && !cached {
                eprintln!("Starting >>> {name} ({})", Self::action(self.verb));
            }
        };
        match event {
            ProgressEvent::Starting { name, .. } => {
                running.insert((*name).to_owned(), (std::time::Instant::now(), false));
            }
            ProgressEvent::Finished {
                name, cached: true, ..
            } => {
                finish(name, true);
                eprintln!("Cached   --- {name}");
            }
            ProgressEvent::Finished { name, duration, .. } => {
                finish(name, false);
                eprintln!("Finished <<< {name} [{:.1}s]", duration.as_secs_f64());
            }
            ProgressEvent::Failed { name, error } => {
                finish(name, false);
                eprintln!("Failed   <<< {name} [{}]", brief(error));
            }
        }
    }

    fn stop(mut self) {
        self.done.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.ticker.take() {
            let _ = t.join();
        }
    }
}

/// Error of testing a package that has no build directory.
fn not_built(opts: &EngineOptions<'_>, pkg: &str) -> String {
    match (&opts.profile.name, opts.profile.profile_dirs) {
        (Some(p), true) => format!(
            "not built for profile {p}: run `rosup build -p {pkg} --profile {p}` first, \
             or choose the profile it was built with"
        ),
        _ => format!("not built: run `rosup build -p {pkg}` first"),
    }
}

/// The test counts of this run's result files (what `colcon test-result`
/// reports), and the files with failures.
fn print_test_counts(opts: &EngineOptions<'_>, packages: &[String], since: std::time::SystemTime) {
    let mut total = super::test_results::TestCounts::default();
    for pkg in packages {
        total.add(super::test_results::collect(
            &opts.build_base().join(pkg),
            since,
        ));
    }
    if total.tests == 0 {
        eprintln!("Tests: no test results were written");
        return;
    }
    eprintln!(
        "Tests: {} run, {} failed, {} errors, {} skipped",
        total.tests, total.failures, total.errors, total.skipped
    );
    for f in &total.failing_files {
        let shown = f.strip_prefix(opts.project_root).unwrap_or(f);
        eprintln!("  failures in {}", shown.display());
    }
}

fn print_summary(s: &BuildSummary, verb: Verb, selected: &[String]) {
    let noun = match verb {
        Verb::Build => "built",
        Verb::Test => "tested",
    };
    // Tests are never up to date: no such count for them.
    let cached = match verb {
        Verb::Build => format!(", {} up to date", s.cached()),
        Verb::Test => String::new(),
    };
    eprintln!(
        "\nSummary: {} package(s) {noun}{cached}, {} failed, {} skipped [{:.1}s]",
        s.succeeded(),
        s.failed(),
        s.skipped(),
        s.total_duration.as_secs_f64()
    );
    // Packages by outcome, for those a failure kept from being built.
    let list = |label: &str, names: &[&str]| {
        if !names.is_empty() {
            eprintln!("  {label}: {}", names.join(", "));
        }
    };
    let failed: Vec<&str> = s
        .results
        .iter()
        .filter(|r| r.is_failure())
        .map(BuildResult::name)
        .collect();
    let skipped: Vec<&str> = s
        .results
        .iter()
        .filter(|r| matches!(r, BuildResult::Skipped { .. }))
        .map(BuildResult::name)
        .collect();
    let done: HashSet<&str> = s.results.iter().map(BuildResult::name).collect();
    let not_started: Vec<&str> = selected
        .iter()
        .map(String::as_str)
        .filter(|n| !done.contains(n))
        .collect();
    list("failed", &failed);
    list("skipped, a dependency failed", &skipped);
    if !not_started.is_empty() {
        list(
            &format!("{} not started after the failure", not_started.len()),
            &not_started,
        );
        eprintln!("  hint: --continue-on-error builds the packages that do not depend on it");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(name: &str, deps: &[&str]) -> PackageNode {
        PackageNode {
            name: name.into(),
            path: PathBuf::from(name),
            build_type: None,
            build_deps: deps.iter().map(|d| (*d).to_owned()).collect(),
            all_deps: deps.iter().map(|d| (*d).to_owned()).collect(),
        }
    }

    #[test]
    fn brief_folds_a_multi_line_command() {
        let error =
            "command `/usr/bin/python3 -c \nimport sys\nsys.exit(1)` failed with exit code 1\nmore";
        assert_eq!(
            brief(error),
            "command `/usr/bin/python3 -c import sys sys.exit(1)` failed with exit code 1"
        );
        assert_eq!(brief("\nfirst real line\nsecond"), "first real line");
    }

    #[test]
    fn closure_is_transitive_and_topologically_ordered() {
        let nodes = [
            node("a", &[]),
            node("b", &["a", "rclcpp"]),
            node("c", &["b"]),
            node("d", &[]),
        ];
        let by_name: HashMap<&str, &PackageNode> =
            nodes.iter().map(|n| (n.name.as_str(), n)).collect();
        let order: HashMap<String, usize> = [("a", 0), ("d", 1), ("b", 2), ("c", 3)]
            .into_iter()
            .map(|(n, i)| (n.to_owned(), i))
            .collect();
        assert_eq!(closure("c", &by_name, &order), ["a", "b"]);
        assert!(closure("d", &by_name, &order).is_empty());
    }
}
