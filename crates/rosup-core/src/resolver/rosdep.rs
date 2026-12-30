use std::collections::HashMap;
use std::process::Command;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum RosdepError {
    #[error("rosdep not found — install it with: sudo apt-get install python3-rosdep")]
    NotFound,
    #[error("{}", not_initialised_hint())]
    NotInitialised,
    #[error("rosdep error: {0}")]
    Other(String),
    #[error("io error running rosdep: {0}")]
    Io(#[from] std::io::Error),
    /// apt has no candidate for these packages (none for this platform or
    /// architecture, or the package lists are stale). The others were
    /// installed.
    #[error(
        "apt has no installable version of: {}\n\
         hint: the rest were installed. If these are not available on this platform, \
         `rosup ignore <dep>` drops the dependency (or exclude the package that needs it); \
         if the apt lists are stale, run `sudo apt-get update`",
        .0.join(", ")
    )]
    AptUnavailable(Vec<String>),
}

/// What to run when rosdep has no database: only `rosdep update` once
/// `rosdep init` has written its sources list (a second `rosdep init`
/// fails).
fn not_initialised_hint() -> &'static str {
    let initialised =
        std::fs::read_dir("/etc/ros/rosdep/sources.list.d").is_ok_and(|mut d| d.next().is_some());
    if initialised {
        "rosdep has no database yet — run: rosdep update"
    } else {
        "rosdep has no database yet — run: sudo rosdep init; rosdep update"
    }
}

/// Result of resolving one rosdep key.
#[derive(Debug, Clone)]
pub struct RosdepResolution {
    /// Platform installer (e.g. "apt").
    pub installer: String,
    /// Platform packages (e.g. ["ros-humble-rclcpp"]).
    pub packages: Vec<String>,
}

/// Check whether rosdep can resolve `dep` for the given distro.
pub fn resolve(dep: &str, distro: &str) -> Result<RosdepResolution, RosdepError> {
    let out = rosdep_cmd()
        .args(["resolve", dep, "--rosdistro", distro])
        .env("ROS_PYTHON_VERSION", "3")
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                RosdepError::NotFound
            } else {
                RosdepError::Io(e)
            }
        })?;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);

    if !out.status.success() {
        if stderr.contains("No definition") || stderr.contains("no rosdep rule") {
            return Err(RosdepError::Other(format!("no rosdep rule for '{dep}'")));
        }
        if stderr.contains("rosdep update") || stderr.contains("not been initialized") {
            return Err(RosdepError::NotInitialised);
        }
        return Err(RosdepError::Other(stderr.trim().to_owned()));
    }

    parse_resolve_output(&stdout)
}

/// Resolve many rosdep keys at once.
///
/// `rosdep resolve` accepts several keys and prints one `#ROSDEP[key]`
/// block per key; most of its run time is loading its database, so one
/// call per chunk of keys (chunks run in parallel) is far faster than one
/// call per key. Each key maps to its resolution, or `None` when rosdep
/// has no rule for it. With `cache_dir`, results are kept between runs
/// in `<cache_dir>/rosdep-resolve.json`, valid while rosdep's sources
/// cache, the rosdep environment and the distro stay the same.
pub fn resolve_many(
    keys: &[&str],
    distro: &str,
    cache_dir: Option<&std::path::Path>,
) -> Result<HashMap<String, Option<RosdepResolution>>, RosdepError> {
    let fingerprint = cache_dir.and_then(|_| cache_fingerprint(distro));
    let cache_file = cache_dir.map(|d| d.join("rosdep-resolve.json"));
    let mut cached = match (&cache_file, &fingerprint) {
        (Some(file), Some(fp)) => load_resolve_cache(file, fp),
        _ => HashMap::new(),
    };

    let mut out: HashMap<String, Option<RosdepResolution>> = HashMap::new();
    let mut todo: Vec<&str> = Vec::new();
    for &key in keys {
        match cached.get(key) {
            Some(hit) => {
                out.insert(key.to_owned(), hit.clone());
            }
            None if !todo.contains(&key) => todo.push(key),
            None => {}
        }
    }
    if todo.is_empty() {
        return Ok(out);
    }

    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(16);
    let chunk = todo.len().div_ceil(workers).max(16);
    let results: Vec<Result<HashMap<String, Option<RosdepResolution>>, RosdepError>> =
        std::thread::scope(|scope| {
            let handles: Vec<_> = todo
                .chunks(chunk)
                .map(|keys| scope.spawn(move || resolve_chunk(keys, distro)))
                .collect();
            handles
                .into_iter()
                .map(|h| {
                    h.join().unwrap_or_else(|_| {
                        Err(RosdepError::Other("rosdep thread panicked".into()))
                    })
                })
                .collect()
        });
    let mut fresh = HashMap::new();
    for r in results {
        fresh.extend(r?);
    }

    if let (Some(file), Some(fp)) = (&cache_file, &fingerprint) {
        cached.extend(fresh.clone());
        save_resolve_cache(file, fp, &cached);
    }
    out.extend(fresh);
    Ok(out)
}

