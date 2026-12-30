use rosup_tests::{TestEnv, project::write_package_xml};
use std::fs;
use tempfile::TempDir;

fn env() -> TestEnv {
    TestEnv::new()
}

#[test]
fn init_package_mode() {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", &[]);

    env()
        .cmd(dir.path())
        .args(["init", "--ros-distro", "humble"])
        .assert()
        .success()
        .stdout(predicates::str::contains("package"));

    let toml = fs::read_to_string(dir.path().join("rosup.toml")).unwrap();
    assert!(toml.contains("[package]"));
    assert!(toml.contains("name = \"my_pkg\""));
    assert!(toml.contains("ros-distro = \"humble\""));
    assert!(toml.contains("profile-dirs = true"));
}

#[test]
fn init_workspace_mode_auto_discovery() {
    let dir = TempDir::new().unwrap();

    env()
        .cmd(dir.path())
        .args(["init", "--workspace", "--ros-distro", "jazzy"])
        .assert()
        .success()
        .stdout(predicates::str::contains("auto-discovery"));

    let toml = fs::read_to_string(dir.path().join("rosup.toml")).unwrap();
    assert!(toml.contains("[workspace]"));
    // Auto-discovery mode must NOT write a members key.
    assert!(!toml.contains("members"));
    assert!(toml.contains("ros-distro = \"jazzy\""));
}

#[test]
fn init_workspace_mode_locked() {
    let dir = TempDir::new().unwrap();
    let pkg_a = dir.path().join("src/pkg_a");
    let pkg_b = dir.path().join("src/pkg_b");
    fs::create_dir_all(&pkg_a).unwrap();
    fs::create_dir_all(&pkg_b).unwrap();
    write_package_xml(&pkg_a, "pkg_a", &[]);
    write_package_xml(&pkg_b, "pkg_b", &[]);

    env()
        .cmd(dir.path())
        .args(["init", "--workspace", "--lock", "--ros-distro", "humble"])
        .assert()
        .success()
        .stdout(predicates::str::contains("locked"));

    let toml = fs::read_to_string(dir.path().join("rosup.toml")).unwrap();
    assert!(toml.contains("[workspace]"));
    assert!(toml.contains("pkg_a"));
    assert!(toml.contains("pkg_b"));
    assert!(toml.contains("ros-distro = \"humble\""));
}

#[test]
fn init_adds_gitignore_entry() {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", &[]);

    env()
        .cmd(dir.path())
        .args(["init", "--ros-distro", "humble"])
        .assert()
        .success();

    let gitignore = fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    // A single package's build outputs sit inside its source.
    for entry in [".rosup/", "/build/", "/install/", "/log/"] {
        assert!(gitignore.lines().any(|l| l.trim() == entry), "{entry}");
    }
}

#[test]
fn init_no_overwrite_without_force() {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", &[]);
    fs::write(dir.path().join("rosup.toml"), "[package]\nname = \"old\"\n").unwrap();

    env()
        .cmd(dir.path())
        .args(["init", "--ros-distro", "humble"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("already exists"));
}

#[test]
fn init_force_overwrites() {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", &[]);
    fs::write(dir.path().join("rosup.toml"), "[package]\nname = \"old\"\n").unwrap();

    env()
        .cmd(dir.path())
        .args(["init", "--ros-distro", "humble", "--force"])
        .assert()
        .success();

    let toml = fs::read_to_string(dir.path().join("rosup.toml")).unwrap();
    assert!(toml.contains("name = \"my_pkg\""));
}

#[test]
fn init_no_package_xml_exits_nonzero() {
    let dir = TempDir::new().unwrap();
    env().cmd(dir.path()).args(["init"]).assert().failure();
}

/// Verify that `init` checks for existing rosup.toml BEFORE prompting for
/// the distro. Without --ros-distro and without ROS_DISTRO, if the existence
/// check runs first the command fails immediately without blocking on stdin.
#[test]
fn init_existence_check_before_distro_prompt() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("rosup.toml"), "[package]\nname = \"old\"\n").unwrap();

    // No --ros-distro, no ROS_DISTRO in env (TestEnv removes it).
    // If the existence check ran after the prompt, this would hang on stdin.
    // Instead it should fail immediately with "already exists".
    env()
        .cmd(dir.path())
        .args(["init"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("already exists"));
}

/// Package trees outside `src/` (scratch copies, firmware) are left out by
/// `base-paths = ["src"]`, as with `colcon build --base-paths src`.
#[test]
fn init_workspace_limits_discovery_to_src_when_other_trees_exist() {
    let te = rosup_tests::TestEnv::new();
    let dir = tempfile::TempDir::new().unwrap();
    for (path, name) in [("src/a", "a"), ("src/b", "b"), ("scratch/copy_of_a", "a")] {
        let pkg = dir.path().join(path);
        std::fs::create_dir_all(&pkg).unwrap();
        rosup_tests::project::write_package_xml(&pkg, name, &[]);
    }
    te.cmd(dir.path())
        .args(["init", "--workspace", "--ros-distro", "humble"])
        .assert()
        .success()
        .stdout(predicates::str::contains("only under src"));
    let toml = std::fs::read_to_string(dir.path().join("rosup.toml")).unwrap();
    assert!(toml.contains("base-paths = [\"src\"]"), "{toml}");
    te.cmd(dir.path())
        .args(["list", "pkgs", "-q"])
        .assert()
        .success()
        .stdout("a\nb\n");

    // Without base-paths the copy collides, and excluding it resolves that.
    std::fs::write(
        dir.path().join("rosup.toml"),
        "[workspace]\n\n[resolve]\nros-distro = \"humble\"\n",
    )
    .unwrap();
    te.cmd(dir.path())
        .args(["list", "pkgs", "-q"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("a: scratch/copy_of_a, src/a"));
    te.cmd(dir.path())
        .args(["exclude", "scratch/copy_of_a"])
        .assert()
        .success();
    te.cmd(dir.path())
        .args(["list", "pkgs", "-q"])
        .assert()
        .success();
}

#[test]
fn init_checks_the_directory_before_asking_for_a_distro() {
    let te = rosup_tests::TestEnv::new();
    let dir = tempfile::TempDir::new().unwrap();
    let pkg = dir.path().join("src/a");
    std::fs::create_dir_all(&pkg).unwrap();
    rosup_tests::project::write_package_xml(&pkg, "a", &[]);
    te.cmd(dir.path())
        .env_remove("ROS_DISTRO")
        .arg("init")
        .assert()
        .failure()
        .stderr(predicates::str::contains("rosup init --workspace"));
    te.cmd(&pkg)
        .env_remove("ROS_DISTRO")
        .arg("init")
        .assert()
        .failure()
        .stderr(predicates::str::contains("--ros-distro"));
}
