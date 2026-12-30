//! `rosup build` / `rosup test` / `rosup resolve` install missing binary deps
//! and fetch missing source deps automatically, and skip what is already
//! satisfied (Phase 14.1).

use predicates::prelude::*;
use rosup_tests::{PackageProject, TestEnv, assert_args_contain};

const TOML: &str = "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n";

/// Package `my_pkg` depending on `solo_pkg`, with the humble cache installed.
fn setup() -> (PackageProject, TestEnv) {
    let proj = PackageProject::with_toml("my_pkg", TOML);
    rosup_tests::project::write_package_xml(proj.root(), "my_pkg", &["solo_pkg"]);
    (proj, TestEnv::new().with_cache())
}

// ── binary deps ───────────────────────────────────────────────────────────────

#[test]
fn build_installs_missing_binary_dep() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .args(["build", "--yes"])
        .assert()
        .success();

    let sudo = te.sudo_calls();
    assert_eq!(sudo.len(), 1, "expected one installer call");
    assert_args_contain(
        &sudo[0],
        &["apt-get", "install", "-y", "ros-humble-solo-pkg"],
    );
    // rosdep is only queried, never used to install.
    assert!(
        te.rosdep_calls()
            .iter()
            .all(|c| c.args.first().map(String::as_str) == Some("resolve"))
    );
    assert_eq!(te.colcon_calls().len(), 1, "workspace build still runs");
}

#[test]
fn uninitialised_rosdep_is_one_error_not_unresolved_deps() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .env("FAKE_ROSDEP_UNINITIALISED", "1")
        .args(["resolve", "--dry-run"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("sudo rosdep init; rosdep update"))
        .stderr(predicate::str::contains("unresolved").not());
    assert_eq!(te.rosdep_calls().len(), 1, "stops at the first answer");
}

#[test]
fn build_skips_installed_binary_dep() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .env("FAKE_DPKG_INSTALLED", "ros-humble-solo-pkg")
        .args(["build"])
        .assert()
        .success();

    assert!(te.sudo_calls().is_empty(), "nothing to install");
    // One installed check; the lock records the version with another query.
    let status_checks = te
        .dpkg_query_calls()
        .into_iter()
        .filter(|c| c.args.iter().any(|a| a.contains("${Status}")))
        .count();
    assert_eq!(status_checks, 1);
    assert_eq!(te.colcon_calls().len(), 1);
}

#[test]
fn build_without_tty_and_without_yes_refuses_to_install() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .args(["build"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "sudo apt-get install ros-humble-solo-pkg",
        ))
        .stderr(predicates::str::contains("--yes"));

    assert!(te.sudo_calls().is_empty());
    assert!(te.colcon_calls().is_empty(), "build must not start");
}

#[test]
fn build_no_install_refuses_even_with_yes() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .args(["build", "--yes", "--no-install"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("must be installed"));

    assert!(te.sudo_calls().is_empty());
}

#[test]
fn build_installer_failure_propagates() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .env("FAKE_SUDO_EXIT", "100")
        .args(["build", "--yes"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("apt-get install failed"));

    assert!(te.colcon_calls().is_empty());
}

#[test]
fn test_cmd_installs_missing_binary_dep() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .args(["test", "--yes"])
        .assert()
        .success();

    assert_eq!(te.sudo_calls().len(), 1);
}

#[test]
fn no_resolve_skips_install() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();

    assert!(te.sudo_calls().is_empty());
    assert!(te.rosdep_calls().is_empty());
}

// ── source deps ───────────────────────────────────────────────────────────────

/// Make rosdep fail for `solo_pkg` so it falls through to rosdistro source.
const NO_BINARY: (&str, &str) = ("FAKE_ROSDEP_PACKAGES", "nothing_resolves");

#[test]
fn build_fetches_missing_source_dep_then_builds_dep_layer() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["build"])
        .assert()
        .success();

    let git = te.git_calls();
    assert!(
        git.iter().any(|c| c.args.contains(&"--bare".to_owned())),
        "expected a bare clone, got {git:?}"
    );
    assert!(
        git.iter().any(|c| c.args.contains(&"worktree".to_owned())),
        "expected a worktree add, got {git:?}"
    );
    assert!(proj.root().join(".rosup/src/solo_pkg").exists());

    // The dependency is built into the cache (echo plugin), the
    // workspace with colcon.
    let deps: Vec<String> = rosup_tests::echo_task_runs(te.log.path())
        .into_iter()
        .map(|(_, req)| req["package"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(deps, ["solo_pkg"]);
    assert_eq!(te.colcon_calls().len(), 1);
}

#[test]
fn second_build_does_not_touch_git() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["build"])
        .assert()
        .success();
    let first = te.git_calls().len();
    assert!(first > 0);

    te.cmd(proj.root())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["build"])
        .assert()
        .success();
    assert_eq!(
        te.git_calls().len(),
        first,
        "no clone/fetch on second build"
    );
}

#[test]
fn offline_build_with_missing_source_dep_fails() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["build", "--offline"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("--offline"))
        .stderr(predicates::str::contains("solo_pkg"));

    assert!(te.git_calls().is_empty());
}

// ── resolve idempotency ───────────────────────────────────────────────────────