/// One `rosdep resolve k1 k2 ...` call.
fn resolve_chunk(
    keys: &[&str],
    distro: &str,
) -> Result<HashMap<String, Option<RosdepResolution>>, RosdepError> {
    if let [key] = keys {
        return match resolve(key, distro) {
            Ok(r) => Ok(HashMap::from([((*key).to_owned(), Some(r))])),
            Err(RosdepError::Other(_)) => Ok(HashMap::from([((*key).to_owned(), None)])),
            Err(e) => Err(e),
        };
    }
    let out = rosdep_cmd()
        .arg("resolve")
        .args(keys)
        .args(["--rosdistro", distro])
        .env("ROS_PYTHON_VERSION", "3")
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                RosdepError::NotFound
            } else {
                RosdepError::Io(e)
            }
        })?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed = parse_multi_resolve_output(&stdout);
    if parsed.is_empty() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("rosdep update") || stderr.contains("not been initialized") {
            return Err(RosdepError::NotInitialised);
        }
        // Not the multi-key format (an older rosdep, or a wrapper): fall
        // back to one call per key.
        let mut map = HashMap::new();
        for &key in keys {
            map.extend(resolve_chunk(&[key], distro)?);
        }
        return Ok(map);
    }
    let mut map: HashMap<String, Option<RosdepResolution>> =
        keys.iter().map(|k| ((*k).to_owned(), None)).collect();
    map.extend(parsed.into_iter().map(|(k, r)| (k, Some(r))));
    Ok(map)
}

/// Parse `rosdep resolve k1 k2 ...` stdout: a `#ROSDEP[key]` line, then
/// `#installer` and the packages for each key it resolved. Keys without
/// a rule have a header and nothing else, so they are left out.
fn parse_multi_resolve_output(stdout: &str) -> HashMap<String, RosdepResolution> {
    let mut map = HashMap::new();
    let mut key: Option<String> = None;
    let mut installer: Option<String> = None;
    for line in stdout.lines() {
        let line = line.trim();
        if let Some(k) = line
            .strip_prefix("#ROSDEP[")
            .and_then(|l| l.strip_suffix(']'))
        {
            key = Some(k.to_owned());
            installer = None;
        } else if let Some(inst) = line.strip_prefix('#') {
            installer = Some(inst.trim().to_owned());
        } else if !line.is_empty()
            && let (Some(k), Some(inst)) = (&key, &installer)
        {
            map.entry(k.clone())
                .or_insert_with(|| RosdepResolution {
                    installer: inst.clone(),
                    packages: Vec::new(),
                })
                .packages
                .extend(line.split_whitespace().map(str::to_owned));
        }
    }
    map
}

