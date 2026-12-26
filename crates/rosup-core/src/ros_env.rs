//! The layered ROS environment of every command (Phase 4.3).
//!
//! rosup builds the environment of `build`, `test`, `run`, `launch`, `env`,
//! and `shell` from `rosup.toml`, so the user never sources a setup script:
//!
//! ```text
//! 0. Inherited environment, with previously sourced ROS prefixes removed
//! 1. Base distro            [resolve] distro-prefix, else $ROSUP_DISTRO_ROOT/<d>
//!                           (default /opt/ros/<d>)
//! 2. [resolve] overlays     setup.bash via bash, underlay first (cached)
//! 3. Dependency prefixes    <cache>/install/<distro>/<pkg>/<hash> (topological)
//! 4. Workspace install      <project>/install (test, run, launch, env, shell)
//! ```
//!
//! Layers 1, 3, and 4 are applied without a shell: the DSV files of each
//! package are interpreted the way ament's and colcon's
//! `_local_setup_util*.py` interpret them at `source` time. Hooks that exist
//! only as shell scripts (no `.dsv` sibling) cannot be applied; they are
//! reported in [`RosEnv::shell_only_hooks`].

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::overlay;

/// An environment: variable name → value.
pub type Env = BTreeMap<String, String>;

/// Root of system distro installs, overridable for tests and unusual layouts.
pub const DISTRO_ROOT_ENV: &str = "ROSUP_DISTRO_ROOT";
const DEFAULT_DISTRO_ROOT: &str = "/opt/ros";

/// Path-list variables that sourcing a ROS prefix extends.
const PATH_VARS: &[&str] = &[
    "AMENT_PREFIX_PATH",
    "CMAKE_PREFIX_PATH",
    "COLCON_PREFIX_PATH",
    "PYTHONPATH",
    "LD_LIBRARY_PATH",
    "PATH",
    "PKG_CONFIG_PATH",
    "ROS_PACKAGE_PATH",
];

/// Scalar variables set by sourcing a ROS prefix (re-set by the base layer).
const SOURCED_VARS: &[&str] = &[
    "ROS_DISTRO",
    "ROS_VERSION",
    "ROS_PYTHON_VERSION",
    "AMENT_CURRENT_PREFIX",
    "COLCON_CURRENT_PREFIX",
];

#[derive(Debug, Error)]
pub enum EnvError {
    #[error(
        "ROS 2 {distro} not found (looked in {searched})\n\
         hint: install it with `rosup distro install {distro}` (Ubuntu), build it \
         with `rosup distro install {distro} --source` (any Linux), or set \
         `[resolve] distro-prefix` in rosup.toml"
    )]
    DistroNotFound { distro: String, searched: String },
    #[error(
        "the shell has ROS {sourced} sourced, but this project uses {wanted}\n\
         hint: drop --inherit-env (rosup then ignores the sourced environment), \
         or open a shell without ROS {sourced} sourced"
    )]
    DistroMismatch { sourced: String, wanted: String },
    #[error("circular dependency between packages in {prefix}: {packages}")]
    Cycle { prefix: String, packages: String },
    #[error(transparent)]
    Overlay(#[from] overlay::OverlayError),
}

/// What to put into the environment.
#[derive(Debug, Default, Clone)]
pub struct EnvRequest {
    /// `ros-distro` from `rosup.toml`; `None` falls back to `ROS_DISTRO`.
    pub distro: Option<String>,
    /// `[resolve] distro-prefix`.
    pub distro_prefix: Option<PathBuf>,
    /// `[resolve] overlays`, underlay first.
    pub overlays: Vec<PathBuf>,
    /// Dependency prefixes from the artifact cache (package, prefix), in
    /// topological order.
    pub dep_prefixes: Vec<(String, PathBuf)>,
    /// `<project>/install`.
    pub workspace_install: Option<PathBuf>,
    /// Keep the inherited ROS environment instead of scrubbing it.
    pub inherit: bool,
    /// Where cached overlay environments live (`<cache>/env`).
    pub cache_dir: Option<PathBuf>,
}

/// The computed environment and how it was assembled.
#[derive(Debug, Default)]
pub struct RosEnv {
    pub env: Env,
    /// The base distro prefix applied as layer 1, if any.
    pub base: Option<PathBuf>,
    /// The distro the environment is for.
    pub distro: Option<String>,
    /// Shell-only hooks that could not be applied without a shell.
    pub shell_only_hooks: Vec<PathBuf>,
}

