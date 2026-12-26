//! Several repositories in `[[resolve.sources]]`: order, scope, pins,
//! index repositories, shadowing, dependents of shadowed packages, and
//! the lock (`docs/dev/design/repositories.md`).
//!
//! The fake git cannot list `package.xml` files, so `.repos` entries are
//! matched to packages through the stock rosdistro fixture's source URLs:
//! an entry with `https://github.com/ros2/common_interfaces.git` provides
//! `std_msgs`, `sensor_msgs`, and the other packages of that repository.

use rosup_tests::TestEnv;
use rosup_tests::project::{write_package_xml, write_rosup_toml};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const COMMON_INTERFACES: &str = "https://github.com/ros2/common_interfaces.git";

fn write_repos(dir: &Path, file: &str, version: &str) {
    fs::write(
        dir.join(file),
        format!(
            "repositories:\n  common_interfaces:\n    type: git\n    url: {COMMON_INTERFACES}\n    \
             version: {version}\n"
        ),
    )
    .unwrap();
}

/// A package depending on `deps`, with two repositories (`first`, then
/// `second`) both holding common_interfaces, plus `extra` TOML.
fn project(deps: &[&str], extra: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", deps);
    write_repos(dir.path(), "first.repos", "first-tag");
    write_repos(dir.path(), "second.repos", "second-tag");
    write_rosup_toml(
        dir.path(),
        &format!("[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n\n{extra}"),
    );
    dir
}

const TWO_SOURCES: &str = "[[resolve.sources]]\nname = \"first\"\nrepos = \"first.repos\"\n\n\
                           [[resolve.sources]]\nname = \"second\"\nrepos = \"second.repos\"\n";