/// What the cached resolutions depend on: the distro, the rosdep
/// environment (private sources) and the modification time of rosdep's
/// sources cache, which `rosdep update` rewrites. `None` when that cache
/// cannot be found, so nothing is cached.
fn cache_fingerprint(distro: &str) -> Option<String> {
    use std::hash::{Hash, Hasher};
    let env: Vec<(String, String)> = ROSDEP_ENV.lock().map(|e| e.clone()).unwrap_or_default();
    let ros_home = env
        .iter()
        .find(|(k, _)| k == "ROS_HOME")
        .map(|(_, v)| std::path::PathBuf::from(v))
        .or_else(|| std::env::var_os("ROS_HOME").map(std::path::PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".ros")))?;
    let index = ros_home.join("rosdep/sources.cache/index");
    let mtime = std::fs::metadata(&index).and_then(|m| m.modified()).ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    distro.hash(&mut h);
    env.hash(&mut h);
    mtime.hash(&mut h);
    std::env::var("ROS_OS_OVERRIDE").ok().hash(&mut h);
    Some(format!("{:016x}", h.finish()))
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ResolveCache {
    fingerprint: String,
    keys: HashMap<String, Option<(String, Vec<String>)>>,
}

fn load_resolve_cache(
    file: &std::path::Path,
    fingerprint: &str,
) -> HashMap<String, Option<RosdepResolution>> {
    let Ok(text) = std::fs::read_to_string(file) else {
        return HashMap::new();
    };
    match serde_json::from_str::<ResolveCache>(&text) {
        Ok(c) if c.fingerprint == fingerprint => c
            .keys
            .into_iter()
            .map(|(k, v)| {
                let r = v.map(|(installer, packages)| RosdepResolution {
                    installer,
                    packages,
                });
                (k, r)
            })
            .collect(),
        _ => HashMap::new(),
    }
}

fn save_resolve_cache(
    file: &std::path::Path,
    fingerprint: &str,
    map: &HashMap<String, Option<RosdepResolution>>,
) {
    let cache = ResolveCache {
        fingerprint: fingerprint.to_owned(),
        keys: map
            .iter()
            .map(|(k, v)| {
                let v = v
                    .as_ref()
                    .map(|r| (r.installer.clone(), r.packages.clone()));
                (k.clone(), v)
            })
            .collect(),
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = file.with_extension("json.tmp");
    if let Ok(text) = serde_json::to_string(&cache)
        && std::fs::write(&tmp, text).is_ok()
    {
        let _ = std::fs::rename(&tmp, file);
    }
}

/// Install rosdep keys via the system package manager.
///
/// Writes a minimal `package.xml` to a temp directory and runs
/// `rosdep install --from-paths <tmpdir> --ignore-src --rosdistro <distro>`.
///
/// - `dry_run`: simulate only (`--simulate`).
/// - `yes`: assume yes to all prompts (`--default-yes`). When false, rosdep
///   prompts interactively for confirmation (may require sudo).
pub fn install(keys: &[&str], distro: &str, dry_run: bool, yes: bool) -> Result<(), RosdepError> {
    // Write a minimal package.xml so rosdep can discover the keys via --from-paths.
    let tmp = tempfile::tempdir().map_err(RosdepError::Io)?;
    let dep_lines: String = keys
        .iter()
        .map(|k| format!("  <exec_depend>{k}</exec_depend>\n"))
        .collect();
    let pkg_xml = format!(
        "<?xml version=\"1.0\"?>\n\
         <package format=\"3\">\n\
           <name>rosup_install_helper</name>\n\
           <version>0.0.0</version>\n\
           <description>Temporary package for rosup dependency installation</description>\n\
           <maintainer email=\"rosup@users.noreply.github.com\">rosup</maintainer>\n\
           <license>Apache-2.0</license>\n\
         {dep_lines}</package>\n"
    );
    std::fs::write(tmp.path().join("package.xml"), pkg_xml).map_err(RosdepError::Io)?;

    let mut cmd = rosdep_cmd();
    cmd.args([
        "install",
        "--from-paths",
        tmp.path().to_str().unwrap_or("."),
        "--ignore-src",
        "--rosdistro",
        distro,
    ])
    .env("ROS_PYTHON_VERSION", "3");

    if dry_run {
        cmd.arg("--simulate");
    } else if yes {
        cmd.arg("--default-yes");
    }

    let status = cmd.status().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            RosdepError::NotFound
        } else {
            RosdepError::Io(e)
        }
    })?;

    if !status.success() {
        return Err(RosdepError::Other("rosdep install failed".to_owned()));
    }
    Ok(())
}

