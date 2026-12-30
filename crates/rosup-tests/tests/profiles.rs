//! Build profiles (Phase 3.6): `[profile.*]`, `--profile`, `--release`,
//! `-j`, profile output directories, per-package settings.

use predicates::prelude::*;
use rosup_tests::{PackageProject, ShimInvocation, TestEnv};

fn args_after<'a>(inv: &'a ShimInvocation, flag: &str) -> Vec<&'a str> {
    let args: Vec<&str> = inv.args.iter().map(String::as_str).collect();
    let Some(i) = args.iter().position(|a| *a == flag) else {
        return Vec::new();
    };
    args[i + 1..]
        .iter()
        .take_while(|a| !a.starts_with("--"))
        .copied()
        .collect()
}

fn value_of<'a>(inv: &'a ShimInvocation, flag: &str) -> Option<&'a str> {
    let i = inv.args.iter().position(|a| a == flag)?;
    inv.args.get(i + 1).map(String::as_str)
}

fn workspace_build(te: &TestEnv) -> ShimInvocation {
    te.colcon_calls()
        .into_iter()
        .find(|c| c.args.first().map(String::as_str) == Some("build"))
        .expect("colcon build call")
}

#[test]
fn legacy_project_injects_no_build_type() {
    let proj = PackageProject::with_toml("my_pkg", "[package]\nname = \"my_pkg\"\n");
    let te = TestEnv::new();
    te.cmd(proj.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();
    let call = workspace_build(&te);
    assert!(!call.args.iter().any(|a| a.contains("CMAKE_BUILD_TYPE")));
    assert!(value_of(&call, "--build-base").is_none(), "flat layout");
}

#[test]
fn profile_dirs_default_to_dev_and_write_forwarders() {
    let proj = PackageProject::with_toml(
        "my_pkg",
        "[package]\nname = \"my_pkg\"\n\n[build]\nprofile-dirs = true\n",
    );
    let te = TestEnv::new();
    te.cmd(proj.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();

    let call = workspace_build(&te);
    let root = proj.root().display().to_string();
    assert_eq!(
        value_of(&call, "--build-base"),
        Some(&*format!("{root}/build/dev"))
    );
    assert_eq!(
        value_of(&call, "--install-base"),
        Some(&*format!("{root}/install/dev"))
    );
    assert_eq!(
        args_after(&call, "--cmake-args"),
        ["-DCMAKE_BUILD_TYPE=Debug"]
    );

    let fwd = std::fs::read_to_string(proj.root().join("install/setup.bash")).unwrap();
    assert!(
        fwd.contains("/dev/setup.bash") && fwd.contains("BASH_SOURCE"),
        "{fwd}"
    );
    let current = std::fs::read_to_string(proj.root().join("install/.rosup_profile")).unwrap();
    assert_eq!(current.trim(), "dev");
}

#[test]
fn release_flag_selects_release_tree() {
    let proj = PackageProject::with_toml(
        "my_pkg",
        "[package]\nname = \"my_pkg\"\n\n[build]\nprofile-dirs = true\n",
    );
    let te = TestEnv::new();
    te.cmd(proj.root())
        .args(["build", "--no-resolve", "--release"])
        .assert()
        .success();
    let call = workspace_build(&te);
    assert!(
        value_of(&call, "--install-base")
            .unwrap()
            .ends_with("install/release")
    );
    assert_eq!(
        args_after(&call, "--cmake-args"),
        ["-DCMAKE_BUILD_TYPE=Release"]
    );

    // `run` follows the last built profile; the tree must exist.
    te.cmd(proj.root())
        .args(["run", "my_pkg", "node"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("rosup build"));
    std::fs::create_dir_all(proj.root().join("install/release")).unwrap();
    te.cmd(proj.root())
        .args(["run", "my_pkg", "node"])
        .assert()
        .success();
    // An explicit profile that was never built is "not built".
    te.cmd(proj.root())
        .args(["run", "--profile", "dev", "my_pkg", "node"])
        .assert()
        .failure();
}

#[test]
fn custom_profile_inherits_and_cli_overrides() {
    let proj = PackageProject::with_toml(
        "my_pkg",
        r#"[package]
name = "my_pkg"

[build]
cmake-args = ["-DBASE=1"]
parallel-jobs = 8

[profile.asan]
inherits = "dev"
cmake-args = ["-DASAN=1"]
"#,
    );
    let te = TestEnv::new();
    te.cmd(proj.root())
        .args([
            "build",
            "--no-resolve",
            "--profile",
            "asan",
            "-j",
            "3",
            "--cmake-args",
            "-DCLI=1",
        ])
        .assert()
        .success();
    let call = workspace_build(&te);
    assert_eq!(
        args_after(&call, "--cmake-args"),
        [
            "-DCMAKE_BUILD_TYPE=Debug",
            "-DBASE=1",
            "-DASAN=1",
            "-DCLI=1"
        ]
    );
    assert_eq!(value_of(&call, "--parallel-workers"), Some("3"));
}

#[test]
fn per_package_settings_get_their_own_colcon_call() {
    let proj = PackageProject::with_toml(
        "my_pkg",
        r#"[package]
name = "my_pkg"

[profile.release.package.my_pkg]
build-type = "RelWithDebInfo"
"#,
    );
    let te = TestEnv::new();
    te.cmd(proj.root())
        .args(["build", "--no-resolve", "--release"])
        .assert()
        .success();
    let builds: Vec<_> = te
        .colcon_calls()
        .into_iter()
        .filter(|c| c.args[0] == "build")
        .collect();
    assert_eq!(builds.len(), 2);
    assert_eq!(value_of(&builds[1], "--packages-select"), Some("my_pkg"));
    assert_eq!(
        args_after(&builds[1], "--cmake-args"),
        ["-DCMAKE_BUILD_TYPE=RelWithDebInfo"]
    );
}

#[test]
fn unknown_profile_is_an_error() {
    let proj = PackageProject::new("my_pkg");
    let te = TestEnv::new();
    te.cmd(proj.root())
        .args(["build", "--no-resolve", "--profile", "nope"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown profile `nope`"));
    assert!(te.colcon_calls().is_empty());
}

#[test]
fn release_and_profile_conflict() {
    let proj = PackageProject::new("my_pkg");
    let te = TestEnv::new();
    te.cmd(proj.root())
        .args(["build", "--release", "--profile", "dev"])
        .assert()
        .failure();
}

#[test]
fn test_uses_profile_build_and_install_base() {
    let proj = PackageProject::with_toml(
        "my_pkg",
        "[package]\nname = \"my_pkg\"\n\n[build]\nprofile-dirs = true\n",
    );
    let te = TestEnv::new();
    te.cmd(proj.root())
        .args(["test", "--no-resolve", "--release"])
        .assert()
        .success();
    let call = te
        .colcon_calls()
        .into_iter()
        .find(|c| c.args[0] == "test")
        .unwrap();
    assert!(
        value_of(&call, "--build-base")
            .unwrap()
            .ends_with("build/release")
    );
    let result = te
        .colcon_calls()
        .into_iter()
        .find(|c| c.args[0] == "test-result")
        .unwrap();
    assert!(
        value_of(&result, "--test-result-base")
            .unwrap()
            .ends_with("build/release")
    );
}