#[test]
fn repeated_resolve_is_idempotent() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();
    let first = te.git_calls().len();
    assert!(first > 0);

    te.cmd(proj.root())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();
    assert_eq!(
        te.git_calls().len(),
        first,
        "second resolve does no git work"
    );
}

/// `--refresh` re-pulls existing source checkouts; combined with `--offline`
/// that is refused instead of silently skipped. (A networked `--refresh`
/// would also re-download the rosdistro index, which tests cannot do.)
#[test]
fn offline_refresh_refuses_to_refetch() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();
    let first = te.git_calls().len();

    te.cmd(proj.root())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve", "--refresh", "--offline"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("--offline"));
    assert_eq!(
        te.git_calls().len(),
        first,
        "offline refresh must not fetch"
    );
}

// ── scope ─────────────────────────────────────────────────────────────────────

/// Workspace: `app` depends on `base` (a member) and rosdep's `known_dep`;
/// `other` needs `nowhere`, which nothing provides.
fn scoped_workspace() -> (rosup_tests::WorkspaceProject, TestEnv) {
    let ws = rosup_tests::WorkspaceProject::auto_discovery(&["app", "base", "other"]);
    let src = ws.root().join("src");
    rosup_tests::project::write_package_xml(&src.join("app"), "app", &["base"]);
    rosup_tests::project::write_package_xml(&src.join("base"), "base", &["known_dep"]);
    rosup_tests::project::write_package_xml(&src.join("other"), "other", &["nowhere"]);
    rosup_tests::project::write_rosup_toml(
        ws.root(),
        "[workspace]\n\n[resolve]\nros-distro = \"humble\"\n",
    );
    (ws, TestEnv::new().with_cache())
}

#[test]
fn building_a_selection_resolves_only_its_dependencies() {
    let (ws, te) = scoped_workspace();
    let run = |args: &[&str]| {
        let mut c = te.cmd(ws.root());
        c.env("FAKE_ROSDEP_PACKAGES", "known_dep").args(args);
        c.assert()
    };

    // `other` cannot be resolved, but it is not selected. The member
    // dependency `base` brings its own dependencies in.
    run(&["build", "-p", "app", "--deps", "--yes"]).success();
    let sudo = te.sudo_calls();
    assert_eq!(sudo.len(), 1);
    assert_args_contain(&sudo[0], &["ros-humble-known-dep"]);
    // A partial build does not write a lock for the whole workspace.
    assert!(!ws.root().join("rosup.lock").exists());

    // Same for test, and from inside the member's directory.
    run(&["test", "-p", "app", "--yes"]).success();
    te.cmd(&ws.root().join("src/app"))
        .env("FAKE_ROSDEP_PACKAGES", "known_dep")
        .args(["build", "--yes"])
        .assert()
        .success();

    // The whole workspace still needs `nowhere`.
    run(&["build", "--yes"])
        .failure()
        .stderr(predicates::str::contains("nowhere"));
}

#[test]
fn a_locked_partial_build_needs_only_its_own_entries() {
    let (ws, te) = scoped_workspace();
    let run = |args: &[&str]| {
        let mut c = te.cmd(ws.root());
        c.env("FAKE_ROSDEP_PACKAGES", "known_dep,nowhere")
            .args(args);
        c.assert()
    };
    run(&["build", "-p", "app", "--locked", "--yes"])
        .failure()
        .stderr(predicates::str::contains("rosup.lock does not exist"));

    run(&["resolve", "--yes"]).success();
    let lock = ws.root().join("rosup.lock");
    let before = std::fs::read_to_string(&lock).unwrap();
    run(&["build", "-p", "app", "--locked", "--yes"]).success();
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), before);

    rosup_tests::project::write_package_xml(
        &ws.root().join("src/base"),
        "base",
        &["known_dep", "new_dep"],
    );
    te.cmd(ws.root())
        .env("FAKE_ROSDEP_PACKAGES", "known_dep,nowhere,new_dep")
        .args(["build", "-p", "app", "--locked", "--yes"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("new_dep not locked"));
}

/// One apt package with no version for this platform (gazebo on arm64)
/// fails apt's whole call: rosup installs the rest and names only that one
/// (TurtleBot3, real-world check B3).
#[test]
fn an_unavailable_apt_package_does_not_block_the_rest() {
    let proj = PackageProject::with_toml("my_pkg", TOML);
    rosup_tests::project::write_package_xml(proj.root(), "my_pkg", &["solo_pkg", "gz_pkg"]);
    let te = TestEnv::new().with_cache();
    te.cmd(proj.root())
        .env("FAKE_SUDO_FAIL_WITH", "ros-humble-gz-pkg")
        .env("FAKE_APT_MISSING", "ros-humble-gz-pkg")
        .args(["resolve", "--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "apt has no installable version of: ros-humble-gz-pkg",
        ))
        .stderr(predicate::str::contains("rosup ignore <dep>"));
    let sudo = te.sudo_calls();
    let last = sudo.last().unwrap();
    assert_args_contain(last, &["apt-get", "install", "-y", "ros-humble-solo-pkg"]);
    assert!(!last.args.iter().any(|a| a == "ros-humble-gz-pkg"));
}
