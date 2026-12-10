//! `rosup build` / `rosup test` / `rosup resolve` install missing binary deps
//! and fetch missing source deps automatically, and skip what is already
//! satisfied (Phase 14.1).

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
fn build_skips_installed_binary_dep() {
    let (proj, te) = setup();

    te.cmd(proj.root())
        .env("FAKE_DPKG_INSTALLED", "ros-humble-solo-pkg")
        .args(["build"])
        .assert()
        .success();

    assert!(te.sudo_calls().is_empty(), "nothing to install");
    assert_eq!(te.dpkg_query_calls().len(), 1);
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
