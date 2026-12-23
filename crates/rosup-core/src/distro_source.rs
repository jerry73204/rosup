//! `rosup distro install <distro> --source`: build a ROS distro from source
//! on a host without ROS binaries, the way the ROS "build from source"
//! guide does, into the managed prefix `<data>/distros/<distro>`.
//!
//! 1. The ref: the newest final `ros2/ros2` release tag
//!    (`release-<d>-<YYYYMMDD>`), else the `<d>` branch (Rolling).
//! 2. Its `ros2.repos`, shallow-cloned in parallel into
//!    `<data>/distros/.src/<d>/src`.
//! 3. The packages up to the variant (`ros_core`, `ros_base`, `desktop`),
//!    and the system dependencies they declare, installed through rosdep.
//! 4. `colcon build --merge-install --packages-up-to <variant>` into the
//!    managed prefix, so the result has a `setup.bash` like `/opt/ros/<d>`.
//!
//! The prefix carries [`crate::distro::BUILDING_MARKER`] while it builds
//! and `.rosup-source.toml` (ref and variant) once done; a second run with
//! the same ref and variant does nothing. See
//! `docs/dev/design/platforms.md`.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};

use crate::distro::{BUILDING_MARKER, DistroError, managed_prefix};
use crate::package_xml::{self, PackageManifest};
use crate::resolver::repos_file::{RepoEntry, ReposFile};
use crate::resolver::rosdep;

/// Overrides where `ros2.repos` is read from: a URL or path, in which
/// `{ref}` is replaced by the ref. Used by tests.
pub const REPOS_URL_ENV: &str = "ROSUP_ROS2_REPOS_URL";
const REPOS_URL: &str = "https://raw.githubusercontent.com/ros2/ros2/{ref}/ros2.repos";

/// The variants a source build can stop at, smallest first.
pub const VARIANTS: &[&str] = &["ros_core", "ros_base", "desktop"];
pub const DEFAULT_VARIANT: &str = "ros_base";

const MARKER: &str = ".rosup-source.toml";
const CHECKOUT_LOCK: &str = ".rosup-checkout.toml";

/// Recorded in the prefix once a source build finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Built {
    /// The `ros2/ros2` tag or branch the sources came from.
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub variant: String,
    pub packages: usize,
}

/// Where the sources, build tree and logs of `distro` live.
pub fn work_dir(distro: &str) -> Result<PathBuf, DistroError> {
    Ok(crate::distro::data_dir()?
        .join("distros")
        .join(".src")
        .join(distro))
}

/// What a finished source build of `distro` recorded, if any.
pub fn built(distro: &str) -> Option<Built> {
    let prefix = managed_prefix(distro).ok()?;
    if prefix.join(BUILDING_MARKER).exists() {
        return None;
    }
    let text = std::fs::read_to_string(prefix.join(MARKER)).ok()?;
    toml::from_str(&text).ok()
}

/// The ref to build: the newest final release tag, else the distro branch.
/// `Err` carries the reason the release list could not be read.
pub fn source_ref(distro: &str) -> (String, Option<DistroError>) {
    match crate::distro::latest_release_tag(distro) {
        Ok(Some(tag)) => (tag, None),
        Ok(None) => (distro.to_owned(), None),
        Err(e) => (distro.to_owned(), Some(e)),
    }
}

/// The `ros2.repos` of `git_ref`.
pub fn repos_file(git_ref: &str) -> Result<ReposFile, DistroError> {
    let template = std::env::var(REPOS_URL_ENV).unwrap_or_else(|_| REPOS_URL.to_owned());
    let location = template.replace("{ref}", git_ref);
    let bytes = crate::resolver::rosdistro::read_location(&location).map_err(|e| {
        DistroError::NotAvailable(format!("cannot read ros2.repos from {location}: {e}"))
    })?;
    let text = String::from_utf8_lossy(&bytes);
    ReposFile::parse_str(&text, "ros2", Path::new(&location)).map_err(|e| DistroError::Parse {
        what: "ros2.repos".into(),
        message: e.to_string(),
    })
}

/// Add `ros2/variants` (the `ros_core`, `ros_base` and `desktop`
/// metapackages) at the distro's branch when `ros2.repos` lacks it, as it
/// does for every distro: the ROS guide builds everything instead of a
/// variant.
pub fn with_variants(mut repos: ReposFile, distro: &str) -> ReposFile {
    if !repos.repos.iter().any(|r| r.url.contains("ros2/variants")) {
        repos.repos.push(RepoEntry {
            path: "ros2/variants".into(),
            url: "https://github.com/ros2/variants.git".into(),
            version: distro.to_owned(),
        });
    }
    repos
}

