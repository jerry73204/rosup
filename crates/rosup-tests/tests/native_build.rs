//! The native build engine (Phase 3.5) driven end to end through the
//! `rosup-task-echo` subprocess plugin (Phase 3.4), so no CMake is needed.

use std::path::Path;

use predicates::prelude::*;
use rosup_tests::project::core_fixture;
use rosup_tests::{TestEnv, copy_dir, echo_task_runs};
use tempfile::TempDir;

fn workspace() -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(&core_fixture("workspaces/native_echo_ws"), dir.path());
    dir
}

fn built(te: &TestEnv) -> Vec<String> {
    echo_task_runs(te.log.path())
        .into_iter()
        .filter(|(verb, _)| verb == "build")
        .map(|(_, req)| req["package"].as_str().unwrap().to_owned())
        .collect()
}

fn position(list: &[String], name: &str) -> usize {
    list.iter().position(|n| n == name).unwrap()
}

fn clear_log(te: &TestEnv) {
    for e in std::fs::read_dir(te.log.path()).unwrap() {
        std::fs::remove_file(e.unwrap().path()).unwrap();
    }
}

#[test]
fn native_build_follows_dependency_order() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains("4 package(s) built"));

    assert!(te.colcon_calls().is_empty(), "colcon not used");
    let order = built(&te);
    assert_eq!(order.len(), 4);
    assert!(position(&order, "a") < position(&order, "b"));
    assert!(position(&order, "b") < position(&order, "c"));

    let runs = echo_task_runs(te.log.path());
    let b = runs
        .iter()
        .find(|(_, r)| r["package"] == "b")
        .map(|(_, r)| r)
        .unwrap();
    let root = ws.path().display().to_string();
    assert_eq!(b["install_base"], format!("{root}/install/b"));
    assert_eq!(b["dependency_prefixes"][0], format!("{root}/install/a"));
    assert_eq!(b["build_type"], "echo");

    let install = ws.path().join("install");
    assert!(install.join("setup.bash").exists());
    assert_eq!(
        std::fs::read_to_string(install.join(".colcon_install_layout")).unwrap(),
        "isolated\n"
    );
    assert!(
        install.join("b/share/b/package.dsv").exists(),
        "colcon layer"
    );
    assert!(ws.path().join("build/COLCON_IGNORE").exists());
}

#[test]
fn second_build_is_up_to_date_and_changes_rebuild_downstream() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve"])
        .assert()
        .success();
    clear_log(&te);

    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains("4 up to date"));
    assert!(built(&te).is_empty());

    // Changing b rebuilds b and its dependent c only.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(ws.path().join("src/b/main.txt"), "changed").unwrap();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve"])
        .assert()
        .success();
    let mut rebuilt = built(&te);
    rebuilt.sort();
    assert_eq!(rebuilt, ["b", "c"]);
}

#[test]
fn package_selection() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve", "-p", "c", "--deps"])
        .assert()
        .success();
    let mut b = built(&te);
    b.sort();
    assert_eq!(b, ["a", "b", "c"]);

    clear_log(&te);
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve", "-p", "d"])
        .assert()
        .success();
    assert_eq!(built(&te), ["d"]);
}

#[test]
fn failure_stops_or_skips_downstream() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .env("FAKE_TASK_FAIL", "b")
        .args(["build", "--native", "--no-resolve", "-j", "1"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("1 package(s) failed"));
    assert!(!built(&te).contains(&"c".to_owned()));

    // Start over, so nothing is up to date from the first run.
    clear_log(&te);
    for dir in ["build", "install", "log"] {
        let _ = std::fs::remove_dir_all(ws.path().join(dir));
    }
    te.cmd(ws.path())
        .env("FAKE_TASK_FAIL", "b")
        .args(["build", "--native", "--no-resolve", "--continue-on-error"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("1 skipped"));
    let b = built(&te);
    assert!(b.contains(&"d".to_owned()));
    assert!(!b.contains(&"c".to_owned()));
}

#[test]
fn merge_install_uses_one_prefix() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve", "--merge-install"])
        .assert()
        .success();
    let root = ws.path().display().to_string();
    for (_, req) in echo_task_runs(te.log.path()) {
        assert_eq!(req["install_base"], format!("{root}/install"));
    }
    assert_eq!(
        std::fs::read_to_string(ws.path().join("install/.colcon_install_layout")).unwrap(),
        "merged\n"
    );
}

#[test]
fn native_test_runs_the_plugin_test_verb() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["test", "--native", "--no-resolve", "-p", "a"])
        .assert()
        .success();
    let runs = echo_task_runs(te.log.path());
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].0, "test");
}

#[test]
fn engine_from_rosup_toml_and_colcon_override() {
    let ws = workspace();
    std::fs::write(
        ws.path().join("rosup.toml"),
        "[workspace]\n\n[build]\nengine = \"native\"\nprofile-dirs = true\n",
    )
    .unwrap();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--no-resolve"])
        .assert()
        .success();
    assert_eq!(built(&te).len(), 4);
    assert!(Path::new(&ws.path().join("install/dev/a/share/a/echo_built")).exists());
    assert!(ws.path().join("install/setup.bash").exists(), "forwarder");

    te.cmd(ws.path())
        .args(["build", "--no-resolve", "--colcon"])
        .assert()
        .success();
    assert_eq!(te.colcon_calls().len(), 1);
}

#[test]
fn unknown_build_type_is_a_clear_error() {
    let ws = workspace();
    let xml = std::fs::read_to_string(ws.path().join("src/d/package.xml")).unwrap();
    std::fs::write(
        ws.path().join("src/d/package.xml"),
        xml.replace(
            "<build_type>echo</build_type>",
            "<build_type>zig</build_type>",
        ),
    )
    .unwrap();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve", "-p", "d"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no `rosup-task-zig` on PATH"));
}
