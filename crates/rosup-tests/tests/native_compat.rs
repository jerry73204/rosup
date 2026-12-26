//! Native engine compatibility suite (Phase 7.3): the `native_ros_ws`
//! fixture (C++ library, C++ executable using it, Python package) built with
//! `rosup build --native` and with colcon must give the same install tree,
//! the same environment, and working executables.
//!
//! ROS tier: needs `/opt/ros/humble` and colcon. Run with `just test-ros`.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use rosup_tests::copy_dir;
use rosup_tests::project::core_fixture;
use tempfile::TempDir;

const DISTRO_SETUP: &str = "/opt/ros/humble/setup.bash";
const ENV_VARS: &[&str] = &[
    "AMENT_PREFIX_PATH",
    "CMAKE_PREFIX_PATH",
    "PATH",
    "LD_LIBRARY_PATH",
    "PKG_CONFIG_PATH",
    "PYTHONPATH",
];

fn workspace(symlink_install: bool) -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(&core_fixture("workspaces/native_ros_ws"), dir.path());
    let toml = dir.path().join("rosup.toml");
    let text = std::fs::read_to_string(&toml).unwrap()
        + &format!("\n[build]\nsymlink-install = {symlink_install}\nprofile-dirs = false\n");
    std::fs::write(toml, text).unwrap();
    dir
}

/// `rosup` with a clean environment: no shims, no sourced ROS.
fn rosup(dir: &Path, cache: &Path, args: &[&str]) -> std::process::Output {
    let bin = rosup_tests::shims::rosup_bin();
    let out = Command::new(bin)
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("HOME", std::env::var("HOME").unwrap())
        .env("PATH", "/usr/bin:/bin")
        .env("ROSUP_CACHE_DIR", cache)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "rosup {args:?} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

/// Run `script` in bash with a clean environment.
fn bash(dir: &Path, script: &str) -> String {
    let out = Command::new("bash")
        .args(["-c", script])
        .current_dir(dir)
        .env_clear()
        .env("HOME", std::env::var("HOME").unwrap())
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "bash -c {script:?} failed:\n{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn colcon_build(dir: &Path, symlink_install: bool) {
    let flag = if symlink_install {
        " --symlink-install"
    } else {
        ""
    };
    bash(
        dir,
        &format!(
            "source {DISTRO_SETUP} && colcon build{flag} --event-handlers console_cohesion- >/dev/null"
        ),
    );
}

fn native_build(dir: &Path, cache: &Path, extra: &[&str]) -> String {
    let mut args = vec!["build", "--native", "--no-resolve"];
    args.extend_from_slice(extra);
    String::from_utf8(rosup(dir, cache, &args).stderr).unwrap()
}

/// Files and links under `install/`, relative, without files colcon writes
/// and the native engine does not (PowerShell scripts, bytecode caches).
fn install_tree(root: &Path) -> BTreeSet<String> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(base).unwrap().display().to_string();
            let ty = entry.file_type().unwrap();
            if ty.is_dir() {
                if entry.file_name() != "__pycache__" {
                    walk(base, &path, out);
                }
            } else if !rel.ends_with(".ps1") && !rel.ends_with("_ps1.py") {
                let kind = if ty.is_symlink() { "L" } else { "F" };
                out.insert(format!("{kind} {rel}"));
            }
        }
    }
    let mut out = BTreeSet::new();
    walk(&root.join("install"), &root.join("install"), &mut out);
    out
}

/// The environment `source install/setup.bash` gives, with the workspace
/// root replaced by `WS` and path lists sorted.
fn sourced_env(root: &Path) -> Vec<String> {
    let script = format!(
        "source {}/install/setup.bash && for v in {}; do echo \"$v=${{!v}}\"; done",
        root.display(),
        ENV_VARS.join(" ")
    );
    bash(root, &script)
        .lines()
        .map(|line| {
            let (k, v) = line.split_once('=').unwrap();
            let mut items: Vec<String> = v
                .split(':')
                .filter(|s| !s.is_empty())
                .map(|s| s.replace(&root.display().to_string(), "WS"))
                .collect();
            items.sort();
            format!("{k}={}", items.join(":"))
        })
        .collect()
}

