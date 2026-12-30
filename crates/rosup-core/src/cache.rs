//! Shared artifact cache for external source dependencies (Phase 3.7,
//! design `docs/dev/design/dependency-cache.md`, "Artifact cache").
//!
//! Every source dependency is built once into its own install prefix
//!
//! ```text
//! <cache>/install/<distro>/<pkg>/<build-hash>/
//! ```
//!
//! and shared by every project that needs the same build. The build hash
//! covers the distro, the package, its checkout (the commit directory in
//! the shared source cache, or the source tree's contents for other
//! locations), the `deps` profile settings, the target, and — for each
//! build dependency — the build hash of a source dependency or the
//! installed version of a system one. Rebuilding an upstream dependency or
//! upgrading a system package therefore yields new prefixes downstream.
//!
//! A prefix is built in place under a per-prefix lock; it counts as
//! complete only once `.rosup-build.toml` (the hash inputs) is written
//! last, so an interrupted build is detected and redone. Building in place
//! rather than renaming a temporary directory keeps absolute paths that
//! CMake and the setup scripts embed valid. `.rosup-build.toml`'s mtime is
//! refreshed on every use, for `rosup cache gc`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::build::executor::{BuildOutcome, BuildResult, Executor, OnError, ProgressEvent};
use crate::build::fingerprint;
use crate::build::task::{self, BuildContext, BuildTask, TaskError};
use crate::build::topo::{BuildGraph, PackageNode, TopoError};
use crate::package_xml::PackageManifest;
use crate::profile::ResolvedProfile;
use crate::ros_env;

/// Marker and record of a complete prefix.
pub const BUILD_RECORD: &str = ".rosup-build.toml";

#[derive(Debug, Error)]
pub enum CacheError {
    #[error(transparent)]
    Topo(#[from] TopoError),
    #[error("source dependency `{0}` has no package.xml in its checkout")]
    NotFound(String),
    #[error("{failed} dependency build(s) failed")]
    Failed { failed: usize },
    #[error("patch {} does not apply to {pkg}: {detail}", patch.display())]
    Patch {
        pkg: String,
        patch: PathBuf,
        detail: String,
    },
    #[error("{path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> CacheError + '_ {
    move |source| CacheError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// The artifact cache at `<cache root>/install`.
#[derive(Debug, Clone)]
pub struct ArtifactCache {
    pub root: PathBuf,
    build_tmp: PathBuf,
}

/// The inputs of a build hash, stored as `.rosup-build.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub struct BuildRecord {
    pub distro: String,
    pub package: String,
    pub hash: String,
    pub source: String,
    pub target: String,
    pub build_type: String,
    pub cmake_args: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cargo_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Build dependency → build hash (source deps) or installed version
    /// (system deps; empty when not installed).
    pub dependencies: BTreeMap<String, String>,
}

/// One cached prefix, for `rosup cache list` / `gc`.
#[derive(Debug, Clone)]
pub struct CacheEntry {
    pub distro: String,
    pub package: String,
    pub hash: String,
    pub path: PathBuf,
    pub size: u64,
    /// Last build or use; `None` for an incomplete prefix.
    pub last_used: Option<SystemTime>,
}

impl ArtifactCache {
    /// The artifact cache under the shared cache root.
    pub fn new(cache_root: &Path) -> Self {
        Self {
            root: cache_root.join("install"),
            build_tmp: cache_root.join("build-tmp"),
        }
    }

    pub fn prefix(&self, distro: &str, pkg: &str, hash: &str) -> PathBuf {
        self.root.join(distro).join(pkg).join(hash)
    }

    /// Every prefix in the cache.
    pub fn list(&self) -> Vec<CacheEntry> {
        let mut out = Vec::new();
        for distro in dirs(&self.root) {
            for pkg in dirs(&self.root.join(&distro)) {
                for hash in dirs(&self.root.join(&distro).join(&pkg)) {
                    let path = self.prefix(&distro, &pkg, &hash);
                    let last_used = std::fs::metadata(path.join(BUILD_RECORD))
                        .and_then(|m| m.modified())
                        .ok();
                    out.push(CacheEntry {
                        size: dir_size(&path),
                        distro: distro.clone(),
                        package: pkg.clone(),
                        hash,
                        path,
                        last_used,
                    });
                }
            }
        }
        out
    }

