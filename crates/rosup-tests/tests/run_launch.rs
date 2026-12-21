use predicates::prelude::PredicateBooleanExt;
use rosup_tests::{PackageProject, TestEnv, assert_args_contain};

fn env() -> TestEnv {
    TestEnv::new()
}

// ── rosup run ─────────────────────────────────────────────────────────────────

#[test]
fn run_invokes_ros2_run() {
    let proj = PackageProject::new("my_pkg").with_install_dir();
    let te = env();

    te.cmd(proj.root())
        .args(["run", "my_pkg", "my_node"])
        .assert()
        .success();

    let calls = te.ros2_calls();
    assert_eq!(calls.len(), 1);
    assert_args_contain(&calls[0], &["run", "my_pkg", "my_node"]);
}

#[test]
fn run_forwards_args_after_separator() {
    let proj = PackageProject::new("my_pkg").with_install_dir();
    let te = env();

    te.cmd(proj.root())
        .args([
            "run",
            "my_pkg",
            "my_node",
            "--",
            "--ros-args",
            "-p",
            "param:=value",
        ])
        .assert()
        .success();

    let calls = te.ros2_calls();
    assert_eq!(calls.len(), 1);
    assert_args_contain(
        &calls[0],
        &[
            "run",
            "my_pkg",
            "my_node",
            "--ros-args",
            "-p",
            "param:=value",
        ],
    );
}

#[test]
fn run_fails_without_install_dir() {
    let proj = PackageProject::new("my_pkg");
    let te = env();

    te.cmd(proj.root())
        .args(["run", "my_pkg", "my_node"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("rosup build"));
}

#[test]
fn run_propagates_exit_code() {
    let proj = PackageProject::new("my_pkg").with_install_dir();
    let te = env();

    te.cmd(proj.root())
        .env("FAKE_ROS2_EXIT", "42")
        .args(["run", "my_pkg", "my_node"])
        .assert()
        .code(42)
        .stderr(predicates::str::contains("rror").not());
}

/// `ros2 run` syntax works as it is: no `--` needed before node arguments.
#[test]
fn run_and_launch_arguments_need_no_separator() {
    let proj = PackageProject::new("my_pkg").with_install_dir();
    let te = env();
    te.cmd(proj.root())
        .args(["run", "my_pkg", "my_node", "--ros-args", "-r", "a:=b"])
        .assert()
        .success();
    te.cmd(proj.root())
        .args(["launch", "my_pkg", "launch.py", "--show-args"])
        .assert()
        .success();
    let calls = te.ros2_calls();
    let has = |args: &[&str]| calls.iter().any(|c| c.args == args);
    assert!(has(&[
        "run",
        "my_pkg",
        "my_node",
        "--ros-args",
        "-r",
        "a:=b"
    ]));
    assert!(has(&["launch", "my_pkg", "launch.py", "--show-args"]));
}

#[test]
fn shell_command_runs_in_the_environment() {
    let proj = PackageProject::new("my_pkg").with_install_dir();
    let te = env();
    te.cmd(proj.root())
        .env("SHELL", "/bin/sh")
        .args(["shell", "-c", "echo in:$ROSUP_SHELL; exit 7"])
        .assert()
        .code(7)
        .stdout(predicates::str::contains("in:/"))
        .stderr("");
}

// ── rosup launch ──────────────────────────────────────────────────────────────

#[test]
fn launch_invokes_ros2_launch() {
    let proj = PackageProject::new("my_pkg").with_install_dir();
    let te = env();

    te.cmd(proj.root())
        .args(["launch", "my_pkg", "launch.py"])
        .assert()
        .success();

    let calls = te.ros2_calls();
    assert_eq!(calls.len(), 1);
    assert_args_contain(&calls[0], &["launch", "my_pkg", "launch.py"]);
}

#[test]
fn launch_forwards_args_after_separator() {
    let proj = PackageProject::new("my_pkg").with_install_dir();
    let te = env();

    te.cmd(proj.root())
        .args(["launch", "my_pkg", "launch.py", "--", "arg:=value"])
        .assert()
        .success();

    let calls = te.ros2_calls();
    assert_eq!(calls.len(), 1);
    assert_args_contain(&calls[0], &["launch", "my_pkg", "launch.py", "arg:=value"]);
}

#[test]
fn launch_fails_without_install_dir() {
    let proj = PackageProject::new("my_pkg");
    let te = env();

    te.cmd(proj.root())
        .args(["launch", "my_pkg", "launch.py"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("rosup build"));
}

#[test]
fn launch_propagates_exit_code() {
    let proj = PackageProject::new("my_pkg").with_install_dir();
    let te = env();

    te.cmd(proj.root())
        .env("FAKE_ROS2_EXIT", "1")
        .args(["launch", "my_pkg", "launch.py"])
        .assert()
        .failure();
}
