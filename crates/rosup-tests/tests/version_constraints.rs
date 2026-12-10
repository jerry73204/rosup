//! REP-140 version constraints are checked against the versions resolution
//! provides (Phase 2.7).

use predicates::prelude::*;
use rosup_tests::TestEnv;
use rosup_tests::project::{core_fixture, write_package_xml, write_rosup_toml};
use tempfile::TempDir;

const NO_BINARY: (&str, &str) = ("FAKE_ROSDEP_PACKAGES", "nothing_resolves");
const TOML: &str = "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n";

/// Versions of the stub checkouts: the released versions in the fixture.
const CHECKOUT_VERSIONS: &str = "solo_pkg=1.0.0,rclcpp_action=16.0.18";

fn project(fixture: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    std::fs::copy(
        core_fixture(&format!("package_xml/{fixture}")),
        dir.path().join("package.xml"),
    )
    .unwrap();
    write_rosup_toml(dir.path(), TOML);
    dir
}

#[test]
fn satisfied_constraints_pass_silently() {
    let proj = project("constraint_release_ok.xml");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .env("FAKE_CHECKOUT_VERSIONS", CHECKOUT_VERSIONS)
        .args(["resolve"])
        .assert()
        .success()
        .stderr(predicates::str::contains("requires").not());
}

#[test]
fn violation_fails_resolve_with_hint() {
    let proj = project("constraint_release_violated.xml");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .env("FAKE_CHECKOUT_VERSIONS", CHECKOUT_VERSIONS)
        .args(["resolve"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "my_pkg requires rclcpp_action >=17.0.0, but 16.0.18 is provided",
        ))
        .stderr(predicates::str::contains(
            "[resolve.overrides.rclcpp_action]",
        ));
}

#[test]
fn violation_fails_build_before_colcon() {
    let proj = project("constraint_release_violated.xml");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .env("FAKE_CHECKOUT_VERSIONS", CHECKOUT_VERSIONS)
        .args(["build"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("version constraint"));
    assert!(te.colcon_calls().is_empty());
}

#[test]
fn dry_run_only_warns() {
    let proj = project("constraint_release_violated.xml");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .env("FAKE_CHECKOUT_VERSIONS", CHECKOUT_VERSIONS)
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .stderr(predicates::str::contains(
            "warning: my_pkg requires rclcpp_action",
        ));
}

#[test]
fn ignore_flag_downgrades_to_warning() {
    let proj = project("constraint_release_violated.xml");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .env("FAKE_CHECKOUT_VERSIONS", CHECKOUT_VERSIONS)
        .args(["build", "--ignore-version-constraints"])
        .assert()
        .success()
        .stderr(predicates::str::contains(
            "warning: my_pkg requires rclcpp_action",
        ));
}

#[test]
fn constraint_between_workspace_members_is_checked() {
    let dir = TempDir::new().unwrap();
    let pkg_a = dir.path().join("src/pkg_a");
    let pkg_b = dir.path().join("src/pkg_b");
    std::fs::create_dir_all(&pkg_a).unwrap();
    std::fs::create_dir_all(&pkg_b).unwrap();
    write_package_xml(&pkg_a, "pkg_a", &[]);
    std::fs::copy(
        core_fixture("package_xml/constraint_on_member.xml"),
        pkg_b.join("package.xml"),
    )
    .unwrap();
    write_rosup_toml(
        dir.path(),
        "[workspace]\n\n[resolve]\nros-distro = \"humble\"\n",
    );
    let te = TestEnv::new().with_cache();

    te.cmd(dir.path())
        .args(["build"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "pkg_b requires pkg_a >=1.0.0, but 0.0.0 is provided",
        ));
}