impl RosEnv {
    /// `AMENT_PREFIX_PATH` of the environment (empty if unset).
    pub fn ament_prefix_path(&self) -> &str {
        self.env.get("AMENT_PREFIX_PATH").map_or("", String::as_str)
    }
}

/// Build the layered environment for `req` on top of `inherited`.
pub fn build(req: &EnvRequest, inherited: &Env) -> Result<RosEnv, EnvError> {
    let sourced = inherited.get("ROS_DISTRO").filter(|d| !d.is_empty());
    let distro = req.distro.clone().or_else(|| sourced.cloned());
    let mut out = RosEnv {
        distro: distro.clone(),
        ..RosEnv::default()
    };

    out.env = match (&distro, req.inherit) {
        (Some(wanted), true) => {
            if let Some(sourced) = sourced.filter(|s| *s != wanted) {
                return Err(EnvError::DistroMismatch {
                    sourced: sourced.clone(),
                    wanted: wanted.clone(),
                });
            }
            inherited.clone()
        }
        (Some(_), false) => scrub(inherited),
        (None, _) => inherited.clone(),
    };

    if let Some(distro) = &distro {
        match find_distro_prefix(distro, req.distro_prefix.as_deref()) {
            Ok(prefix) => {
                apply_prefix(&mut out.env, &prefix, &mut out.shell_only_hooks)?;
                out.base = Some(prefix);
            }
            // A distro the user sourced from a non-standard location (e.g. a
            // source build) keeps working: use the inherited environment.
            Err(e) => {
                let user_sourced = sourced == Some(distro)
                    && inherited
                        .get("AMENT_PREFIX_PATH")
                        .is_some_and(|p| !p.is_empty());
                if !user_sourced {
                    return Err(e);
                }
                tracing::debug!("{e}; using the sourced ROS {distro} environment");
                out.env = inherited.clone();
            }
        }
    }

    if !req.overlays.is_empty() {
        out.env = overlay::source_overlays(&req.overlays, &out.env, req.cache_dir.as_deref())?;
    }
    for (pkg, prefix) in &req.dep_prefixes {
        apply_package(&mut out.env, prefix, pkg, &mut out.shell_only_hooks);
    }
    if let Some(install) = &req.workspace_install
        && install.is_dir()
    {
        apply_prefix(&mut out.env, install, &mut out.shell_only_hooks)?;
    }
    Ok(out)
}

/// The system distro root: `$ROSUP_DISTRO_ROOT`, else `/opt/ros`.
pub fn system_distro_root() -> PathBuf {
    std::env::var_os(DISTRO_ROOT_ENV)
        .filter(|v| !v.is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_DISTRO_ROOT), PathBuf::from)
}

/// The base prefix of `distro`: `configured`, else
/// `$ROSUP_DISTRO_ROOT/<d>` (default `/opt/ros/<d>`), else the copy
/// `rosup distro install --archive` unpacked into the rosup data dir.
pub fn find_distro_prefix(distro: &str, configured: Option<&Path>) -> Result<PathBuf, EnvError> {
    let candidates: Vec<PathBuf> = match configured {
        Some(path) => vec![path.to_path_buf()],
        None => std::iter::once(system_distro_root().join(distro))
            .chain(crate::distro::managed_prefix(distro).ok())
            .collect(),
    };
    if let Some(found) = candidates.iter().find(|c| c.is_dir()) {
        return Ok(found.clone());
    }
    Err(EnvError::DistroNotFound {
        distro: distro.to_owned(),
        searched: candidates
            .iter()
            .map(|c| c.display().to_string())
            .collect::<Vec<_>>()
            .join(", "),
    })
}

// ── Clean base ──────────────────────────────────────────────────────────────