/// Resolve multiple rosdep keys and group the results by installer.
///
/// Calls `rosdep resolve` for each key individually, collects the results,
/// and returns them grouped by installer (e.g. "apt" → [...], "pip" → [...]).
///
/// Keys that fail to resolve are collected in the returned `failures` vec
/// rather than aborting — the caller decides whether failures are fatal.
pub fn resolve_all(keys: &[&str], distro: &str) -> Result<ResolveAllResult, RosdepError> {
    let mut by_installer: HashMap<String, Vec<InstalledPackage>> = HashMap::new();
    let mut failures: Vec<(String, String)> = Vec::new();

    for &key in keys {
        match resolve(key, distro) {
            Ok(r) => {
                let entry = by_installer.entry(r.installer).or_default();
                for pkg in &r.packages {
                    entry.push(InstalledPackage {
                        rosdep_key: key.to_owned(),
                        system_package: pkg.clone(),
                    });
                }
            }
            Err(RosdepError::Other(msg)) => {
                failures.push((key.to_owned(), msg));
            }
            Err(e) => return Err(e),
        }
    }

    Ok(ResolveAllResult {
        by_installer,
        failures,
    })
}

/// Result of batch-resolving rosdep keys.
#[derive(Debug)]
pub struct ResolveAllResult {
    /// System packages grouped by installer (e.g. "apt" → [...]).
    pub by_installer: HashMap<String, Vec<InstalledPackage>>,
    /// Keys that failed to resolve: (rosdep_key, error_message).
    pub failures: Vec<(String, String)>,
}

/// A system package with its originating rosdep key for traceability.
#[derive(Debug, Clone)]
pub struct InstalledPackage {
    /// The rosdep key that resolved to this package (e.g. "rclcpp").
    pub rosdep_key: String,
    /// The system package name (e.g. "ros-humble-rclcpp").
    pub system_package: String,
}

/// Install system packages directly via the platform installer, bypassing
/// `rosdep install`.
///
/// Takes the output of `resolve_all()` and calls the installer directly
/// (e.g. `apt-get install`, `pip install`). This gives rosup full control
/// over the install process — better error messages, batching, and dry-run
/// output that shows exactly what will be installed.
pub fn install_direct(
    resolved: &ResolveAllResult,
    distro: &str,
    dry_run: bool,
    yes: bool,
) -> Result<(), RosdepError> {
    for (installer, packages) in &resolved.by_installer {
        // A rosdep key can map to several system packages, some of them
        // already installed (`curl` in a key's list): install only the
        // rest. A `pkg=version` pin from the lock is always passed on.
        let system_pkgs: Vec<&str> = packages
            .iter()
            .map(|p| p.system_package.as_str())
            .filter(|p| p.contains('=') || is_system_package_installed(installer, p) != Some(true))
            .collect();

        if system_pkgs.is_empty() {
            continue;
        }

        match installer.as_str() {
            "apt" => install_apt(&system_pkgs, dry_run, yes)?,
            "dnf" => install_dnf(&system_pkgs, dry_run, yes)?,
            "pip" => install_pip(&system_pkgs, dry_run, yes)?,
            other => {
                // Fall back to rosdep install for unknown installers.
                tracing::warn!("unknown installer '{other}', falling back to rosdep install");
                let keys: Vec<&str> = packages.iter().map(|p| p.rosdep_key.as_str()).collect();
                install(&keys, distro, dry_run, yes)?;
            }
        }
    }
    Ok(())
}

/// `sudo apt-get install`, to which the caller adds the packages.
///
/// With `yes`, package configuration must not ask either: tzdata and
/// others prompt on a new system even under `-y`. sudo drops
/// `DEBIAN_FRONTEND` from the environment, so it is passed as an argument.
pub(crate) fn apt_get_install(yes: bool) -> Command {
    let mut cmd = Command::new("sudo");
    if yes {
        cmd.arg("DEBIAN_FRONTEND=noninteractive");
    }
    cmd.args(["apt-get", "install"]);
    if yes {
        cmd.arg("-y");
    }
    cmd
}