    /// Remove prefixes not used for `older_than` (and incomplete ones).
    /// Returns what was removed.
    pub fn gc(&self, older_than: Duration) -> Result<Vec<CacheEntry>, CacheError> {
        let now = SystemTime::now();
        let mut removed = Vec::new();
        for entry in self.list() {
            let stale = entry
                .last_used
                .is_none_or(|t| now.duration_since(t).unwrap_or_default() > older_than);
            if stale {
                std::fs::remove_dir_all(&entry.path).map_err(io(&entry.path))?;
                removed.push(entry);
            }
        }
        Ok(removed)
    }

    /// Remove every prefix.
    pub fn clean(&self) -> Result<(), CacheError> {
        for dir in [&self.root, &self.build_tmp] {
            if dir.exists() {
                std::fs::remove_dir_all(dir).map_err(io(dir))?;
            }
        }
        Ok(())
    }
}

fn dirs(path: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    v.sort();
    v
}

pub(crate) fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
            continue;
        };
        total += if meta.is_dir() {
            dir_size(&entry.path())
        } else {
            meta.len()
        };
    }
    total
}

// ── building dependencies ───────────────────────────────────────────────────

/// What to build into the cache.
pub struct DepBuildOptions<'a> {
    pub cache: &'a ArtifactCache,
    pub distro: &'a str,
    /// Every package found in the project's source dependency checkouts.
    pub packages: Vec<(PathBuf, PackageManifest)>,
    /// The source dependencies the project needs; they and their
    /// dependencies among `packages` are built.
    pub wanted: &'a [String],
    /// Packages never built here although a checkout holds them: ignored
    /// deps and deps the plan provides another way (a binary, an
    /// installed package, an override).
    pub skip: HashSet<String>,
    /// The `deps` profile (or the default settings).
    pub profile: &'a ResolvedProfile,
    /// The build environment without any dependency prefixes.
    pub env: HashMap<String, String>,
    /// Rebuild the needed prefixes even when complete.
    pub rebuild: bool,
    /// `Stop`: the first failure fails the build. `SkipDownstream`
    /// (`--continue-on-error`): build what does not depend on a failed
    /// package and report the rest in [`DepLayer::unbuilt`].
    pub on_error: OnError,
}

/// The prefixes a project uses, in topological order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DepLayer {
    pub prefixes: Vec<(String, PathBuf)>,
    /// Dependencies that failed to build, or were skipped because one of
    /// their dependencies failed (only with `OnError::SkipDownstream`).
    /// Not saved.
    pub unbuilt: Vec<String>,
}

impl DepLayer {
    const FILE: &'static str = "dep-prefixes";

    /// Read `<project>/.rosup/dep-prefixes` (`<pkg>\t<prefix>` per line).
    pub fn load(rosup_dir: &Path) -> Self {
        let text = std::fs::read_to_string(rosup_dir.join(Self::FILE)).unwrap_or_default();
        Self {
            prefixes: text
                .lines()
                .filter_map(|l| l.split_once('\t'))
                .map(|(p, path)| (p.to_owned(), PathBuf::from(path)))
                .collect(),
            unbuilt: Vec::new(),
        }
    }

    pub fn save(&self, rosup_dir: &Path) -> Result<(), CacheError> {
        std::fs::create_dir_all(rosup_dir).map_err(io(rosup_dir))?;
        let text: String = self
            .prefixes
            .iter()
            .map(|(p, path)| format!("{p}\t{}\n", path.display()))
            .collect();
        let file = rosup_dir.join(Self::FILE);
        std::fs::write(&file, text).map_err(io(&file))
    }

    /// Add the packages of `other` this layer lacks, when their prefix
    /// still exists (after a partial build).
    pub fn with_missing_from(mut self, other: DepLayer) -> Self {
        for (pkg, prefix) in other.prefixes {
            if !self.prefixes.iter().any(|(p, _)| *p == pkg) && prefix.is_dir() {
                self.prefixes.push((pkg, prefix));
            }
        }
        self
    }

    /// Returns whether the file existed.
    pub fn remove(rosup_dir: &Path) -> bool {
        std::fs::remove_file(rosup_dir.join(Self::FILE)).is_ok()
    }
}