fn dry_run(env: &TestEnv, dir: &Path) -> (String, String) {
    let out = env
        .cmd(dir)
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .get_output()
        .clone();
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

#[test]
fn first_listed_repository_wins_and_the_shadow_is_reported() {
    let env = TestEnv::new().with_cache();
    let dir = project(&["std_msgs"], TWO_SOURCES);
    let (stdout, stderr) = dry_run(&env, dir.path());
    assert!(
        stdout.contains("would resolve std_msgs: repos (first)") && stdout.contains("first-tag"),
        "{stdout}"
    );
    assert!(
        stderr.contains("note: std_msgs comes from first, shadowing ros (humble 4.2.4-1)"),
        "{stderr}"
    );
}

#[test]
fn scope_limits_what_a_repository_supplies() {
    let env = TestEnv::new().with_cache();
    let extra = TWO_SOURCES.replace(
        "repos = \"first.repos\"\n",
        "repos = \"first.repos\"\npackages = [\"sensor_*\"]\n",
    );
    let dir = project(&["std_msgs", "sensor_msgs"], &extra);
    let (stdout, _) = dry_run(&env, dir.path());
    assert!(
        stdout.contains("would resolve std_msgs: repos (second)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("would resolve sensor_msgs: repos (first)"),
        "{stdout}"
    );
}

#[test]
fn pins_choose_a_repository_or_stock_ros() {
    let env = TestEnv::new().with_cache();
    let extra = format!(
        "{TWO_SOURCES}\n[resolve.overrides]\nstd_msgs = {{ source = \"ros\" }}\n\
         sensor_msgs = {{ source = \"second\" }}\n"
    );
    let dir = project(&["std_msgs", "sensor_msgs"], &extra);
    let (stdout, stderr) = dry_run(&env, dir.path());
    assert!(
        stdout.contains("would resolve std_msgs: apt: ros-humble-std-msgs"),
        "{stdout}"
    );
    assert!(
        stdout.contains("would resolve sensor_msgs: repos (second)"),
        "{stdout}"
    );
    assert!(!stderr.contains("std_msgs comes from"), "{stderr}");
}

#[test]
fn pin_to_a_repository_without_the_package_leaves_it_unresolved() {
    let env = TestEnv::new().with_cache();
    let extra = TWO_SOURCES.replace(
        "repos = \"second.repos\"\n",
        "repos = \"second.repos\"\npackages = [\"sensor_msgs\"]\n",
    ) + "\n[resolve.overrides]\nstd_msgs = { source = \"second\" }\n";
    let dir = project(&["std_msgs"], &extra);
    env.cmd(dir.path())
        .args(["resolve", "--dry-run"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "std_msgs is pinned to repository `second`, which does not provide it",
        ))
        .stderr(predicates::str::contains("std_msgs: needed by"));
}

#[test]
fn invalid_repository_config_is_refused() {
    let env = TestEnv::new().with_cache();
    let dir = project(
        &["std_msgs"],
        "[[resolve.sources]]\nname = \"ros\"\nrepos = \"first.repos\"\n",
    );
    env.cmd(dir.path())
        .args(["resolve", "--dry-run"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("reserved for stock ROS"));
}

#[test]
fn repos_file_can_be_a_url() {
    let env = TestEnv::new().with_cache();
    let dir = project(&["std_msgs"], "");
    let url = format!("file://{}", dir.path().join("second.repos").display());
    let toml = fs::read_to_string(dir.path().join("rosup.toml")).unwrap()
        + &format!("[[resolve.sources]]\nname = \"remote\"\nrepos = \"{url}\"\n");
    fs::write(dir.path().join("rosup.toml"), toml).unwrap();
    let (stdout, _) = dry_run(&env, dir.path());
    assert!(
        stdout.contains("would resolve std_msgs: repos (remote)") && stdout.contains("second-tag"),
        "{stdout}"
    );
}

#[test]
fn uncached_remote_repos_file_fails_offline() {
    let env = TestEnv::new().with_cache();
    let dir = project(
        &["std_msgs"],
        "[[resolve.sources]]\nname = \"remote\"\nrepos = \"https://example.invalid/ports.repos\"\n",
    );
    env.cmd(dir.path())
        .args(["resolve", "--dry-run", "--offline"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "cannot fetch the .repos file of source \"remote\" from \
             https://example.invalid/ports.repos: not cached yet",
        ));
}

#[test]
fn index_repository_supplies_its_releases() {
    let env = TestEnv::new().with_cache();
    let dir = project(
        &["private_pkg", "std_msgs"],
        "[[resolve.sources]]\nname = \"acme\"\nindex = \"private-index/index.yaml\"\n",
    );
    rosup_tests::copy_dir(
        &Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../rosup-core/tests/fixtures/rosdistro/private-index"),
        &dir.path().join("private-index"),
    );
    let (stdout, stderr) = dry_run(&env, dir.path());
    assert!(
        stdout.contains("would resolve private_pkg: release: private_pkg 2.1.0-3")
            && stdout.contains("[from acme]"),
        "{stdout}"
    );
    // Not in the index: stock ROS.
    assert!(
        stdout.contains("would resolve std_msgs: apt: ros-humble-std-msgs"),
        "{stdout}"
    );
    assert!(!stderr.contains("shadowing"), "{stderr}");
}

#[test]
fn binary_dependents_of_a_shadowed_package_are_built_from_release_tags() {
    let env = TestEnv::new().with_cache();
    // rclcpp_action → rclcpp → std_msgs; std_msgs comes from `first`.
    let dir = project(&["std_msgs", "rclcpp_action"], TWO_SOURCES);
    let (stdout, stderr) = dry_run(&env, dir.path());
    assert!(
        stdout.contains("would resolve rclcpp_action: release: rclcpp 16.0.18-1"),
        "{stdout}"
    );
    assert!(
        stdout.contains("would resolve rclcpp: release: rclcpp 16.0.18-1"),
        "{stdout}"
    );
    assert!(
        stderr.contains(
            "building rclcpp_action from its release tag: it depends on std_msgs (now from first)"
        ),
        "{stderr}"
    );
}

#[test]
fn installed_dependents_of_a_shadowed_package_are_warned_about() {
    let env = TestEnv::new().with_cache();
    let index = env
        .distro_root()
        .join("humble/share/ament_index/resource_index/packages");
    fs::write(index.join("rclcpp"), "").unwrap();
    let dir = project(&["std_msgs", "rclcpp"], TWO_SOURCES);
    let (stdout, stderr) = dry_run(&env, dir.path());
    assert!(
        stdout.contains("would resolve rclcpp: already installed"),
        "{stdout}"
    );
    assert!(
        stderr.contains(
            "warning: rclcpp is installed from ros and was built against stock std_msgs (now from first)"
        ),
        "{stderr}"
    );
}

#[test]
fn source_add_writes_index_and_scope() {
    let env = TestEnv::new().with_cache();
    let dir = project(&["std_msgs"], "");
    env.cmd(dir.path())
        .args([
            "source",
            "add",
            "--name",
            "ports",
            "--repos",
            "https://example.com/ports.repos",
            "--packages",
            "tf2,tf2_*",
            "--no-check",
        ])
        .assert()
        .success();
    env.cmd(dir.path())
        .args([
            "source",
            "add",
            "--name",
            "acme",
            "--index",
            "index.yaml",
            "--distro",
            "humble",
        ])
        .assert()
        .success();
    env.cmd(dir.path())
        .args(["source", "add", "--name", "ros", "--repos", "x.repos"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("reserved"));

    let toml = fs::read_to_string(dir.path().join("rosup.toml")).unwrap();
    assert!(toml.contains("packages = [\"tf2\", \"tf2_*\"]"), "{toml}");
    assert!(toml.contains("index = \"index.yaml\""), "{toml}");
    env.cmd(dir.path())
        .args(["source", "list"])
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "ports: repos = https://example.com/ports.repos (packages: tf2, tf2_*)",
        ))
        .stdout(predicates::str::contains(
            "acme: index = index.yaml (humble)",
        ))
        .stdout(predicates::str::contains("ros: stock ROS"));
}

#[test]
fn source_add_checks_the_repos_file() {
    // A wrong location is refused when it is added, not on the next
    // command (#7).
    let env = TestEnv::new().with_cache();
    let dir = project(&["std_msgs"], "");
    env.cmd(dir.path())
        .args(["source", "add", "--name", "a", "--repos", "missing.repos"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("missing.repos does not exist"))
        .stderr(predicates::str::contains("--no-check"));
    fs::write(dir.path().join("bad.repos"), "<html>404</html>\n").unwrap();
    env.cmd(dir.path())
        .args(["source", "add", "--name", "a", "--repos", "bad.repos"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("bad.repos is not a .repos file"));
    let toml = fs::read_to_string(dir.path().join("rosup.toml")).unwrap();
    assert!(!toml.contains("resolve.sources"), "{toml}");

    fs::write(
        dir.path().join("good.repos"),
        "repositories:\n  x:\n    type: git\n    url: https://example.com/x.git\n    version: main\n",
    )
    .unwrap();
    env.cmd(dir.path())
        .args(["source", "add", "--name", "a", "--repos", "good.repos"])
        .assert()
        .success();
}

#[test]
fn lock_records_the_repository_and_reports_a_change() {
    let env = TestEnv::new().with_cache();
    let dir = project(&["std_msgs"], TWO_SOURCES);
    env.cmd(dir.path()).args(["resolve"]).assert().success();
    let lock = fs::read_to_string(dir.path().join("rosup.lock")).unwrap();
    assert!(lock.contains("repository = \"first\""), "{lock}");

    // Swap the order: std_msgs now comes from `second`.
    let toml = fs::read_to_string(dir.path().join("rosup.toml")).unwrap();
    let swapped = toml
        .replace("name = \"first\"", "name = \"tmp\"")
        .replace("name = \"second\"", "name = \"first\"")
        .replace("name = \"tmp\"", "name = \"second\"");
    fs::write(dir.path().join("rosup.toml"), swapped).unwrap();
    env.cmd(dir.path())
        .args(["resolve", "--check"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "dependency std_msgs repository changed: first → second",
        ));
}