fn install_apt(packages: &[&str], dry_run: bool, yes: bool) -> Result<(), RosdepError> {
    if dry_run {
        let joined = packages.join(" ");
        tracing::info!("would run: sudo apt-get install {joined}");
        return Ok(());
    }

    let mut cmd = apt_get_install(yes);
    // `pkg=version` from a lock replay may be older than what is installed.
    if yes && packages.iter().any(|p| p.contains('=')) {
        cmd.arg("--allow-downgrades");
    }
    cmd.args(packages);

    tracing::info!("installing {} apt package(s)", packages.len());
    let status = cmd.status().map_err(RosdepError::Io)?;
    if status.success() {
        return Ok(());
    }
    // One package apt cannot find fails the whole call: install the rest,
    // and name only the ones apt has no version of.
    let (missing, available): (Vec<&str>, Vec<&str>) = packages.iter().partition(|p| {
        let name = p.split('=').next().unwrap_or(p);
        crate::distro::apt_candidate(name).is_none()
    });
    if missing.is_empty() || available.is_empty() {
        return Err(RosdepError::Other(format!(
            "apt-get install failed for: {}",
            packages.join(", ")
        )));
    }
    let mut retry = apt_get_install(yes);
    if yes && available.iter().any(|p| p.contains('=')) {
        retry.arg("--allow-downgrades");
    }
    retry.args(&available);
    tracing::info!(
        "installing the {} apt package(s) apt has a version of",
        available.len()
    );
    let status = retry.status().map_err(RosdepError::Io)?;
    if !status.success() {
        return Err(RosdepError::Other(format!(
            "apt-get install failed for: {}",
            available.join(", ")
        )));
    }
    Err(RosdepError::AptUnavailable(
        missing.iter().map(|s| (*s).to_owned()).collect(),
    ))
}

fn install_dnf(packages: &[&str], dry_run: bool, yes: bool) -> Result<(), RosdepError> {
    if dry_run {
        tracing::info!("would run: sudo dnf install {}", packages.join(" "));
        return Ok(());
    }
    let mut cmd = Command::new("sudo");
    cmd.args(["dnf", "install"]);
    if yes {
        cmd.arg("-y");
    }
    cmd.args(packages);
    tracing::info!("installing {} dnf package(s)", packages.len());
    let status = cmd.status().map_err(RosdepError::Io)?;
    if !status.success() {
        return Err(RosdepError::Other(format!(
            "dnf install failed for: {}",
            packages.join(", ")
        )));
    }
    Ok(())
}

fn install_pip(packages: &[&str], dry_run: bool, _yes: bool) -> Result<(), RosdepError> {
    if dry_run {
        let joined = packages.join(" ");
        tracing::info!("would run: python3 -m pip install --user {joined}");
        return Ok(());
    }

    // Install for the interpreter ROS uses (`python3`), into the user site,
    // which colcon builds and `ros2 run` see without extra setup. pip itself
    // honours PIP_BREAK_SYSTEM_PACKAGES, the switch rosdep documents for
    // PEP 668 systems.
    tracing::info!("installing {} pip package(s)", packages.len());
    let output = Command::new("python3")
        .args(["-m", "pip", "install", "--user"])
        .args(packages)
        .output()
        .map_err(RosdepError::Io)?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        return Ok(());
    }
    eprint!("{stderr}");
    if is_externally_managed(&stderr) {
        return Err(RosdepError::Other(format!(
            "pip refused to install {} into the system Python (PEP 668, \
             externally-managed-environment).\n\
             hint: install the distribution package instead (e.g. apt install python3-<name>), or\n\
             hint: allow it explicitly: PIP_BREAK_SYSTEM_PACKAGES=1 rosup ...",
            packages.join(", ")
        )));
    }
    Err(RosdepError::Other(format!(
        "pip install failed for: {}",
        packages.join(", ")
    )))
}

/// pip's error for a PEP 668 "externally managed" interpreter.
fn is_externally_managed(stderr: &str) -> bool {
    stderr.contains("externally-managed-environment")
}

