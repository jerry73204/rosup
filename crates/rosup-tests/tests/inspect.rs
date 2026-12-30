//! `rosup tree`, `rosup list`, dynamic completions, implicit package scope
//! of `build` / `test`, and `rosup clean` with nothing to clean.

use predicates::prelude::*;
use rosup_tests::project::core_fixture;
use rosup_tests::{PackageProject, TestEnv, copy_dir};
use tempfile::TempDir;

/// A copy of the `list_ws` fixture workspace: `cpp_pkg` (CMake, launch
/// files) and `py_pkg` (setup.py), humble.
fn list_ws() -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(&core_fixture("workspaces/list_ws"), dir.path());
    dir
}

fn stdout(assert: assert_cmd::assert::Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

// ── tree ──────────────────────────────────────────────────────────────────────

/// rosdep knows only these; the rest are unresolved.
const ROSDEP_KNOWS: &str = "rclcpp,ament_cmake,rclpy";

#[test]
fn tree_annotates_members_and_deps() {
    let ws = list_ws();
    let te = TestEnv::new().with_cache();
    let out = stdout(
        te.cmd(ws.path())
            .env("FAKE_ROSDEP_PACKAGES", ROSDEP_KNOWS)
            .arg("tree")
            .assert()
            .success(),
    );
    assert!(out.contains("cpp_pkg v0.2.0\n"), "{out}");
    assert!(
        out.contains("├── rclcpp v16.0.18-1 [rosdep: ros-humble-rclcpp]"),
        "{out}"
    );
    assert!(out.contains("├── py_pkg v0.1.0 [workspace]"), "{out}");
    assert!(out.contains("└── ament_lint_auto [unresolved]"), "{out}");
    assert!(out.contains("py_pkg v0.1.0\n"), "{out}");

    // Planning only: nothing installed or fetched.
    assert!(
        te.rosdep_calls()
            .iter()
            .all(|c| c.args.first().map(String::as_str) == Some("resolve"))
    );
    assert!(te.sudo_calls().is_empty());
    assert!(te.git_calls().is_empty());
}

#[test]
fn tree_package_and_edges_filter() {
    let ws = list_ws();
    let te = TestEnv::new().with_cache();
    let out = stdout(
        te.cmd(ws.path())
            .args(["tree", "-p", "cpp_pkg", "--edges", "test"])
            .assert()
            .success(),
    );
    assert_eq!(
        out,
        "cpp_pkg v0.2.0\n└── ament_lint_auto [rosdep: ros-humble-ament-lint-auto]\n"
    );

    let out = stdout(
        te.cmd(ws.path())
            .args(["tree", "-p", "py_pkg", "--edges", "exec,doc"])
            .assert()
            .success(),
    );
    assert!(out.contains("rclpy"), "{out}");
    assert!(out.contains("rosdoc2"), "{out}");
    assert!(!out.contains("pytest"), "{out}");
}

#[test]
fn tree_inverted_and_duplicates() {
    let ws = list_ws();
    let te = TestEnv::new().with_cache();
    let out = stdout(
        te.cmd(ws.path())
            .args(["tree", "-i", "rclcpp"])
            .assert()
            .success(),
    );
    assert!(out.starts_with("rclcpp v16.0.18-1 [rosdep:"), "{out}");
    assert!(out.contains("├── cpp_pkg v0.2.0\n"), "{out}");
    assert!(out.contains("└── py_pkg v0.1.0\n"), "{out}");

    let out = stdout(te.cmd(ws.path()).args(["tree", "-d"]).assert().success());
    assert!(out.starts_with("rclcpp"), "{out}");
    assert!(out.contains("2 packages"), "{out}");
    assert_eq!(out.lines().count(), 1, "only rclcpp is shared: {out}");
}

#[test]
fn tree_marks_ignored_deps() {
    let ws = list_ws();
    std::fs::write(
        ws.path().join("rosup.toml"),
        "[workspace]\n\n[resolve]\nros-distro = \"humble\"\nignore-deps = [\"rosdoc2\"]\n",
    )
    .unwrap();
    let te = TestEnv::new().with_cache();
    te.cmd(ws.path())
        .args(["tree", "-p", "py_pkg"])
        .assert()
        .success()
        .stdout(predicate::str::contains("rosdoc2 [ignored]"));
}

#[test]
fn tree_unknown_package_fails() {
    let ws = list_ws();
    let te = TestEnv::new().with_cache();
    te.cmd(ws.path())
        .args(["tree", "-p", "nope"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "`nope` is neither in the project nor a fetched source dependency",
        ));
}

// ── list ──────────────────────────────────────────────────────────────────────

#[test]
fn list_pkgs_nodes_launches() {
    let ws = list_ws();
    let te = TestEnv::new();
    let out = stdout(te.cmd(ws.path()).args(["list", "pkgs"]).assert().success());
    assert!(out.starts_with("NAME"), "{out}");
    assert!(out.contains("cpp_pkg  0.2.0    ament_cmake"), "{out}");

    let out = stdout(
        te.cmd(ws.path())
            .args(["list", "nodes", "-q"])
            .assert()
            .success(),
    );
    assert_eq!(out, "cpp_node\ncpp_pkg_component\npy_listener\npy_talker\n");

    let out = stdout(
        te.cmd(ws.path())
            .args(["list", "launches", "-p", "cpp_pkg"])
            .assert()
            .success(),
    );
    assert!(out.contains("cpp_pkg  robot.launch.py"), "{out}");
    assert!(out.contains("cpp_pkg  inner.launch.yaml"), "{out}");
    assert!(!out.contains("README"), "{out}");
    assert!(!out.contains("py.launch.py"), "{out}");
}

#[test]
fn list_json() {
    let ws = list_ws();
    let out = stdout(
        TestEnv::new()
            .cmd(ws.path())
            .args(["list", "nodes", "--json", "-p", "py_pkg"])
            .assert()
            .success(),
    );
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v[0]["package"], "py_pkg");
    assert_eq!(v[0]["build_type"], "ament_python");
    assert_eq!(
        v[0]["nodes"],
        serde_json::json!(["py_listener", "py_talker"])
    );
    assert_eq!(v[0]["launches"], serde_json::json!(["py.launch.py"]));
}

