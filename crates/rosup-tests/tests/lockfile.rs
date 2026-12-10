//! `rosup.lock` creation, pinning, `--update`, `--check`, `--locked`,
//! `--frozen` (Phase 2.9).

use predicates::prelude::*;
use rosup_tests::TestEnv;
use rosup_tests::project::{write_package_xml, write_rosup_toml};
use tempfile::TempDir;

/// rclcpp resolves as an installed binary; solo_pkg falls through to the
/// rosdistro release.
const ENV: [(&str, &str); 2] = [
    ("FAKE_ROSDEP_PACKAGES", "rclcpp"),
    ("FAKE_DPKG_INSTALLED", "ros-humble-rclcpp"),
];

fn project(deps: &[&str]) -> TempDir {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", deps);
    write_rosup_toml(
        dir.path(),
        "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n",
    );
    dir
}

fn rosup(te: &TestEnv, proj: &TempDir) -> assert_cmd::Command {
    let mut cmd = te.cmd(proj.path());
    cmd.envs(ENV);
    cmd
}

fn lock_text(proj: &TempDir) -> String {
    std::fs::read_to_string(proj.path().join("rosup.lock")).unwrap()
}

/// Simulate a rosdistro sync that releases solo_pkg 1.1.0.
fn bump_solo_pkg_release(te: &TestEnv) {
    let cache = te.cache_dir().join("index/humble-cache.yaml");
    let text = std::fs::read_to_string(&cache).unwrap();
    assert!(text.contains("version: 1.0.0-1"));
    std::fs::write(&cache, text.replace("version: 1.0.0-1", "version: 1.1.0-1")).unwrap();
}

#[test]
fn resolve_creates_lock_and_keeps_it_stable() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["rclcpp", "solo_pkg"]);

    rosup(&te, &proj)
        .args(["resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Created rosup.lock"));

    let lock = lock_text(&proj);
    assert!(lock.contains("[[package]]\nname = \"my_pkg\"\nversion = \"0.0.0\""));
    assert!(lock.contains("name = \"rclcpp\"\nsource = \"system\""));
    assert!(lock.contains("name = \"solo_pkg\"\nsource = \"release\""));
    assert!(lock.contains("ref = \"release/humble/1.0.0-1\""));
    assert!(lock.contains("commit = \""));

    rosup(&te, &proj)
        .args(["resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains("rosup.lock").not());
    assert_eq!(lock_text(&proj), lock);
}

#[test]
fn build_writes_the_lock_too() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);
    rosup(&te, &proj).args(["build"]).assert().success();
    assert!(lock_text(&proj).contains("name = \"solo_pkg\""));
}

#[test]
fn locked_release_survives_rosdistro_update_until_update() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);
    rosup(&te, &proj).args(["resolve"]).assert().success();

    bump_solo_pkg_release(&te);

    // Still pinned to the locked release.
    rosup(&te, &proj)
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("@ release/humble/1.0.0-1"));

    // --update takes the new release and rewrites the lock.
    rosup(&te, &proj)
        .args(["resolve", "--update"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Updated rosup.lock"));
    assert!(lock_text(&proj).contains("ref = \"release/humble/1.1.0-1\""));
}

#[test]
fn update_named_dep_only() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg", "rclcpp_action"]);
    te.cmd(proj.path())
        .env("FAKE_ROSDEP_PACKAGES", "nothing_resolves")
        .args(["resolve"])
        .assert()
        .success();

    bump_solo_pkg_release(&te);
    let cache = te.cache_dir().join("index/humble-cache.yaml");
    let text = std::fs::read_to_string(&cache).unwrap();
    std::fs::write(&cache, text.replace("16.0.18-1", "16.0.20-1")).unwrap();

    te.cmd(proj.path())
        .env("FAKE_ROSDEP_PACKAGES", "nothing_resolves")
        .args(["resolve", "--update", "solo_pkg"])
        .assert()
        .success();
    let lock = lock_text(&proj);
    assert!(lock.contains("release/humble/1.1.0-1"), "solo_pkg updated");
    assert!(
        lock.contains("release/humble/rclcpp_action/16.0.18-1"),
        "rclcpp_action stays locked"
    );
}

#[test]
fn check_reports_missing_stale_and_current_lock() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);

    rosup(&te, &proj)
        .args(["resolve", "--check"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("rosup.lock does not exist"));

    rosup(&te, &proj).args(["resolve"]).assert().success();
    rosup(&te, &proj)
        .args(["resolve", "--check"])
        .assert()
        .success()
        .stdout(predicate::str::contains("rosup.lock is up to date"));

    write_package_xml(proj.path(), "my_pkg", &["solo_pkg", "rclcpp"]);
    let before = lock_text(&proj);
    rosup(&te, &proj)
        .args(["resolve", "--check"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("dependency added: rclcpp"));
    assert_eq!(lock_text(&proj), before, "--check changes nothing");
}

#[test]
fn locked_build_fails_on_stale_lock_before_doing_work() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);
    rosup(&te, &proj).args(["resolve"]).assert().success();
    write_package_xml(proj.path(), "my_pkg", &["solo_pkg", "rclcpp"]);

    rosup(&te, &proj)
        .args(["build", "--locked"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("rosup.lock is out of date"));
    assert!(te.colcon_calls().is_empty());
}

#[test]
fn frozen_build_works_offline_with_current_lock() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);
    rosup(&te, &proj).args(["resolve"]).assert().success();
    let git_before = te.git_calls().len();

    rosup(&te, &proj)
        .args(["build", "--frozen"])
        .assert()
        .success();
    assert_eq!(te.git_calls().len(), git_before, "no git work when frozen");
}

#[test]
fn members_only_workspace_still_gets_a_lock() {
    let dir = TempDir::new().unwrap();
    let pkg_a = dir.path().join("src/pkg_a");
    std::fs::create_dir_all(&pkg_a).unwrap();
    write_package_xml(&pkg_a, "pkg_a", &[]);
    write_rosup_toml(
        dir.path(),
        "[workspace]\n\n[resolve]\nros-distro = \"humble\"\n",
    );
    let te = TestEnv::new().with_cache();

    te.cmd(dir.path()).args(["build"]).assert().success();
    let lock = std::fs::read_to_string(dir.path().join("rosup.lock")).unwrap();
    assert!(lock.contains("name = \"pkg_a\""));
    assert!(!lock.contains("[[dependency]]"));
}