/// Build (or reuse) every needed dependency prefix.
pub fn build_deps(opts: &DepBuildOptions<'_>) -> Result<DepLayer, CacheError> {
    if opts.wanted.is_empty() {
        return Ok(DepLayer::default());
    }
    let by_name: HashMap<&str, &(PathBuf, PackageManifest)> = opts
        .packages
        .iter()
        .map(|p| (p.1.name.as_str(), p))
        .collect();
    for w in opts.wanted {
        if !by_name.contains_key(w.as_str()) {
            return Err(CacheError::NotFound(w.clone()));
        }
    }

    // The wanted packages and their dependencies among the checkouts.
    let mut needed: Vec<String> = Vec::new();
    let mut stack: Vec<String> = opts.wanted.to_vec();
    let mut seen: HashSet<String> = HashSet::new();
    while let Some(n) = stack.pop() {
        if !seen.insert(n.clone()) {
            continue;
        }
        let (dir, m) = by_name[n.as_str()];
        let node = crate::build::engine::node_for(dir, m, false);
        for d in &node.all_deps {
            if by_name.contains_key(d.as_str()) && !opts.skip.contains(d) {
                stack.push(d.clone());
            }
        }
        needed.push(n);
    }
    let nodes: Vec<PackageNode> = needed
        .iter()
        .map(|n| {
            let (dir, m) = by_name[n.as_str()];
            crate::build::engine::node_for(dir, m, false)
        })
        .collect();
    let order: Vec<PackageNode> = BuildGraph::new(nodes.clone())?.drain_sequential();

    // Hashes in dependency order (they include the dependencies' hashes).
    let ament_prefix = opts
        .env
        .get("AMENT_PREFIX_PATH")
        .cloned()
        .unwrap_or_default();
    let mut records: HashMap<String, BuildRecord> = HashMap::new();
    for node in &order {
        let record = build_record(opts, node, &records, &ament_prefix);
        records.insert(node.name.clone(), record);
    }
    let layer = DepLayer {
        prefixes: order
            .iter()
            .map(|n| {
                let r = &records[&n.name];
                (
                    n.name.clone(),
                    opts.cache.prefix(opts.distro, &n.name, &r.hash),
                )
            })
            .collect(),
        unbuilt: Vec::new(),
    };
    let prefix_of: HashMap<&str, &PathBuf> = layer
        .prefixes
        .iter()
        .map(|(n, p)| (n.as_str(), p))
        .collect();

    let mut graph = BuildGraph::new(nodes)?;
    let workers = opts.profile.parallel_jobs.unwrap_or_else(|| {
        std::thread::available_parallelism()
            .map(std::num::NonZero::get)
            .unwrap_or(1)
    });
    let python_version = OnceLock::new();
    let topo_index: HashMap<&str, usize> = order
        .iter()
        .enumerate()
        .map(|(i, n)| (n.name.as_str(), i))
        .collect();
    let build_fn = |node: &PackageNode| -> Result<BuildOutcome, String> {
        let record = &records[&node.name];
        let prefix = prefix_of[node.name.as_str()];
        let mut deps: Vec<&str> = closure(&node.name, &order)
            .into_iter()
            .filter(|d| prefix_of.contains_key(d))
            .collect();
        deps.sort_by_key(|d| topo_index[d]);
        build_one(
            opts,
            node,
            record,
            prefix,
            &deps,
            &prefix_of,
            &python_version,
        )
        .map_err(|e| e.to_string())
    };
    let summary =
        Executor::new(workers.max(1), opts.on_error).execute(&mut graph, build_fn, |e| match e {
            // Cached prefixes are silent; only real builds are reported.
            ProgressEvent::Starting { .. } | ProgressEvent::Finished { cached: true, .. } => {}
            ProgressEvent::Finished { name, duration, .. } => eprintln!(
                "Built dependency {name} into the cache [{:.1}s]",
                duration.as_secs_f64()
            ),
            ProgressEvent::Failed { name, error } => eprintln!(
                "Failed   <<< {name} [{}]",
                crate::build::engine::brief(error)
            ),
        });
    if summary.has_failures() {
        if opts.on_error == OnError::Stop {
            return Err(CacheError::Failed {
                failed: summary.failed(),
            });
        }
        let mut layer = layer;
        layer.unbuilt = summary
            .results
            .iter()
            .filter(|r| matches!(r, BuildResult::Failed { .. } | BuildResult::Skipped { .. }))
            .map(|r| r.name().to_owned())
            .collect();
        layer.prefixes.retain(|(n, _)| !layer.unbuilt.contains(n));
        return Ok(layer);
    }
    Ok(layer)
}