/// Remove a previously sourced ROS environment from `env`.
///
/// The sourced prefixes are exactly the entries of `AMENT_PREFIX_PATH` and
/// `COLCON_PREFIX_PATH`; every path-list entry at or below one of them is
/// dropped, as are the scalar variables sourcing sets. Variables the user
/// sets by hand (`ROS_DOMAIN_ID`, `RMW_IMPLEMENTATION`, ...) are kept.
pub fn scrub(env: &Env) -> Env {
    let prefixes: Vec<PathBuf> = ["AMENT_PREFIX_PATH", "COLCON_PREFIX_PATH"]
        .iter()
        .filter_map(|var| env.get(*var))
        .flat_map(|v| v.split(':'))
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        // Never treat a system root as a ROS prefix.
        .filter(|p| !matches!(p.to_str(), Some("/" | "/usr" | "/usr/local")))
        .collect();

    let mut out = env.clone();
    for var in SOURCED_VARS {
        out.remove(*var);
    }
    for var in PATH_VARS {
        let Some(value) = env.get(*var) else {
            continue;
        };
        let kept: Vec<&str> = value
            .split(':')
            .filter(|entry| {
                !entry.is_empty() && !prefixes.iter().any(|p| Path::new(entry).starts_with(p))
            })
            .collect();
        if kept.is_empty() {
            out.remove(*var);
        } else {
            out.insert((*var).to_owned(), kept.join(":"));
        }
    }
    out
}

// ── Prefix application ──────────────────────────────────────────────────────

/// Apply an install prefix: a colcon install (`.colcon_install_layout`
/// present) or a merged ament prefix such as `/opt/ros/<d>`.
pub fn apply_prefix(
    env: &mut Env,
    prefix: &Path,
    hooks: &mut Vec<PathBuf>,
) -> Result<(), EnvError> {
    if prefix.join(".colcon_install_layout").is_file() {
        apply_colcon_prefix(env, prefix, hooks)
    } else {
        apply_ament_prefix(env, prefix, hooks)
    }
}

/// Apply a merged ament prefix the way `<prefix>/local_setup.sh` does
/// (ament_package's `_local_setup_util.py`).
pub fn apply_ament_prefix(
    env: &mut Env,
    prefix: &Path,
    hooks: &mut Vec<PathBuf>,
) -> Result<(), EnvError> {
    let index = prefix.join("share/ament_index/resource_index");
    let mut packages: HashMap<String, BTreeSet<String>> = HashMap::new();
    for name in list_files(&index.join("packages")) {
        let deps = std::fs::read_to_string(index.join("package_run_dependencies").join(&name))
            .map(|c| split_nonempty(&c, ';'))
            .unwrap_or_default();
        packages.insert(name, deps);
    }
    let mut state = DsvState::default();
    for pkg in order_packages(packages, prefix)? {
        let dsv = prefix.join("share").join(&pkg).join("package.dsv");
        if dsv.is_file() {
            process_dsv(&dsv, prefix, env, &mut state, hooks);
        } else {
            let script = prefix.join("share").join(&pkg).join("local_setup.sh");
            if script.is_file() {
                hooks.push(script);
            }
        }
    }
    Ok(())
}

/// Apply a colcon install the way `<install>/local_setup.sh` does
/// (colcon's `_local_setup_util_sh.py`): isolated or merged layout.
pub fn apply_colcon_prefix(
    env: &mut Env,
    install: &Path,
    hooks: &mut Vec<PathBuf>,
) -> Result<(), EnvError> {
    let merged = std::fs::read_to_string(install.join(".colcon_install_layout"))
        .is_ok_and(|l| l.trim() == "merged");
    let marker =
        |pkg_prefix: &Path, pkg: &str| pkg_prefix.join("share/colcon-core/packages").join(pkg);
    let mut packages: HashMap<String, BTreeSet<String>> = HashMap::new();
    if merged {
        for name in list_files(&install.join("share/colcon-core/packages")) {
            let deps = read_colcon_deps(&marker(install, &name));
            packages.insert(name, deps);
        }
    } else {
        for name in list_dirs(install) {
            let file = marker(&install.join(&name), &name);
            if file.is_file() {
                packages.insert(name, read_colcon_deps(&file));
            }
        }
    }

    prepend_unique(env, "COLCON_PREFIX_PATH", &install.display().to_string());
    let mut state = DsvState::default();
    for pkg in order_packages(packages, install)? {
        let pkg_prefix = if merged {
            install.to_path_buf()
        } else {
            install.join(&pkg)
        };
        let dsv = pkg_prefix.join("share").join(&pkg).join("package.dsv");
        if dsv.is_file() {
            process_dsv(&dsv, &pkg_prefix, env, &mut state, hooks);
        }
    }
    Ok(())
}