#[test]
fn list_single_package_project() {
    let proj = PackageProject::new("my_pkg");
    TestEnv::new()
        .cmd(proj.root())
        .args(["list", "pkgs", "-q"])
        .assert()
        .success()
        .stdout("my_pkg\n");
}

// ── dynamic completions ───────────────────────────────────────────────────────

/// Completion candidates for `words` (fish protocol: one per line, the
/// last word is completed), run from `dir`.
fn complete(te: &TestEnv, dir: &std::path::Path, words: &[&str]) -> Vec<String> {
    let out = stdout(
        te.cmd(dir)
            .env("COMPLETE", "fish")
            .arg("--")
            .arg("rosup")
            .args(words)
            .assert()
            .success(),
    );
    out.lines()
        .map(|l| l.split('\t').next().unwrap().to_owned())
        .collect()
}

#[test]
fn complete_package_names() {
    let ws = list_ws();
    let te = TestEnv::new();
    assert_eq!(
        complete(&te, ws.path(), &["build", "-p", ""]),
        ["cpp_pkg", "py_pkg"]
    );
    assert_eq!(complete(&te, ws.path(), &["test", "-p", "py"]), ["py_pkg"]);
}

#[test]
fn complete_nodes_and_launch_files_of_named_package() {
    let ws = list_ws();
    let te = TestEnv::new();
    let nodes = complete(&te, ws.path(), &["run", "cpp_pkg", "cpp"]);
    assert_eq!(nodes, ["cpp_node", "cpp_pkg_component"]);
    let launches = complete(&te, ws.path(), &["launch", "py_pkg", "py"]);
    assert_eq!(launches, ["py.launch.py"]);
}