/// A copy of the source dependency `pkg` in `dir` with `patches` applied
/// (`git apply -p1` in the package directory), under
/// `<root>/patched/<pkg>/<hash>`; the hash covers the original directory and
/// the patch contents, so a changed patch gives a new copy (and, through the
/// source hash, a new build).
pub fn patched_source(
    root: &Path,
    pkg: &str,
    dir: &Path,
    patches: &[PathBuf],
) -> Result<PathBuf, CacheError> {
    let mut h = Sha256::new();
    h.update(dir.as_os_str().as_encoded_bytes());
    for p in patches {
        h.update(b"\0");
        h.update(std::fs::read(p).map_err(io(p))?);
    }
    let hash: String = h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let dest = root.join("patched").join(pkg).join(hash);
    let marker = dest.join(".rosup-patched");
    if marker.exists() {
        return Ok(dest);
    }
    if dest.exists() {
        std::fs::remove_dir_all(&dest).map_err(io(&dest))?;
    }
    copy_tree(dir, &dest)?;
    for p in patches {
        let out = std::process::Command::new("git")
            .args(["apply", "-p1", "--whitespace=nowarn"])
            .arg(p)
            .current_dir(&dest)
            .output()
            .map_err(io(p))?;
        if !out.status.success() {
            let _ = std::fs::remove_dir_all(&dest);
            return Err(CacheError::Patch {
                pkg: pkg.to_owned(),
                patch: p.clone(),
                detail: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
            });
        }
    }
    std::fs::write(&marker, "").map_err(io(&marker))?;
    Ok(dest)
}

/// Copy `src` to `dest` (symlinks as symlinks, `.git` left out).
fn copy_tree(src: &Path, dest: &Path) -> Result<(), CacheError> {
    std::fs::create_dir_all(dest).map_err(io(dest))?;
    for entry in std::fs::read_dir(src).map_err(io(src))? {
        let entry = entry.map_err(io(src))?;
        let from = entry.path();
        let to = dest.join(entry.file_name());
        let kind = entry.file_type().map_err(io(&from))?;
        if kind.is_symlink() {
            let target = std::fs::read_link(&from).map_err(io(&from))?;
            std::os::unix::fs::symlink(target, &to).map_err(io(&to))?;
        } else if kind.is_dir() {
            if entry.file_name() != ".git" {
                copy_tree(&from, &to)?;
            }
        } else {
            std::fs::copy(&from, &to).map_err(io(&from))?;
        }
    }
    Ok(())
}

/// Packages `pkg` depends on (transitively) among `order`.
fn closure<'a>(pkg: &str, order: &'a [PackageNode]) -> Vec<&'a str> {
    let by_name: HashMap<&str, &PackageNode> = order.iter().map(|n| (n.name.as_str(), n)).collect();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut stack = vec![pkg];
    while let Some(n) = stack.pop() {
        if let Some(node) = by_name.get(n) {
            for d in &node.all_deps {
                if let Some(dn) = by_name.get(d.as_str())
                    && seen.insert(dn.name.as_str())
                {
                    stack.push(dn.name.as_str());
                }
            }
        }
    }
    seen.remove(pkg);
    seen.into_iter().collect()
}