/// Apply one installed package: `<pkg_prefix>/share/<pkg>/package.dsv`
/// (a colcon isolated prefix, or a merged prefix holding the package).
pub fn apply_package(env: &mut Env, pkg_prefix: &Path, pkg: &str, hooks: &mut Vec<PathBuf>) {
    let dsv = pkg_prefix.join("share").join(pkg).join("package.dsv");
    if dsv.is_file() {
        process_dsv(&dsv, pkg_prefix, env, &mut DsvState::default(), hooks);
    }
}

fn read_colcon_deps(path: &Path) -> BTreeSet<String> {
    std::fs::read_to_string(path)
        .map(|c| split_nonempty(c.trim(), ':'))
        .unwrap_or_default()
}

fn split_nonempty(s: &str, sep: char) -> BTreeSet<String> {
    s.split(sep)
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(str::to_owned)
        .collect()
}

fn list_files(dir: &Path) -> Vec<String> {
    list_entries(dir, |t| t.is_file())
}

fn list_dirs(dir: &Path) -> Vec<String> {
    list_entries(dir, |t| t.is_dir())
}

fn list_entries(dir: &Path, keep: impl Fn(&std::fs::FileType) -> bool) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter(|e| {
            // Follow symlinks, as Path::is_file / is_dir do.
            std::fs::metadata(e.path()).is_ok_and(|m| keep(&m.file_type()))
        })
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect()
}

/// Topological order, alphabetical among ready packages — the order both
/// ament and colcon use, so the result matches sourcing exactly.
fn order_packages(
    mut packages: HashMap<String, BTreeSet<String>>,
    prefix: &Path,
) -> Result<Vec<String>, EnvError> {
    let names: BTreeSet<String> = packages.keys().cloned().collect();
    for deps in packages.values_mut() {
        deps.retain(|d| names.contains(d));
    }
    let mut ordered = Vec::with_capacity(packages.len());
    while !packages.is_empty() {
        let Some(next) = packages
            .iter()
            .filter(|(_, deps)| deps.is_empty())
            .map(|(name, _)| name.clone())
            .min()
        else {
            let mut cycle: Vec<&String> = packages.keys().collect();
            cycle.sort();
            return Err(EnvError::Cycle {
                prefix: prefix.display().to_string(),
                packages: cycle
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
            });
        };
        packages.remove(&next);
        for deps in packages.values_mut() {
            deps.remove(&next);
        }
        ordered.push(next);
    }
    Ok(ordered)
}

// ── DSV interpretation ──────────────────────────────────────────────────────

/// Values already added to each list variable, as `_local_setup_util.py`
/// tracks them (seeded from the variable's value on first use).
#[derive(Default)]
struct DsvState {
    seen: HashMap<String, BTreeSet<String>>,
}

impl DsvState {
    fn first_add(&mut self, env: &Env, name: &str, value: &str) -> bool {
        let seen = self.seen.entry(name.to_owned()).or_insert_with(|| {
            env.get(name)
                .map(|v| split_nonempty(v, ':'))
                .unwrap_or_default()
        });
        seen.insert(value.to_owned())
    }
}

fn process_dsv(
    dsv: &Path,
    prefix: &Path,
    env: &mut Env,
    state: &mut DsvState,
    hooks: &mut Vec<PathBuf>,
) {
    let Ok(content) = std::fs::read_to_string(dsv) else {
        return;
    };
    // Source lines are grouped by basename; a basename with a `.dsv`
    // sibling is processed as DSV, otherwise it is a shell-only hook.
    let mut sources: Vec<String> = Vec::new();
    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Some((kind, rest)) = line.split_once(';') else {
            tracing::warn!("{}: line without `;`: {line}", dsv.display());
            continue;
        };
        if kind == "source" {
            let Some((base, ext)) = rest.rsplit_once('.') else {
                continue;
            };
            // As sourcing with `sh` + `bash` would select.
            if matches!(ext, "sh" | "bash" | "dsv") && !sources.iter().any(|b| b == base) {
                sources.push(base.to_owned());
            }
        } else {
            apply_line(kind, rest, prefix, env, state, dsv);
        }
    }
    for base in sources {
        let base = if Path::new(&base).is_absolute() {
            PathBuf::from(&base)
        } else {
            prefix.join(&base)
        };
        let as_dsv = base.with_extension_str("dsv");
        if as_dsv.is_file() {
            process_dsv(&as_dsv, prefix, env, state, hooks);
        } else {
            hooks.push(base.with_extension_str("sh"));
        }
    }
}

