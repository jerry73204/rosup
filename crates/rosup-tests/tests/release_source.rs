//! rosdistro source deps are checked out from the bloom release repository
//! at the released tag; `source-ref = "dev"` keeps the development branch;
//! a custom rosdistro index can be configured (Phase 2.6).

use rosup_tests::project::{private_index_fixture, write_package_xml, write_rosup_toml};
use rosup_tests::{ShimInvocation, TestEnv};
use tempfile::TempDir;

/// Make rosdep resolve nothing, so deps fall through to rosdistro source.
const NO_BINARY: (&str, &str) = ("FAKE_ROSDEP_PACKAGES", "nothing_resolves");

fn project(deps: &[&str], resolve_extra: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", deps);
    write_rosup_toml(
        dir.path(),
        &format!(
            "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n{resolve_extra}"
        ),
    );
    dir
}

fn has_args(call: &ShimInvocation, expected: &[&str]) -> bool {
    expected.iter().all(|e| call.args.iter().any(|a| a == e))
}

fn bare_clone_urls(te: &TestEnv) -> Vec<String> {
    te.git_calls()
        .into_iter()
        .filter(|c| c.args.iter().any(|a| a == "--bare"))
        .filter_map(|c| c.args.iter().find(|a| a.contains("://")).cloned())
        .collect()
}

#[test]
fn source_dep_checks_out_release_tag() {
    let proj = project(&["solo_pkg"], "");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();

    assert_eq!(
        bare_clone_urls(&te),
        vec!["https://github.com/ros2-gbp/solo_pkg-release.git"]
    );
    let bares: Vec<String> = std::fs::read_dir(te.cache_dir().join("git"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(bares.len(), 1);
    assert!(bares[0].ends_with("-solo_pkg-release.git"), "{bares:?}");
    assert!(
        te.git_calls()
            .iter()
            .any(|c| has_args(c, &["rev-parse", "release/humble/1.0.0-1^{commit}"])),
        "the release tag is resolved to a commit"
    );
    // The checkout lives in the shared cache, keyed by commit; the project
    // only holds a link to it.
    let link = proj.path().join(".rosup/src/solo_pkg");
    let target = std::fs::read_link(&link).expect(".rosup/src/solo_pkg is a symlink");
    assert!(
        target.starts_with(te.cache_dir().join("src/solo_pkg")),
        "{target:?}"
    );
    assert!(target.is_dir());
    let recorded = std::fs::read_to_string(proj.path().join(".rosup/refs/solo_pkg")).unwrap();
    let lines: Vec<&str> = recorded.lines().collect();
    assert_eq!(
        lines[..2],
        [
            "https://github.com/ros2-gbp/solo_pkg-release.git",
            "release/humble/1.0.0-1"
        ]
    );
    assert_eq!(lines[2].len(), 40, "resolved commit recorded");
}

#[test]
fn dry_run_shows_release_version() {
    let proj = project(&["rclcpp_action"], "");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "release: rclcpp 16.0.18-1 (https://github.com/ros2-gbp/rclcpp-release.git @ release/humble/rclcpp_action/16.0.18-1)",
        ));
}

#[test]
fn packages_of_one_repo_share_a_bare_clone_with_one_worktree_each() {
    let proj = project(&["sensor_msgs", "std_msgs"], "");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();

    assert_eq!(
        bare_clone_urls(&te),
        vec!["https://github.com/ros2-gbp/common_interfaces-release.git"],
        "one bare clone for the release repo"
    );
    assert!(proj.path().join(".rosup/src/sensor_msgs").exists());
    assert!(proj.path().join(".rosup/src/std_msgs").exists());
    assert!(!proj.path().join(".rosup/src/common_interfaces").exists());
}

#[test]
fn source_ref_dev_uses_development_branch() {
    let proj = project(&["solo_pkg"], "source-ref = \"dev\"\n");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();

    assert_eq!(
        bare_clone_urls(&te),
        vec!["https://github.com/example/solo_pkg.git"]
    );
    assert!(
        te.git_calls()
            .iter()
            .any(|c| has_args(c, &["rev-parse", "main^{commit}"]))
    );
}