fn is_commit(version: &str) -> bool {
    version.len() == 40 && version.chars().all(|c| c.is_ascii_hexdigit())
}

fn git(args: &[&str], cwd: Option<&Path>) -> Result<(), String> {
    let mut cmd = Command::new("git");
    cmd.args(args);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("failed to run git: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Shallow-clone `repo` at its version into `dest`.
fn clone(repo: &RepoEntry, dest: &Path) -> Result<(), String> {
    let dest_str = dest.to_string_lossy();
    if is_commit(&repo.version) {
        std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
        git(&["init", "-q"], Some(dest))?;
        git(
            &["fetch", "-q", "--depth", "1", &repo.url, &repo.version],
            Some(dest),
        )?;
        git(&["checkout", "-q", "--detach", "FETCH_HEAD"], Some(dest))
    } else {
        git(
            &[
                "clone",
                "-q",
                "--depth",
                "1",
                "--branch",
                &repo.version,
                &repo.url,
                &dest_str,
            ],
            None,
        )
    }
}

/// Clone every repository of `repos` into `src`, in parallel. A repository
/// already checked out at the same version (recorded in `src`) is kept;
/// one at another version is cloned again. Returns how many were cloned.
pub fn checkout(repos: &ReposFile, src: &Path) -> Result<usize, DistroError> {
    std::fs::create_dir_all(src)?;
    let lock_path = src.join(CHECKOUT_LOCK);
    let recorded: BTreeMap<String, String> = std::fs::read_to_string(&lock_path)
        .ok()
        .and_then(|t| toml::from_str(&t).ok())
        .unwrap_or_default();
    let todo: Vec<&RepoEntry> = repos
        .repos
        .iter()
        .filter(|r| recorded.get(&r.path) != Some(&r.version) || !src.join(&r.path).is_dir())
        .collect();

    let next = AtomicUsize::new(0);
    let failures = Mutex::new(Vec::new());
    let done = Mutex::new(recorded.clone());
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .min(16);
    std::thread::scope(|scope| {
        for _ in 0..workers.min(todo.len().max(1)) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(repo) = todo.get(i) else { break };
                    let dest = src.join(&repo.path);
                    if dest.exists() {
                        let _ = std::fs::remove_dir_all(&dest);
                    }
                    if let Some(parent) = dest.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    match clone(repo, &dest) {
                        Ok(()) => {
                            if let Ok(mut d) = done.lock() {
                                d.insert(repo.path.clone(), repo.version.clone());
                            }
                        }
                        Err(e) => {
                            if let Ok(mut f) = failures.lock() {
                                f.push(format!(
                                    "{} ({} @ {}): {e}",
                                    repo.path, repo.url, repo.version
                                ));
                            }
                        }
                    }
                }
            });
        }
    });
    // Record what is checked out even when some clones failed, so a rerun
    // only retries those.
    let done = done.into_inner().unwrap_or_default();
    let current: BTreeMap<&String, &String> = done
        .iter()
        .filter(|(path, _)| repos.repos.iter().any(|r| &r.path == *path))
        .collect();
    std::fs::write(&lock_path, toml::to_string(&current).unwrap_or_default())?;
    let failures = failures.into_inner().unwrap_or_default();
    if !failures.is_empty() {
        return Err(DistroError::NotAvailable(format!(
            "failed to clone {} of {} repositories:\n  {}",
            failures.len(),
            repos.repos.len(),
            failures.join("\n  ")
        )));
    }
    Ok(todo.len())
}

/// Every package under `src` (a directory with `package.xml`; directories
/// with `COLCON_IGNORE`, `AMENT_IGNORE` or `CATKIN_IGNORE` and hidden ones
/// are skipped), by name. Conditions are evaluated for `distro`.
pub fn discover(
    src: &Path,
    distro: &str,
) -> Result<BTreeMap<String, PackageManifest>, DistroError> {
    crate::condition::set_ros_distro(distro);
    let mut out = BTreeMap::new();
    let mut stack = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if ["COLCON_IGNORE", "AMENT_IGNORE", "CATKIN_IGNORE"]
            .iter()
            .any(|m| dir.join(m).exists())
        {
            continue;
        }
        let manifest = dir.join("package.xml");
        if manifest.is_file() {
            let pkg = package_xml::parse_file(&manifest).map_err(|e| DistroError::Parse {
                what: manifest.display().to_string(),
                message: e.to_string(),
            })?;
            out.entry(pkg.name.clone()).or_insert(pkg);
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let hidden = entry.file_name().to_string_lossy().starts_with('.');
            if path.is_dir() && !hidden {
                stack.push(path);
            }
        }
    }
    Ok(out)
}