fn apply_line(
    kind: &str,
    rest: &str,
    prefix: &Path,
    env: &mut Env,
    state: &mut DsvState,
    dsv: &Path,
) {
    match kind {
        "set" | "set-if-unset" => {
            let Some((name, value)) = rest.split_once(';') else {
                return;
            };
            let prefixed = if value.is_empty() {
                prefix.to_path_buf()
            } else {
                prefix.join(value)
            };
            let value = if prefixed.exists() {
                prefixed.display().to_string()
            } else {
                value.to_owned()
            };
            if kind == "set" || env.get(name).is_none_or(String::is_empty) {
                env.insert(name.to_owned(), value);
            }
        }
        "prepend-non-duplicate" | "prepend-non-duplicate-if-exists" | "append-non-duplicate" => {
            let mut parts = rest.split(';');
            let Some(name) = parts.next() else {
                return;
            };
            for value in parts {
                let value = if value.is_empty() {
                    prefix.to_path_buf()
                } else {
                    prefix.join(value)
                };
                if kind == "prepend-non-duplicate-if-exists" && !value.exists() {
                    continue;
                }
                let value = value.display().to_string();
                if !state.first_add(env, name, &value) {
                    continue;
                }
                if kind == "append-non-duplicate" {
                    append(env, name, &value);
                } else {
                    prepend(env, name, &value);
                }
            }
        }
        other => tracing::warn!("{}: unknown DSV type `{other}`", dsv.display()),
    }
}

trait WithExtensionStr {
    fn with_extension_str(&self, ext: &str) -> PathBuf;
}

impl WithExtensionStr for PathBuf {
    /// Append `.ext` (the basename may itself contain dots, e.g.
    /// `1.ros_distro`, so `Path::with_extension` would replace `ros_distro`).
    fn with_extension_str(&self, ext: &str) -> PathBuf {
        let mut s = self.clone().into_os_string();
        s.push(".");
        s.push(ext);
        PathBuf::from(s)
    }
}

fn prepend(env: &mut Env, name: &str, value: &str) {
    match env.get(name).filter(|v| !v.is_empty()) {
        Some(old) => {
            let new = format!("{value}:{old}");
            env.insert(name.to_owned(), new);
        }
        None => {
            env.insert(name.to_owned(), value.to_owned());
        }
    }
}

fn append(env: &mut Env, name: &str, value: &str) {
    match env.get(name).filter(|v| !v.is_empty()) {
        Some(old) => {
            let new = format!("{old}:{value}");
            env.insert(name.to_owned(), new);
        }
        None => {
            env.insert(name.to_owned(), value.to_owned());
        }
    }
}

fn prepend_unique(env: &mut Env, name: &str, value: &str) {
    let present = env
        .get(name)
        .is_some_and(|v| v.split(':').any(|e| e == value));
    if !present {
        prepend(env, name, value);
    }
}

// ── Overlay cache key ───────────────────────────────────────────────────────

