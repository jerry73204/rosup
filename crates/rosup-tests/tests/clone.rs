use rosup_tests::TestEnv;
use std::fs;
use tempfile::TempDir;

fn env_with_cache() -> (TestEnv, TempDir) {
    let dir = TempDir::new().unwrap();
    let te = TestEnv::new().with_cache();
    (te, dir)
}

#[test]
fn clone_invokes_git_clone() {
    let (te, dir) = env_with_cache();
    te.cmd(dir.path())
        .args(["clone", "solo_pkg", "--distro", "humble"])
        .assert()
        .success();

    let git_calls = te.git_calls();
    let clone_call = git_calls
        .iter()
        .find(|c| c.args.contains(&"clone".to_string()))
        .expect("git clone call");
    // Should include the repo URL and clone into solo_pkg dir.
    assert!(
        clone_call.args.iter().any(|a| a.contains("solo_pkg")),
        "git clone args should mention solo_pkg: {:?}",
        clone_call.args
    );
}

#[test]
fn clone_creates_rosup_toml() {
    let (te, dir) = env_with_cache();
    // fake-git creates package.xml at dest root by default.
    te.cmd(dir.path())
        .args(["clone", "solo_pkg", "--distro", "humble"])
        .assert()
        .success();

    // solo_pkg repo is named "solo_pkg" in the fixture.
    let dest = dir.path().join("solo_pkg");
    assert!(
        dest.join("rosup.toml").exists(),
        "rosup.toml should be created in cloned dir"
    );
}

#[test]
fn clone_unknown_package_exits_nonzero() {
    let (te, dir) = env_with_cache();
    te.cmd(dir.path())
        .args(["clone", "totally_unknown_pkg_xyz", "--distro", "humble"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("not found"));
}

#[test]
fn clone_workspace_mode_for_multi_package_repo() {
    let (te, dir) = env_with_cache();
    // sensor_msgs is in common_interfaces repo (multi-package).
    // FAKE_GIT_PKG_XMLS will create pkg_a/ and pkg_b/ subdirs with package.xml.
    te.cmd(dir.path())
        .env("FAKE_GIT_PKG_XMLS", "sensor_msgs,std_msgs")
        .args(["clone", "sensor_msgs", "--distro", "humble"])
        .assert()
        .success();

    let dest = dir.path().join("common_interfaces");
    let toml = fs::read_to_string(dest.join("rosup.toml")).unwrap();
    assert!(
        toml.contains("[workspace]"),
        "multi-package clone should produce workspace rosup.toml"
    );
}

/// The clone resolves against the distro it was looked up in, and inside a
/// workspace it joins that workspace instead of getting its own manifest.
#[test]
fn clone_keeps_the_distro_and_joins_an_enclosing_workspace() {
    let (te, dir) = env_with_cache();
    te.cmd(dir.path())
        .args(["clone", "solo_pkg", "--distro", "humble"])
        .assert()
        .success();
    let toml = fs::read_to_string(dir.path().join("solo_pkg/rosup.toml")).unwrap();
    assert!(toml.contains("ros-distro = \"humble\""), "{toml}");

    let ws = TempDir::new().unwrap();
    fs::create_dir(ws.path().join("src")).unwrap();
    fs::write(ws.path().join("rosup.toml"), "[workspace]\n").unwrap();
    te.cmd(ws.path())
        .args(["clone", "solo_pkg", "--distro", "humble"])
        .args(["--destination", "src"])
        .assert()
        .success()
        .stdout(predicates::str::contains("now part of the workspace"));
    assert!(ws.path().join("src/solo_pkg/package.xml").exists());
    assert!(!ws.path().join("src/solo_pkg/rosup.toml").exists());
}