#[test]
fn unreleased_repo_falls_back_to_development_branch() {
    let proj = project(&["dev_only_pkg"], "");
    let te = TestEnv::new().with_cache();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success()
        .stderr(predicates::str::contains("has no release in humble"));

    assert_eq!(
        bare_clone_urls(&te),
        vec!["https://github.com/example/dev_only_pkg.git"]
    );
}

#[test]
fn switching_from_dev_to_release_replaces_checkouts() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["sensor_msgs"], "source-ref = \"dev\"\n");

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();
    // Development checkout is the whole repo, named after it.
    assert!(proj.path().join(".rosup/src/common_interfaces").exists());

    write_rosup_toml(
        proj.path(),
        "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n",
    );
    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();

    // The repo checkout would duplicate sensor_msgs in the dep layer: gone.
    assert!(!proj.path().join(".rosup/src/common_interfaces").exists());
    assert!(proj.path().join(".rosup/src/sensor_msgs").exists());
    let recorded = std::fs::read_to_string(proj.path().join(".rosup/refs/sensor_msgs")).unwrap();
    assert!(recorded.starts_with("https://github.com/ros2-gbp/common_interfaces-release.git\n"));
}

#[test]
fn removed_dependency_checkout_is_pruned() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"], "");

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();
    assert!(proj.path().join(".rosup/src/solo_pkg").exists());

    write_package_xml(proj.path(), "my_pkg", &["sensor_msgs"]);
    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();

    assert!(!proj.path().join(".rosup/src/solo_pkg").exists());
    assert!(!proj.path().join(".rosup/refs/solo_pkg").exists());
}

#[test]
fn private_index_from_environment() {
    let proj = project(&["private_pkg"], "");
    let te = TestEnv::new();
    let index = private_index_fixture();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .env("ROSDISTRO_INDEX_URL", &index)
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "release: private_pkg 2.1.0-3 (https://git.example.com/private_pkg-release.git",
        ));
}

#[test]
fn private_index_from_rosup_toml_wins_over_environment() {
    let index = private_index_fixture();
    let proj = project(
        &["private_pkg"],
        &format!("index = \"{}\"\n", index.display()),
    );
    let te = TestEnv::new();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .env("ROSDISTRO_INDEX_URL", "/nonexistent/index.yaml")
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .stdout(predicates::str::contains("private_pkg 2.1.0-3"));
}

/// A dep built from its release tag brings the dependencies its released
/// package.xml lists: rclcpp_action needs rclcpp, which needs std_msgs.
#[test]
fn dependencies_of_release_tag_builds_are_planned() {
    let proj = project(&["rclcpp_action"], "");
    let te = TestEnv::new().with_cache();
    let out = te
        .cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8_lossy(&out);
    for pkg in ["rclcpp_action", "rclcpp", "std_msgs"] {
        assert!(
            out.lines()
                .any(|l| l.starts_with(&format!("would resolve {pkg}: release:"))),
            "{pkg} is planned from its release tag:\n{out}"
        );
    }
}

/// With the base distro outside the system root (here a source build in
/// the rosup data directory), ROS packages are not taken from `ros-<d>-*`
/// binaries even though rosdep maps them, but built from release tags.
#[test]
fn ros_binaries_are_not_used_on_a_base_outside_the_system_root() {
    let proj = project(&["rclcpp_action"], "");
    let te = TestEnv::new().with_cache();
    let managed = te.data_dir().join("distros/humble");
    std::fs::create_dir_all(managed.parent().unwrap()).unwrap();
    std::fs::rename(te.distro_root().join("humble"), &managed).unwrap();
    let out = te
        .cmd(proj.path())
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8_lossy(&out);
    assert!(!out.contains("ros-humble-"), "{out}");
    assert!(
        out.contains("would resolve rclcpp_action: release:"),
        "{out}"
    );

    // Under the system root the binary is used, as before.
    std::fs::rename(&managed, te.distro_root().join("humble")).unwrap();
    te.cmd(proj.path())
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .stdout(predicates::str::contains("apt: ros-humble-rclcpp-action"));
}