/// The dependencies a source build needs: everything but test and doc.
fn build_deps(pkg: &PackageManifest) -> impl Iterator<Item = &str> {
    let d = &pkg.deps;
    d.depend
        .iter()
        .chain(&d.build_depend)
        .chain(&d.build_export_depend)
        .chain(&d.buildtool_depend)
        .chain(&d.buildtool_export_depend)
        .chain(&d.exec_depend)
        .map(|dep| dep.name.as_str())
}

/// `root` and every package of `packages` it depends on, transitively.
pub fn closure(packages: &BTreeMap<String, PackageManifest>, root: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut queue = VecDeque::from([root.to_owned()]);
    while let Some(name) = queue.pop_front() {
        let Some(pkg) = packages.get(&name) else {
            continue;
        };
        if !seen.insert(name) {
            continue;
        }
        for dep in build_deps(pkg) {
            if packages.contains_key(dep) && !seen.contains(dep) {
                queue.push_back(dep.to_owned());
            }
        }
    }
    seen
}

/// Keys the ROS build-from-source guide skips: in the sources as plain CMake
/// projects without `package.xml` (so not found by [`discover`], but built
/// by colcon), or proprietary and optional (RTI Connext).
fn skipped_key(key: &str) -> bool {
    matches!(key, "fastcdr" | "urdfdom_headers") || key.starts_with("rti-connext-dds")
}

/// The rosdep keys the `selected` packages need from the system: their
/// dependencies that are not packages in the source tree, minus the keys
/// the ROS guide skips.
pub fn system_keys(
    packages: &BTreeMap<String, PackageManifest>,
    selected: &BTreeSet<String>,
) -> Vec<String> {
    let keys: BTreeSet<String> = selected
        .iter()
        .filter_map(|name| packages.get(name))
        .flat_map(build_deps)
        .filter(|dep| !packages.contains_key(*dep) && !skipped_key(dep))
        .map(str::to_owned)
        .collect();
    keys.into_iter().collect()
}

/// Keys [`install_system_deps`] could not install.
#[derive(Debug, Default)]
pub struct Leftover {
    /// rosdep has no rule for them on this host.
    pub unresolved: Vec<String>,
    /// rosdep names a ROS binary package (`ros-<distro>-…`) for them: a ROS
    /// package the sources do not have. Never installed: a source build
    /// does not mix in ROS binaries (which do not exist off Ubuntu anyway).
    pub ros_packages: Vec<String>,
}

/// Resolve `keys` with rosdep and install the system packages that are
/// missing.
pub fn install_system_deps(
    keys: &[String],
    distro: &str,
    yes: bool,
) -> Result<Leftover, rosdep::RosdepError> {
    let refs: Vec<&str> = keys.iter().map(String::as_str).collect();
    let resolved = rosdep::resolve_many(&refs, distro, None)?;
    let ros_prefix = format!("ros-{distro}-");
    let mut left = Leftover::default();
    let mut by_installer: HashMap<String, Vec<rosdep::InstalledPackage>> = HashMap::new();
    for key in keys {
        match resolved.get(key) {
            Some(Some(r)) if r.packages.iter().any(|p| p.starts_with(&ros_prefix)) => {
                left.ros_packages.push(key.clone());
            }
            Some(Some(r)) => {
                for pkg in &r.packages {
                    if rosdep::is_system_package_installed(&r.installer, pkg) == Some(true) {
                        continue;
                    }
                    by_installer.entry(r.installer.clone()).or_default().push(
                        rosdep::InstalledPackage {
                            rosdep_key: key.clone(),
                            system_package: pkg.clone(),
                        },
                    );
                }
            }
            _ => left.unresolved.push(key.clone()),
        }
    }
    if by_installer.values().any(|v| !v.is_empty()) {
        let plan = rosdep::ResolveAllResult {
            by_installer,
            failures: Vec::new(),
        };
        rosdep::install_direct(&plan, distro, false, yes)?;
    }
    Ok(left)
}