/// Check whether a system package is already installed.
///
/// Supported: apt (`dpkg-query`), pip (`python3 -m pip show`), dnf/yum
/// (`rpm -q`), Homebrew (`brew list`). Returns `None` when the installer is
/// unknown or its query tool is not available; the caller then treats the
/// package as missing and lets the installer decide.
pub fn is_system_package_installed(installer: &str, package: &str) -> Option<bool> {
    let output = match installer {
        "apt" => Command::new("dpkg-query")
            .args(["-W", "-f=${Status}", package])
            .output(),
        "pip" => Command::new("python3")
            .args(["-m", "pip", "show", "-q", package])
            .output(),
        "dnf" | "yum" => Command::new("rpm").args(["-q", package]).output(),
        "homebrew" | "brew" => Command::new("brew")
            .args(["list", "--versions", package])
            .output(),
        _ => return None,
    };
    let output = output.ok()?;
    if installer == "apt" {
        let stdout = String::from_utf8_lossy(&output.stdout);
        Some(output.status.success() && is_dpkg_installed_status(&stdout))
    } else {
        Some(output.status.success())
    }
}

/// The installed version of a system package (`dpkg-query` for apt,
/// `rpm -q` for dnf/yum), or `None` when not installed or unknown.
pub fn installed_version(installer: &str, package: &str) -> Option<String> {
    let out = match installer {
        "apt" => Command::new("dpkg-query")
            .args(["-W", "-f=${Version}", package])
            .output(),
        "dnf" | "yum" => Command::new("rpm")
            .args(["-q", "--qf", "%{VERSION}-%{RELEASE}", package])
            .output(),
        _ => return None,
    }
    .ok()?;
    let version = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !version.is_empty()).then_some(version)
}

/// `dpkg-query -f='${Status}'` prints e.g. `install ok installed`; a removed
/// package with leftover config prints `deinstall ok config-files`.
fn is_dpkg_installed_status(status: &str) -> bool {
    status.trim().ends_with(" installed")
}

/// The command a user would run to install `packages` by hand.
pub fn install_command_hint(installer: &str, packages: &[&str]) -> String {
    let joined = packages.join(" ");
    match installer {
        "apt" => format!("sudo apt-get install {joined}"),
        "pip" => format!("python3 -m pip install --user {joined}"),
        "dnf" | "yum" => format!("sudo {installer} install {joined}"),
        "homebrew" | "brew" => format!("brew install {joined}"),
        other => format!("{other} install {joined}"),
    }
}

/// Extra environment every `rosdep` call runs with (private rosdep
/// sources, see `rosdep_sources.rs`).
static ROSDEP_ENV: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Run every later `rosdep` call with `vars` set.
pub fn set_env(vars: Vec<(String, String)>) {
    if let Ok(mut env) = ROSDEP_ENV.lock() {
        *env = vars;
    }
}

fn rosdep_cmd() -> Command {
    let mut cmd = Command::new("rosdep");
    if let Ok(env) = ROSDEP_ENV.lock() {
        cmd.envs(env.iter().map(|(k, v)| (k, v)));
    }
    cmd
}