/// Cache key for sourcing `overlays` on top of `base`: the base
/// environment, each overlay path, and the modification times that change
/// when an overlay is rebuilt.
pub fn overlay_cache_key(overlays: &[PathBuf], base: &Env) -> String {
    let mut h = Sha256::new();
    // Bump when the capture changes, so older cache files are not reused
    // (v2: setup script output no longer mixed into the environment).
    h.update(b"v2\0");
    for (k, v) in base {
        h.update(k.as_bytes());
        h.update(b"=");
        h.update(v.as_bytes());
        h.update(b"\0");
    }
    for prefix in overlays {
        h.update(prefix.as_os_str().as_encoded_bytes());
        h.update(b"\0");
        for rel in [
            "setup.bash",
            "local_setup.bash",
            "",
            "share/ament_index/resource_index/packages",
            "share/colcon-core/packages",
        ] {
            let mtime = std::fs::metadata(prefix.join(rel))
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            h.update(mtime.to_le_bytes());
        }
    }
    h.finalize()
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The current process environment (UTF-8 variables only).
pub fn process_env() -> Env {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::copy_fixture_dir;
    use tempfile::TempDir;

    fn env(pairs: &[(&str, &str)]) -> Env {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    fn fake_distro(tmp: &TempDir) -> PathBuf {
        let prefix = tmp.path().join("humble");
        copy_fixture_dir("ros_prefix/ament_merged", &prefix);
        prefix
    }

    #[test]
    fn ament_prefix_applies_packages_in_topological_order() {
        let tmp = TempDir::new().unwrap();
        let prefix = fake_distro(&tmp);
        let mut e = env(&[("PATH", "/usr/bin")]);
        let mut hooks = Vec::new();
        apply_ament_prefix(&mut e, &prefix, &mut hooks).unwrap();

        let p = prefix.display().to_string();
        assert_eq!(e["ROS_DISTRO"], "humble");
        assert_eq!(e["ROS_VERSION"], "2");
        assert_eq!(e["AMENT_PREFIX_PATH"], p);
        assert_eq!(e["PATH"], format!("{p}/bin:/usr/bin"));
        assert_eq!(
            e["PYTHONPATH"],
            format!("{p}/local/lib/python3.10/dist-packages")
        );
        assert_eq!(e["LD_LIBRARY_PATH"], format!("{p}/lib"));
        // `prepend-non-duplicate-if-exists` with a missing path is skipped.
        assert!(!e.contains_key("CMAKE_PREFIX_PATH"));
        // A hook without a .dsv sibling is reported, not applied.
        assert_eq!(
            hooks,
            [prefix.join("share/ros_environment/environment/0.ros_distro_check.sh")]
        );
    }

    #[test]
    fn set_if_unset_keeps_user_value() {
        let tmp = TempDir::new().unwrap();
        let prefix = fake_distro(&tmp);
        let mut e = env(&[("ROS_LOCALHOST_ONLY", "1")]);
        apply_ament_prefix(&mut e, &prefix, &mut Vec::new()).unwrap();
        assert_eq!(e["ROS_LOCALHOST_ONLY"], "1");

        let mut e = Env::new();
        apply_ament_prefix(&mut e, &prefix, &mut Vec::new()).unwrap();
        assert_eq!(e["ROS_LOCALHOST_ONLY"], "0");
    }

    #[test]
    fn colcon_isolated_install_is_applied_in_dep_order() {
        let tmp = TempDir::new().unwrap();
        let install = tmp.path().join("install");
        copy_fixture_dir("ros_prefix/colcon_isolated", &install);
        let mut e = Env::new();
        apply_colcon_prefix(&mut e, &install, &mut Vec::new()).unwrap();
        let i = install.display().to_string();
        assert_eq!(e["COLCON_PREFIX_PATH"], i);
        // pkg_b depends on pkg_a, so pkg_b is applied last and comes first.
        assert_eq!(e["AMENT_PREFIX_PATH"], format!("{i}/pkg_b:{i}/pkg_a"));
    }

    #[test]
    fn apply_prefix_detects_layout() {
        let tmp = TempDir::new().unwrap();
        let install = tmp.path().join("install");
        copy_fixture_dir("ros_prefix/colcon_isolated", &install);
        let mut e = Env::new();
        apply_prefix(&mut e, &install, &mut Vec::new()).unwrap();
        assert!(e.contains_key("COLCON_PREFIX_PATH"));
    }

    #[test]
    fn scrub_removes_sourced_prefixes_only() {
        let e = env(&[
            ("AMENT_PREFIX_PATH", "/opt/ros/jazzy:/ws/install/pkg"),
            ("COLCON_PREFIX_PATH", "/ws/install"),
            ("PATH", "/opt/ros/jazzy/bin:/home/u/.cargo/bin:/usr/bin"),
            ("PYTHONPATH", "/opt/ros/jazzy/lib/python3.12/site-packages"),
            ("ROS_DISTRO", "jazzy"),
            ("ROS_DOMAIN_ID", "7"),
        ]);
        let s = scrub(&e);
        assert_eq!(s["PATH"], "/home/u/.cargo/bin:/usr/bin");
        assert!(!s.contains_key("AMENT_PREFIX_PATH"));
        assert!(!s.contains_key("COLCON_PREFIX_PATH"));
        assert!(!s.contains_key("PYTHONPATH"));
        assert!(!s.contains_key("ROS_DISTRO"));
        assert_eq!(s["ROS_DOMAIN_ID"], "7");
    }

    #[test]
    fn scrub_never_treats_usr_as_prefix() {
        let e = env(&[("AMENT_PREFIX_PATH", "/usr"), ("PATH", "/usr/bin")]);
        assert_eq!(scrub(&e)["PATH"], "/usr/bin");
    }

    #[test]
    fn build_replaces_foreign_distro_and_layers_installs() {
        let tmp = TempDir::new().unwrap();
        let base = fake_distro(&tmp);
        let install = tmp.path().join("install");
        copy_fixture_dir("ros_prefix/colcon_isolated", &install);
        let inherited = env(&[
            ("ROS_DISTRO", "jazzy"),
            ("AMENT_PREFIX_PATH", "/opt/ros/jazzy"),
            ("PATH", "/opt/ros/jazzy/bin:/usr/bin"),
        ]);
        let req = EnvRequest {
            distro: Some("humble".into()),
            distro_prefix: Some(base.clone()),
            workspace_install: Some(install.clone()),
            ..EnvRequest::default()
        };
        let out = build(&req, &inherited).unwrap();
        assert_eq!(out.base.as_deref(), Some(base.as_path()));
        assert_eq!(out.env["ROS_DISTRO"], "humble");
        let i = install.display().to_string();
        assert_eq!(
            out.ament_prefix_path(),
            format!("{i}/pkg_b:{i}/pkg_a:{}", base.display())
        );
        assert!(!out.env["PATH"].contains("jazzy"));
    }

    #[test]
    fn build_with_inherit_rejects_other_distro() {
        let tmp = TempDir::new().unwrap();
        let req = EnvRequest {
            distro: Some("humble".into()),
            distro_prefix: Some(fake_distro(&tmp)),
            inherit: true,
            ..EnvRequest::default()
        };
        let err = build(&req, &env(&[("ROS_DISTRO", "jazzy")])).unwrap_err();
        assert!(matches!(err, EnvError::DistroMismatch { .. }));
    }

    #[test]
    fn missing_distro_errors_unless_user_sourced_it() {
        let req = EnvRequest {
            distro: Some("humble".into()),
            distro_prefix: Some("/nonexistent/humble".into()),
            ..EnvRequest::default()
        };
        assert!(matches!(
            build(&req, &Env::new()),
            Err(EnvError::DistroNotFound { .. })
        ));
        let sourced = env(&[
            ("ROS_DISTRO", "humble"),
            ("AMENT_PREFIX_PATH", "/home/u/ros2_humble/install"),
        ]);
        let out = build(&req, &sourced).unwrap();
        assert_eq!(out.ament_prefix_path(), "/home/u/ros2_humble/install");
    }

    #[test]
    fn no_distro_keeps_inherited_env() {
        let inherited = env(&[("PATH", "/usr/bin")]);
        let out = build(&EnvRequest::default(), &inherited).unwrap();
        assert_eq!(out.env, inherited);
        assert!(out.base.is_none());
    }

    #[test]
    fn overlay_cache_key_changes_with_base_env() {
        let a = overlay_cache_key(&[PathBuf::from("/x")], &env(&[("A", "1")]));
        let b = overlay_cache_key(&[PathBuf::from("/x")], &env(&[("A", "2")]));
        assert_ne!(a, b);
    }

    /// The native environment for `/opt/ros/<d>` must equal what
    /// `source /opt/ros/<d>/setup.bash` produces (Phase 7.3 acceptance).
    #[test]
    #[ignore = "requires /opt/ros/<distro>; run with `just test-ros`"]
    fn native_matches_bash_for_installed_distro() {
        let root = Path::new(DEFAULT_DISTRO_ROOT);
        let prefix = std::fs::read_dir(root)
            .expect("/opt/ros")
            .filter_map(Result::ok)
            .map(|e| e.path())
            .next()
            .expect("an installed distro");
        let base = env(&[("PATH", "/usr/bin:/bin"), ("HOME", "/tmp")]);

        let output = std::process::Command::new("bash")
            .arg("-c")
            .arg("source \"$1/setup.bash\" && env -0")
            .arg("--")
            .arg(&prefix)
            .env_clear()
            .envs(&base)
            .output()
            .unwrap();
        assert!(output.status.success());
        let mut sourced: Env = String::from_utf8_lossy(&output.stdout)
            .split('\0')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        // Shell bookkeeping, not part of the ROS environment.
        for k in ["PWD", "SHLVL", "_", "OLDPWD"] {
            sourced.remove(k);
        }

        let mut native = base.clone();
        apply_ament_prefix(&mut native, &prefix, &mut Vec::new()).unwrap();
        assert_eq!(native, sourced);
    }
}