/// `colcon build` up to `variant` into the managed prefix of `distro`.
/// The prefix carries the building marker until the build succeeds, then
/// the record of what was built.
pub fn build(
    distro: &str,
    git_ref: &str,
    variant: &str,
    packages: usize,
) -> Result<PathBuf, DistroError> {
    let work = work_dir(distro)?;
    let prefix = managed_prefix(distro)?;
    std::fs::create_dir_all(&prefix)?;
    std::fs::write(prefix.join(BUILDING_MARKER), "")?;
    let _ = std::fs::remove_file(prefix.join(MARKER));
    let mut cmd = Command::new("colcon");
    cmd.current_dir(&work)
        .arg("--log-base")
        .arg(work.join("log"))
        .args(["build", "--merge-install", "--base-paths"])
        .arg(work.join("src"))
        .arg("--build-base")
        .arg(work.join("build"))
        .arg("--install-base")
        .arg(&prefix)
        .args(["--packages-up-to", variant])
        .args([
            "--cmake-args",
            "-DBUILD_TESTING=OFF",
            "-DCMAKE_BUILD_TYPE=Release",
            "--no-warn-unused-cli",
        ]);
    // Build against nothing but the sources: no other ROS in the way.
    for var in [
        "AMENT_PREFIX_PATH",
        "CMAKE_PREFIX_PATH",
        "COLCON_PREFIX_PATH",
        "ROS_DISTRO",
        "ROS_VERSION",
        "ROS_PYTHON_VERSION",
        "PYTHONPATH",
    ] {
        cmd.env_remove(var);
    }
    let status = cmd
        .status()
        .map_err(|e| DistroError::Spawn("colcon".into(), e))?;
    if !status.success() {
        return Err(DistroError::Command(
            format!(
                "colcon build (logs in {}; rerun `rosup distro install {distro} --source` \
                 to continue)",
                work.join("log").display()
            ),
            status,
        ));
    }
    let record = Built {
        git_ref: git_ref.to_owned(),
        variant: variant.to_owned(),
        packages,
    };
    std::fs::write(
        prefix.join(MARKER),
        toml::to_string(&record).unwrap_or_default(),
    )?;
    std::fs::remove_file(prefix.join(BUILDING_MARKER))?;
    Ok(prefix)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::copy_fixture_dir;

    #[test]
    fn closure_follows_build_and_exec_deps_but_not_tests() {
        let tmp = tempfile::TempDir::new().unwrap();
        copy_fixture_dir("workspaces/source_distro", tmp.path());
        let pkgs = discover(tmp.path(), "jazzy").unwrap();
        // `ignored` sits under COLCON_IGNORE.
        assert!(!pkgs.contains_key("ignored"), "{:?}", pkgs.keys());
        let up_to_core: Vec<_> = closure(&pkgs, "ros_core").into_iter().collect();
        assert_eq!(
            up_to_core,
            ["ament_cmake_core", "rcl", "rclcpp", "ros_core"]
        );
        let up_to_base = closure(&pkgs, "ros_base");
        assert!(up_to_base.contains("ros_core") && up_to_base.contains("tf2"));
        // `rviz` is only a test dependency of `tf2`.
        assert!(!up_to_base.contains("rviz"));
    }

    #[test]
    fn system_keys_are_external_deps_without_connext() {
        let tmp = tempfile::TempDir::new().unwrap();
        copy_fixture_dir("workspaces/source_distro", tmp.path());
        let pkgs = discover(tmp.path(), "jazzy").unwrap();
        let keys = system_keys(&pkgs, &closure(&pkgs, "ros_base"));
        assert_eq!(keys, ["cmake", "eigen", "python3-empy"]);
    }

    #[test]
    fn variants_are_added_once() {
        let repos = ReposFile::parse_str(
            "repositories:\n  ros2/rclcpp:\n    type: git\n    url: https://github.com/ros2/rclcpp.git\n    version: 28.1.0\n",
            "ros2",
            Path::new("ros2.repos"),
        )
        .unwrap();
        let repos = with_variants(repos, "jazzy");
        let variants: Vec<_> = repos
            .repos
            .iter()
            .filter(|r| r.path == "ros2/variants")
            .collect();
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].version, "jazzy");
        assert_eq!(with_variants(repos, "jazzy").repos.len(), 2);
    }

    #[test]
    fn commits_are_told_from_tags() {
        assert!(is_commit("0123456789abcdef0123456789abcdef01234567"));
        assert!(!is_commit("28.1.24"));
        assert!(!is_commit("jazzy"));
    }
}
