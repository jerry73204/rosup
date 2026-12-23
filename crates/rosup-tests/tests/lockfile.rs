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

#[test]
fn each_platform_gets_its_section_without_churn() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["rclcpp", "solo_pkg"]);
    // TestEnv's host is ubuntu:jammy:amd64.
    rosup(&te, &proj).args(["resolve"]).assert().success();
    let ubuntu_only = lock_text(&proj);
    assert!(
        ubuntu_only.contains("id = \"ubuntu-jammy-amd64\""),
        "{ubuntu_only}"
    );

    // Another platform: --locked refuses until it has its own section.
    let debian = |cmd: &mut assert_cmd::Command| {
        cmd.env("ROSUP_HOST_PLATFORM", "debian:bookworm:arm64");
    };
    let mut locked = rosup(&te, &proj);
    debian(&mut locked);
    locked
        .args(["build", "--locked"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "rosup.lock has no entry for this platform (debian-bookworm-arm64)",
        ));
    assert!(te.colcon_calls().is_empty());

    let mut resolve = rosup(&te, &proj);
    debian(&mut resolve);
    resolve.args(["resolve"]).assert().success();
    let both = lock_text(&proj);
    assert!(both.contains("id = \"debian-bookworm-arm64\""), "{both}");
    assert!(both.contains("id = \"ubuntu-jammy-amd64\""), "{both}");

    // Resolving again on either platform leaves the file alone.
    rosup(&te, &proj)
        .args(["resolve", "--check"])
        .assert()
        .success();
    rosup(&te, &proj).args(["resolve"]).assert().success();
    let mut again = rosup(&te, &proj);
    debian(&mut again);
    again.args(["resolve"]).assert().success();
    assert_eq!(lock_text(&proj), both);
}

/// A snapshot server directory holding `pkg` at `version` in the
/// `<date>` snapshot of humble for jammy/amd64.
fn snapshot_server(root: &std::path::Path, date: &str, pkg: &str, version: &str) {
    let dir = root.join(format!(
        "humble/{date}/ubuntu/dists/jammy/main/binary-amd64"
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("Packages"),
        format!("Package: {pkg}\nVersion: {version}\nArchitecture: amd64\n\n"),
    )
    .unwrap();
}

#[test]
fn locked_binaries_are_replayed_from_the_snapshot() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["rclcpp"]);
    let old = "16.0.13-1jammy.20261101.120000";
    rosup(&te, &proj)
        .env("ROSUP_ROSDISTRO_SYNC", "humble/2026-11-16")
        .env("FAKE_DPKG_VERSIONS", format!("ros-humble-rclcpp={old}"))
        .args(["resolve"])
        .assert()
        .success();
    let lock = lock_text(&proj);
    assert!(lock.contains("sync = \"humble/2026-11-16\""), "{lock}");
    assert!(
        lock.contains(&format!("ros-humble-rclcpp = \"{old}\"")),
        "{lock}"
    );

    // apt has moved on; the snapshot of the sync still has the old build.
    let server = TempDir::new().unwrap();
    snapshot_server(server.path(), "2026-11-16", "ros-humble-rclcpp", old);
    let key = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rosup-core/tests/fixtures/snapshot/ros-snapshots.asc");
    rosup(&te, &proj)
        .env(
            "FAKE_DPKG_VERSIONS",
            "ros-humble-rclcpp=16.0.14-1jammy.20261222.090000",
        )
        .env("ROSUP_ROS_SNAPSHOT_URL", server.path())
        .env("ROSUP_ROS_SNAPSHOT_KEY_URL", &key)
        .args(["resolve", "--locked", "--yes"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "from the ROS snapshot of 2026-11-16",
        ));
    let sudo: Vec<String> = te
        .sudo_calls()
        .into_iter()
        .map(|c| c.args.join(" "))
        .collect();
    assert!(
        sudo.iter()
            .any(|c| c.starts_with("gpg --batch --yes --dearmor -o ")),
        "{sudo:?}"
    );
    assert!(
        sudo.iter().any(|c| c.starts_with("install -m 644 ")
            && c.ends_with("sources.list.d/ros2-snapshot-humble-2026-11-16.sources")),
        "{sudo:?}"
    );
    assert!(sudo.iter().any(|c| c == "apt-get update"), "{sudo:?}");
    let last = sudo.last().unwrap();
    assert!(
        last.contains("--allow-downgrades") && last.ends_with(&format!("ros-humble-rclcpp={old}")),
        "{sudo:?}"
    );
}

#[test]
fn locked_binaries_without_a_snapshot_fall_back_to_source() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["rclcpp"]);
    rosup(&te, &proj)
        .env("ROSUP_ROSDISTRO_SYNC", "humble/2026-11-16")
        .env("FAKE_DPKG_VERSIONS", "ros-humble-rclcpp=16.0.13-1jammy.1")
        .args(["resolve"])
        .assert()
        .success();
    let server = TempDir::new().unwrap();
    std::fs::create_dir_all(server.path().join("humble")).unwrap();
    rosup(&te, &proj)
        .env("FAKE_DPKG_VERSIONS", "ros-humble-rclcpp=16.0.14-1jammy.2")
        .env("ROSUP_ROS_SNAPSHOT_URL", server.path())
        .args(["resolve", "--locked", "--yes"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "no ROS snapshot from humble/2026-11-16 on",
        ));
    assert!(
        te.sudo_calls()
            .iter()
            .all(|c| !c.args.join(" ").contains("snapshot"))
    );
}