fn build_record(
    opts: &DepBuildOptions<'_>,
    node: &PackageNode,
    done: &HashMap<String, BuildRecord>,
    ament_prefix: &str,
) -> BuildRecord {
    let settings = opts.profile.for_package(&node.name);
    // Dependencies are never tested here: skip their test targets (and the
    // test dependencies those would need), unless the profile says otherwise.
    let mut cmake_args = vec!["-DBUILD_TESTING=OFF".to_owned()];
    cmake_args.extend(settings.final_cmake_args(&opts.profile.mixins));
    let env = settings.final_env();
    let source_dir = std::fs::canonicalize(&node.path).unwrap_or_else(|_| node.path.clone());
    // A checkout in the shared source cache is identified by its path
    // (which contains the commit); anything else by its contents.
    let in_cache = opts
        .cache
        .root
        .parent()
        .is_some_and(|root| source_dir.starts_with(root.join("src")));
    let source = if in_cache {
        source_dir.display().to_string()
    } else {
        format!(
            "{}#{}",
            source_dir.display(),
            fingerprint::source_tree_hash(&source_dir)
        )
    };
    let mut dependencies = BTreeMap::new();
    for dep in &node.build_deps {
        let value = match done.get(dep) {
            Some(r) => r.hash.clone(),
            None => {
                crate::resolver::ament::installed_version_in(ament_prefix, dep).unwrap_or_default()
            }
        };
        dependencies.insert(dep.clone(), value);
    }
    let build_type = node.build_type.clone().unwrap_or_default();
    let cargo_args = crate::build::engine::cargo_args(node, settings);
    let target = format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS);

    let mut h = Sha256::new();
    // What rosup writes into an install besides the build's own output
    // (colcon hooks): artifacts from an older layout are built again.
    h.update(crate::build::post_install::LAYOUT_VERSION.as_bytes());
    h.update(b"\0");
    for part in [opts.distro, &node.name, &source, &target, &build_type] {
        h.update(part.as_bytes());
        h.update(b"\0");
    }
    for a in &cmake_args {
        h.update(a.as_bytes());
        h.update(b"\0");
    }
    for a in &cargo_args {
        h.update(b"cargo:");
        h.update(a.as_bytes());
        h.update(b"\0");
    }
    // The compiler job count does not change what is built.
    let hashed_env: BTreeMap<_, _> = env
        .iter()
        .filter(|(k, _)| !crate::profile::is_parallelism_var(k))
        .collect();
    for (k, v) in hashed_env.into_iter().chain(dependencies.iter()) {
        h.update(k.as_bytes());
        h.update(b"=");
        h.update(v.as_bytes());
        h.update(b"\0");
    }
    let hash: String = h
        .finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();

    BuildRecord {
        distro: opts.distro.to_owned(),
        package: node.name.clone(),
        hash,
        source,
        target,
        build_type,
        cmake_args,
        cargo_args,
        env,
        dependencies,
    }
}