#[test]
#[ignore = "requires /opt/ros/humble and colcon; run with `just test-ros`"]
fn native_install_matches_colcon() {
    let cache = TempDir::new().unwrap();
    let native = workspace(false);
    let colcon = workspace(false);
    native_build(native.path(), cache.path(), &[]);
    colcon_build(colcon.path(), false);

    let (n, c) = (install_tree(native.path()), install_tree(colcon.path()));
    let only_colcon: Vec<_> = c.difference(&n).collect();
    let only_native: Vec<_> = n.difference(&c).collect();
    assert!(
        only_colcon.is_empty() && only_native.is_empty(),
        "install trees differ\nonly colcon: {only_colcon:#?}\nonly native: {only_native:#?}"
    );

    // ament_python: hooks under share/<pkg>/hook/ like colcon-ros writes them.
    let py = native.path().join("install/demo_py/share/demo_py");
    assert!(py.join("hook/pythonpath.dsv").is_file());
    assert!(py.join("hook/ament_prefix_path.dsv").is_file());
    assert!(!py.join("environment").exists());

    assert_eq!(sourced_env(native.path()), sourced_env(colcon.path()));

    // The executables run from a natively built install.
    let out = bash(
        native.path(),
        &format!(
            "source {}/install/setup.bash && ros2 run demo_app demo_app && ros2 run demo_py hello",
            native.path().display()
        ),
    );
    assert!(out.contains("answer=42"), "{out}");
}

#[test]
#[ignore = "requires /opt/ros/humble and colcon; run with `just test-ros`"]
fn build_order_matches_colcon_topological_order() {
    let cache = TempDir::new().unwrap();
    let ws = workspace(false);
    let log = native_build(ws.path(), cache.path(), &["-j", "1"]);
    let native: Vec<&str> = log
        .lines()
        .filter_map(|l| l.strip_prefix("Starting >>> "))
        .map(|l| l.split_whitespace().next().unwrap_or_default())
        .collect();
    let colcon = bash(
        ws.path(),
        &format!("source {DISTRO_SETUP} && colcon list --topological-order --names-only"),
    );
    let colcon: Vec<&str> = colcon.lines().map(str::trim).collect();
    assert_eq!(native, colcon);
}

#[test]
#[ignore = "requires /opt/ros/humble and colcon; run with `just test-ros`"]
fn symlink_install_links_like_colcon() {
    let cache = TempDir::new().unwrap();
    let native = workspace(true);
    let colcon = workspace(true);
    native_build(native.path(), cache.path(), &[]);
    colcon_build(colcon.path(), true);
    let header = "install/demo_lib/include/demo_lib/demo_lib.hpp";
    for root in [native.path(), colcon.path()] {
        let meta = std::fs::symlink_metadata(root.join(header)).unwrap();
        assert!(
            meta.file_type().is_symlink(),
            "{} not a symlink",
            root.display()
        );
    }
    // ament's symlink install writes its manifest to cmake's working
    // directory; the source tree must stay clean (issue #1).
    for pkg in ["demo_lib", "demo_app"] {
        let stray = native
            .path()
            .join("src")
            .join(pkg)
            .join("symlink_install_manifest.txt");
        assert!(!stray.exists(), "{} written", stray.display());
    }
    // C++ trees agree exactly; Python packages are always installed in full
    // by the native engine (colcon symlinks into build/ instead).
    let cpp = |t: BTreeSet<String>| -> BTreeSet<String> {
        t.into_iter().filter(|e| !e.contains("demo_py")).collect()
    };
    assert_eq!(
        cpp(install_tree(native.path())),
        cpp(install_tree(colcon.path()))
    );
}

#[test]
#[ignore = "requires /opt/ros/humble; run with `just test-ros`"]
fn package_built_later_is_picked_up_on_resource() {
    let cache = TempDir::new().unwrap();
    let ws = workspace(false);
    native_build(ws.path(), cache.path(), &["-p", "demo_lib"]);
    let before = sourced_env(ws.path());
    assert!(!before[0].contains("WS/install/demo_app"), "{before:?}");
    native_build(ws.path(), cache.path(), &["-p", "demo_app"]);
    let after = sourced_env(ws.path());
    assert!(after[0].contains("WS/install/demo_app"), "{after:?}");
    assert!(after[0].contains("WS/install/demo_lib"), "{after:?}");
}