#[test]
fn complete_profile_names() {
    let ws = list_ws();
    std::fs::write(
        ws.path().join("rosup.toml"),
        "[workspace]\n\n[resolve]\nros-distro = \"humble\"\n\n[profile.ci]\ninherits = \"release\"\n",
    )
    .unwrap();
    let te = TestEnv::new();
    assert_eq!(
        complete(&te, ws.path(), &["build", "--profile", ""]),
        ["ci", "deps", "dev", "release"]
    );
}

#[test]
fn completions_print_dynamic_and_static_scripts() {
    let dir = TempDir::new().unwrap();
    let te = TestEnv::new();
    let dynamic = stdout(
        te.cmd(dir.path())
            .args(["completions", "bash", "--print"])
            .assert()
            .success(),
    );
    assert!(dynamic.contains("COMPLETE=\"bash\""), "{dynamic}");
    let fixed = stdout(
        te.cmd(dir.path())
            .args(["completions", "bash", "--print", "--static"])
            .assert()
            .success(),
    );
    assert!(!fixed.contains("COMPLETE="), "{fixed}");
    assert!(fixed.contains("_rosup()"), "{fixed}");
}

// ── implicit package scope ────────────────────────────────────────────────────

fn colcon_build_args(te: &TestEnv) -> Vec<String> {
    let calls = te.colcon_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    calls[0].args.clone()
}