/// Parse `rosdep resolve` stdout: `#installer\npkg1\npkg2\n...`
fn parse_resolve_output(stdout: &str) -> Result<RosdepResolution, RosdepError> {
    let mut lines = stdout.lines();
    let installer_line = lines
        .next()
        .ok_or_else(|| RosdepError::Other("empty rosdep output".to_owned()))?;

    if !installer_line.starts_with('#') {
        return Err(RosdepError::Other(format!(
            "unexpected rosdep output: {installer_line}"
        )));
    }

    let installer = installer_line.trim_start_matches('#').trim().to_owned();
    let packages: Vec<String> = lines
        .flat_map(str::split_whitespace)
        .map(str::to_owned)
        .collect();

    Ok(RosdepResolution {
        installer,
        packages,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_apt_output() {
        let out = "#apt\nros-humble-rclcpp\n";
        let r = parse_resolve_output(out).unwrap();
        assert_eq!(r.installer, "apt");
        assert_eq!(r.packages, vec!["ros-humble-rclcpp"]);
    }

    #[test]
    fn parse_splits_a_key_with_several_packages() {
        let out = "#apt\nlibprotobuf-dev protobuf-compiler libprotoc-dev\n";
        let r = parse_resolve_output(out).unwrap();
        assert_eq!(
            r.packages,
            vec!["libprotobuf-dev", "protobuf-compiler", "libprotoc-dev"]
        );
    }

    #[test]
    fn parse_multi_key_output() {
        let out = "#ROSDEP[protobuf-dev]\n#apt\nlibprotobuf-dev protobuf-compiler\n\
                   #ROSDEP[missing_key]\n#ROSDEP[xmlschema]\n#pip\nxmlschema\n";
        let m = parse_multi_resolve_output(out);
        assert_eq!(m.len(), 2);
        assert_eq!(m["protobuf-dev"].installer, "apt");
        assert_eq!(
            m["protobuf-dev"].packages,
            vec!["libprotobuf-dev", "protobuf-compiler"]
        );
        assert_eq!(m["xmlschema"].installer, "pip");
        assert!(!m.contains_key("missing_key"));
    }

    #[test]
    fn dpkg_status_installed() {
        assert!(is_dpkg_installed_status("install ok installed"));
        assert!(is_dpkg_installed_status("hold ok installed\n"));
        assert!(!is_dpkg_installed_status("deinstall ok config-files"));
        assert!(!is_dpkg_installed_status("install ok half-installed"));
        assert!(!is_dpkg_installed_status(""));
    }

    #[test]
    fn detects_pep668_error() {
        let stderr =
            "error: externally-managed-environment\n\n× This environment is externally managed";
        assert!(is_externally_managed(stderr));
        assert!(!is_externally_managed(
            "ERROR: No matching distribution found"
        ));
    }

    #[test]
    fn install_hint_per_installer() {
        assert_eq!(
            install_command_hint("apt", &["libeigen3-dev", "libpcl-dev"]),
            "sudo apt-get install libeigen3-dev libpcl-dev"
        );
        assert_eq!(
            install_command_hint("pip", &["empy"]),
            "python3 -m pip install --user empy"
        );
        assert_eq!(
            install_command_hint("dnf", &["eigen3-devel"]),
            "sudo dnf install eigen3-devel"
        );
    }

    #[test]
    fn parse_multi_package_output() {
        let out = "#apt\nros-humble-rclcpp\nros-humble-rclcpp-action\n";
        let r = parse_resolve_output(out).unwrap();
        assert_eq!(r.packages.len(), 2);
    }

    #[test]
    #[ignore = "requires live rosdep with humble database"]
    fn resolves_rclcpp_live() {
        let r = resolve("rclcpp", "humble").unwrap();
        assert_eq!(r.installer, "apt");
        assert!(r.packages.iter().any(|p| p.contains("rclcpp")));
    }

    #[test]
    fn resolve_all_result_groups_by_installer() {
        let mut by_installer = HashMap::new();
        by_installer.insert(
            "apt".to_owned(),
            vec![
                InstalledPackage {
                    rosdep_key: "rclcpp".to_owned(),
                    system_package: "ros-humble-rclcpp".to_owned(),
                },
                InstalledPackage {
                    rosdep_key: "std_msgs".to_owned(),
                    system_package: "ros-humble-std-msgs".to_owned(),
                },
            ],
        );
        by_installer.insert(
            "pip".to_owned(),
            vec![InstalledPackage {
                rosdep_key: "empy".to_owned(),
                system_package: "empy".to_owned(),
            }],
        );

        let result = ResolveAllResult {
            by_installer,
            failures: vec![("unknown_pkg".to_owned(), "no rule".to_owned())],
        };

        assert_eq!(result.by_installer.len(), 2);
        assert_eq!(result.by_installer["apt"].len(), 2);
        assert_eq!(result.by_installer["pip"].len(), 1);
        assert_eq!(result.failures.len(), 1);
        assert_eq!(result.failures[0].0, "unknown_pkg");
    }

    #[test]
    fn installed_package_tracks_rosdep_key() {
        let pkg = InstalledPackage {
            rosdep_key: "rclcpp".to_owned(),
            system_package: "ros-humble-rclcpp".to_owned(),
        };
        assert_eq!(pkg.rosdep_key, "rclcpp");
        assert_eq!(pkg.system_package, "ros-humble-rclcpp");
    }
}