fn build_one(
    opts: &DepBuildOptions<'_>,
    node: &PackageNode,
    record: &BuildRecord,
    prefix: &Path,
    deps: &[&str],
    prefix_of: &HashMap<&str, &PathBuf>,
    python_version: &OnceLock<Option<String>>,
) -> Result<BuildOutcome, CacheError> {
    let marker = prefix.join(BUILD_RECORD);
    if marker.exists() && !opts.rebuild {
        touch(&marker);
        return Ok(BuildOutcome::Cached);
    }

    let parent = prefix.parent().unwrap_or(prefix);
    std::fs::create_dir_all(parent).map_err(io(parent))?;
    let lock_path = prefix.with_extension("lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
        .map_err(io(&lock_path))?;
    lock.lock().map_err(io(&lock_path))?;
    // Another process may have finished it while we waited.
    if marker.exists() && !opts.rebuild {
        touch(&marker);
        return Ok(BuildOutcome::Cached);
    }
    if prefix.exists() {
        std::fs::remove_dir_all(prefix).map_err(io(prefix))?;
    }
    let build_base = opts
        .cache
        .build_tmp
        .join(format!("{}-{}", node.name, record.hash));
    if build_base.exists() {
        std::fs::remove_dir_all(&build_base).map_err(io(&build_base))?;
    }

    let mut env: ros_env::Env = opts.env.clone().into_iter().collect();
    env.extend(record.env.clone());
    let mut hooks = Vec::new();
    let mut dep_paths = Vec::new();
    for d in deps {
        let p = prefix_of[d];
        ros_env::apply_package(&mut env, p, d, &mut hooks);
        dep_paths.push((*p).clone());
    }
    let settings = opts.profile.for_package(&node.name);
    let ctx = BuildContext {
        pkg_name: node.name.clone(),
        source_path: node.path.clone(),
        build_base: build_base.clone(),
        install_base: prefix.to_path_buf(),
        // A cached prefix must not link into a temporary build directory.
        symlink_install: false,
        cmake_args: record.cmake_args.clone(),
        cargo_args: record.cargo_args.clone(),
        workspace_root: Some(node.path.clone()),
        parallel_jobs: settings.compile_jobs,
        dep_install_paths: dep_paths,
        env: env.into_iter().collect(),
        python_version: (record.build_type == "ament_python")
            .then(|| python_version.get_or_init(detect_python_version).clone())
            .flatten(),
        runtime_deps: node
            .all_deps
            .iter()
            .filter(|d| prefix_of.contains_key(d.as_str()))
            .cloned()
            .collect(),
    };
    let task: Box<dyn BuildTask> =
        match task::for_build_type(&record.build_type, ctx.env.get("PATH").map(String::as_str)) {
            Ok(t) => t,
            Err(TaskError::Unsupported(_)) => Box::new(ColconTask),
            Err(e) => {
                return Err(CacheError::Io {
                    path: node.path.clone(),
                    source: std::io::Error::other(e.to_string()),
                });
            }
        };
    // The log stays with the build directory, which only a failure keeps.
    let log = task::output::PackageLog::create(&build_base.join("rosup-log")).ok();
    crate::build::engine::run_logged(&node.name, log, true, || {
        task.build(&ctx).map_err(|e| e.to_string())
    })
    .map_err(|e| CacheError::Io {
        path: node.path.clone(),
        source: std::io::Error::other(e),
    })?;

    let text = toml::to_string(record).unwrap_or_default();
    std::fs::write(&marker, text).map_err(io(&marker))?;
    let _ = std::fs::remove_dir_all(&build_base);
    Ok(BuildOutcome::Built)
}

fn touch(path: &Path) {
    if let Ok(f) = std::fs::OpenOptions::new().append(true).open(path) {
        let _ = f.set_modified(SystemTime::now());
    }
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

/// Fallback for build types the native engine has no task for: one
/// `colcon build --merge-install` of the single package into the prefix.
struct ColconTask;

impl BuildTask for ColconTask {
    fn build(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        let src = ctx.source_path.display().to_string();
        let build = ctx.build_base.display().to_string();
        let install = ctx.install_base.display().to_string();
        let mut args = vec![
            "build",
            "--base-paths",
            &src,
            "--packages-select",
            &ctx.pkg_name,
            "--build-base",
            &build,
            "--install-base",
            &install,
            "--merge-install",
        ];
        if !ctx.cmake_args.is_empty() {
            args.push("--cmake-args");
            args.extend(ctx.cmake_args.iter().map(String::as_str));
        }
        task::run_command("colcon", &args, &ctx.source_path, &ctx.env)
    }

    fn test(&self, _ctx: &BuildContext) -> Result<(), TaskError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dep_layer_file_roundtrip() {
        let tmp = tempfile::TempDir::new().unwrap();
        let layer = DepLayer {
            prefixes: vec![
                ("a".into(), PathBuf::from("/c/install/humble/a/1")),
                ("b".into(), PathBuf::from("/c/install/humble/b/2")),
            ],
            unbuilt: Vec::new(),
        };
        layer.save(tmp.path()).unwrap();
        assert_eq!(DepLayer::load(tmp.path()), layer);
        DepLayer::remove(tmp.path());
        assert_eq!(DepLayer::load(tmp.path()), DepLayer::default());
    }

    #[test]
    fn list_gc_and_clean() {
        let tmp = tempfile::TempDir::new().unwrap();
        let cache = ArtifactCache::new(tmp.path());
        let done = cache.prefix("humble", "a", "1111");
        let partial = cache.prefix("humble", "b", "2222");
        std::fs::create_dir_all(&done).unwrap();
        std::fs::create_dir_all(&partial).unwrap();
        std::fs::write(done.join(BUILD_RECORD), "x").unwrap();

        let list = cache.list();
        assert_eq!(list.len(), 2);
        assert!(
            list.iter()
                .any(|e| e.package == "a" && e.last_used.is_some())
        );

        // Recent complete prefixes survive; incomplete ones do not.
        let removed = cache.gc(Duration::from_secs(3600)).unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].package, "b");
        assert!(done.exists());

        cache.clean().unwrap();
        assert!(!cache.root.exists());
    }
}