#[test]
fn build_in_member_dir_scopes_to_member() {
    let ws = list_ws();
    let te = TestEnv::new();
    te.cmd(&ws.path().join("src/cpp_pkg/launch"))
        .args(["build", "--no-resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "Scope: cpp_pkg (current directory",
        ));
    let args = colcon_build_args(&te);
    let i = args.iter().position(|a| a == "--packages-select").unwrap();
    assert_eq!(args[i + 1], "cpp_pkg");
}

#[test]
fn build_workspace_flag_overrides_member_dir() {
    let ws = list_ws();
    let te = TestEnv::new();
    te.cmd(&ws.path().join("src/cpp_pkg"))
        .args(["build", "--no-resolve", "--workspace"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Scope: workspace"));
    let args = colcon_build_args(&te);
    assert!(!args.iter().any(|a| a == "--packages-select"), "{args:?}");
}

#[test]
fn build_explicit_package_wins_over_member_dir() {
    let ws = list_ws();
    let te = TestEnv::new();
    te.cmd(&ws.path().join("src/cpp_pkg"))
        .args(["build", "--no-resolve", "-p", "py_pkg"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Scope: py_pkg"));
    let args = colcon_build_args(&te);
    let i = args.iter().position(|a| a == "--packages-select").unwrap();
    assert_eq!(args[i + 1], "py_pkg");
}

#[test]
fn build_at_root_is_whole_workspace() {
    let ws = list_ws();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--no-resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Scope: workspace"));
    let args = colcon_build_args(&te);
    assert!(!args.iter().any(|a| a == "--packages-select"), "{args:?}");
}

#[test]
fn test_in_member_dir_scopes_to_member() {
    let ws = list_ws();
    std::fs::create_dir_all(ws.path().join("install")).unwrap();
    let te = TestEnv::new();
    te.cmd(&ws.path().join("src/py_pkg"))
        .args(["test", "--no-resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains("Scope: py_pkg"));
    let calls = te.colcon_calls();
    let test = calls.iter().find(|c| c.args[0] == "test").unwrap();
    assert_eq!(
        test.args[1..],
        [
            "--return-code-on-test-failure",
            "--packages-select",
            "py_pkg"
        ]
    );
}

// ── clean ─────────────────────────────────────────────────────────────────────

#[test]
fn clean_with_nothing_says_so() {
    let proj = PackageProject::new("my_pkg");
    let te = TestEnv::new();
    te.cmd(proj.root())
        .arg("clean")
        .assert()
        .success()
        .stdout("Nothing to clean.\n");

    let proj = PackageProject::new("my_pkg").with_artifacts();
    te.cmd(proj.root())
        .arg("clean")
        .assert()
        .success()
        .stdout(predicate::str::contains("Nothing to clean.").not());
}

/// `$ROS_DISTRO` conditions are evaluated against the project's distro,
/// whatever distro the shell has.
#[test]
fn tree_evaluates_ros_distro_conditions() {
    let dir = TempDir::new().unwrap();
    copy_dir(&core_fixture("workspaces/conditional_pkg"), dir.path());
    let te = TestEnv::new().with_cache();
    let out = stdout(
        te.cmd(dir.path())
            .env("ROS_DISTRO", "jazzy")
            .env("FAKE_ROSDEP_PACKAGES", "rclcpp,humble_only_pkg")
            .arg("tree")
            .assert()
            .success(),
    );
    assert!(out.contains("humble_only_pkg"), "{out}");
    assert!(!out.contains("jazzy_only_pkg"), "{out}");
    assert!(!out.contains("roscpp"), "{out}");
}

// ── check ─────────────────────────────────────────────────────────────────────

/// Packages named in launch, xacro and URDF files that will not be there
/// are reported with where they are referenced (#10).
#[test]
fn check_reports_packages_missing_at_launch() {
    let te = TestEnv::new();
    let dir = TempDir::new().unwrap();
    copy_dir(
        &core_fixture("workspaces/launch_refs"),
        &dir.path().join("src"),
    );
    // lidar_driver is a workspace member: available.
    let driver = dir.path().join("src/lidar_driver");
    std::fs::create_dir_all(&driver).unwrap();
    rosup_tests::project::write_package_xml(&driver, "lidar_driver", &[]);
    std::fs::write(
        dir.path().join("rosup.toml"),
        "[workspace]\n\n[resolve]\nros-distro = \"humble\"\n",
    )
    .unwrap();
    let out = te
        .cmd(dir.path())
        .args(["check"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("imu_description")
            && stderr.contains("referenced by my_launch (urdf/vehicle.xacro:3)"),
        "{stderr}"
    );
    assert!(stderr.contains("path_smoother"), "{stderr}");
    assert!(!stderr.contains("  lidar_driver"), "{stderr}");
    assert!(!stderr.contains("test_only_pkg"), "{stderr}");
    assert!(stderr.contains("<exec_depend>"), "{stderr}");
    // Needed only when an argument turns that part on: a note, not an error.
    let (note, error) = stderr.split_once("error:").unwrap();
    assert!(note.contains("  sim_pkg "), "{stderr}");
    assert!(!error.contains("sim_pkg"), "{stderr}");
    // Example files are skipped wherever they are.
    assert!(!stderr.contains("example_file_pkg"), "{stderr}");
}

/// A workspace for `rosup check --launch`: `my_launch` (a member) and a
/// project on humble.
fn launch_ws() -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(
        &core_fixture("workspaces/launch_refs"),
        &dir.path().join("src"),
    );
    std::fs::write(
        dir.path().join("rosup.toml"),
        "[workspace]\n\n[resolve]\nros-distro = \"humble\"\n",
    )
    .unwrap();
    dir
}

/// `--launch` evaluates the launch with play_launch: missing packages come
/// from its report, a not-yet-built member is a note, and the launch
/// arguments are passed through (#10 follow-up).
#[test]
fn check_launch_reports_from_the_play_launch_report() {
    let te = TestEnv::new();
    let dir = launch_ws();
    let report = "version: 1\npartial: true\nunresolved_packages:\n\
        - package: planning_launch\n  referenced_by:\n  \
        - origin: {file: launch/planning.launch.xml, line: 3}\n    skipped: include\n\
        - package: my_launch\n  referenced_by:\n  \
        - origin: {file: launch/top.launch.xml, line: 2}\n    skipped: include\n";
    let out = te
        .cmd(dir.path())
        .env("FAKE_PLAY_LAUNCH_REPORT", report)
        .args([
            "check",
            "--launch",
            "my_launch",
            "planning.launch.xml",
            "use_sim:=true",
        ])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "planning_launch  referenced by launch/planning.launch.xml:3, include skipped"
        ),
        "{stderr}"
    );
    let (note, error) = stderr.split_once("error:").unwrap();
    assert!(
        note.contains("not built yet") && note.contains("my_launch"),
        "{stderr}"
    );
    assert!(!error.contains("my_launch "), "{stderr}");

    let call = te
        .log()
        .into_iter()
        .find(|i| i.tool == "play_launch")
        .expect("play_launch was run");
    assert_eq!(
        &call.args[..4],
        ["resolve", "--missing-packages", "collect", "-o"]
    );
    assert_eq!(
        &call.args[5..],
        ["my_launch", "planning.launch.xml", "use_sim:=true"]
    );
}

#[test]
fn check_launch_checks_node_packages_of_a_complete_tree() {
    let te = TestEnv::new();
    let dir = launch_ws();
    let model = "meta:\n  version: 7\nstructure:\n  scopes:\n    up/top.launch.xml:\n      package: up\n      \
                 file: top.launch.xml\n  nodes:\n    /a:\n      pkg: my_launch\n      exec: x\n    \
                 /b:\n      pkg: ghost_pkg\n      plugin: ghost::Node\n      container: /c\n      \
                 scope: up/top.launch.xml\n      origin: {file: x/top.launch.xml, line: 9}\n";
    te.cmd(dir.path())
        .env("FAKE_PLAY_LAUNCH_MODEL", model)
        .args(["check", "--launch", "my_launch", "planning.launch.xml"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "ghost_pkg  package of node /b, started by up/x/top.launch.xml:9",
        ))
        // `up` is not a workspace package: it cannot be edited here.
        .stderr(predicate::str::contains(
            "hint: up start nodes but are not in the workspace",
        ));

    let model =
        "meta:\n  version: 7\nstructure:\n  nodes:\n    /a:\n      pkg: my_launch\n      exec: x\n";
    te.cmd(dir.path())
        .env("FAKE_PLAY_LAUNCH_MODEL", model)
        .args(["check", "--launch", "my_launch", "planning.launch.xml"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Every package this launch needs is available (1 nodes)",
        ));
}

#[test]
fn check_launch_explains_an_old_play_launch_and_a_failure() {
    let te = TestEnv::new();
    let dir = launch_ws();
    te.cmd(dir.path())
        .env("FAKE_PLAY_LAUNCH_OLD", "1")
        .args(["check", "--launch", "my_launch", "planning.launch.xml"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "does not support --missing-packages collect",
        ));
    te.cmd(dir.path())
        .args(["check", "--launch", "my_launch", "planning.launch.xml"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "evaluating the launch tree failed",
        ))
        .stderr(predicate::str::contains("unexpected element"));
}

/// play_launch stops at a package missing inside `$(command xacro …)`:
/// rosup reports that package from xacro's error and says the rest was
/// not evaluated (AutoSDV's robot description).
#[test]
fn check_launch_reports_a_package_xacro_stopped_on() {
    let te = TestEnv::new();
    let dir = launch_ws();
    te.cmd(dir.path())
        .env("FAKE_PLAY_LAUNCH_STDERR_FILE", core_fixture("launch_eval/xacro_stderr.txt"))
        .args(["check", "--launch", "my_launch", "planning.launch.xml"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "imu_description  referenced by /ws/install/kit_description/share/kit_description/urdf/sensor_kit.xacro, in a $(command …) such as xacro",
        ))
        .stderr(predicate::str::contains("the evaluation stopped there"));
}

/// A newer play_launch (#406) writes a partial model at schema 8 instead of
/// the sidecar report: the same missing packages, read from `meta`.
#[test]
fn check_launch_reads_a_partial_model() {
    let te = TestEnv::new();
    let dir = launch_ws();
    te.cmd(dir.path())
        .env(
            "FAKE_PLAY_LAUNCH_PARTIAL_MODEL",
            std::fs::read_to_string(core_fixture("launch_eval/partial_model.yaml")).unwrap(),
        )
        .args(["check", "--launch", "my_launch", "planning.launch.xml"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "planning_launch      referenced by launch/bringup.launch.xml:4, include skipped",
        ))
        .stderr(predicate::str::contains(
            "2 package(s) this launch needs will not be there",
        ));
}
