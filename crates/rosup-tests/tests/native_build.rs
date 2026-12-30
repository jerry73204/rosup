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
    assert!(
        runs.iter().all(|(_, r)| r["outputs_ignored"] == true),
        "build and install are marked before the first package builds"
    );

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
        .failure()
        .stderr(predicate::str::contains(
            "not built: run `rosup build -p a` first",
        ));
    assert!(echo_task_runs(te.log.path()).is_empty());

    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve", "-p", "a"])
        .assert()
        .success();
    clear_log(&te);
    te.cmd(ws.path())
        .args(["test", "--native", "--no-resolve", "-p", "a"])
        .assert()
        .success();
    let runs = echo_task_runs(te.log.path());
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].0, "test");
}

/// Without a profile flag, `test` uses the last profile built, like `run`.
#[test]
fn test_uses_the_last_built_profile() {
    let ws = workspace();
    std::fs::write(
        ws.path().join("rosup.toml"),
        "[workspace]\n\n[build]\nprofile-dirs = true\n",
    )
    .unwrap();
    let te = TestEnv::new();
    let run = |args: &[&str]| {
        te.cmd(ws.path())
            .args(args)
            .args(["--native", "--no-resolve", "-p", "a"])
            .assert()
    };
    run(&["build", "--release"]).success();
    clear_log(&te);
    run(&["test"]).success();
    let runs = echo_task_runs(te.log.path());
    let base = runs[0].1["build_base"].as_str().unwrap();
    assert!(base.ends_with("build/release/a"), "{base}");
    run(&["test", "--debug"])
        .failure()
        .stderr(predicate::str::contains("not built for profile dev"));
}

/// Command output goes to colcon-style logs; a failure shows its end and
/// the summary names what was not built.
#[test]
fn package_output_is_logged_and_shown_on_failure() {
    let ws = workspace();
    let te = TestEnv::new();
    let failing = |extra: &[&str]| {
        te.cmd(ws.path())
            .env("FAKE_TASK_FAIL", "b")
            .args(["build", "--native", "--no-resolve", "-j", "1"])
            .args(extra)
            .assert()
            .failure()
    };
    failing(&[])
        .stderr(predicate::str::contains("--- output: b"))
        .stderr(predicate::str::contains("failing b on request"))
        .stderr(predicate::str::contains("failed: b"))
        .stderr(predicate::str::contains("not started after the failure"));
    let log = ws.path().join("log/latest_build/b/stdout_stderr.log");
    let text = std::fs::read_to_string(log).unwrap();
    assert!(text.contains("failing b on request"), "{text}");
    assert!(ws.path().join("log/COLCON_IGNORE").exists());

    failing(&["--continue-on-error"])
        .stderr(predicate::str::contains("skipped, a dependency failed: c"));
}

/// After a partial build the install forwarders are written, so the
/// packages that built are usable (#4).
#[test]
fn partial_build_writes_the_forwarders() {
    let ws = workspace();
    std::fs::write(
        ws.path().join("rosup.toml"),
        "[workspace]\n\n[build]\nengine = \"native\"\nprofile-dirs = true\n",
    )
    .unwrap();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .env("FAKE_TASK_FAIL", "b")
        .args(["build", "--no-resolve", "--release", "--continue-on-error"])
        .assert()
        .failure();
    assert!(
        ws.path()
            .join("install/release/a/share/a/echo_built")
            .exists()
    );
    assert!(ws.path().join("install/setup.bash").exists(), "forwarder");
    let env = te
        .cmd(ws.path())
        .args(["env"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let env = String::from_utf8(env).unwrap();
    assert!(env.contains("install/release';"), "{env}");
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

fn with_build_type(ws: &Path, pkg: &str, build_type: &str) {
    let path = ws.join("src").join(pkg).join("package.xml");
    let xml = std::fs::read_to_string(&path).unwrap();
    std::fs::write(
        &path,
        xml.replace(
            "<build_type>echo</build_type>",
            &format!("<build_type>{build_type}</build_type>"),
        ),
    )
    .unwrap();
}

#[test]
fn unknown_build_type_falls_back_to_colcon() {
    let ws = workspace();
    with_build_type(ws.path(), "d", "zig");
    let te = TestEnv::new();
    te.cmd(ws.path())
        .env("FAKE_COLCON_CREATE_ARTIFACTS", "1")
        .args(["build", "--native", "--no-resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains("4 package(s) built"));

    let calls = te.colcon_calls();
    assert_eq!(calls.len(), 1, "only the zig package goes to colcon");
    let root = ws.path().display().to_string();
    rosup_tests::assert_args_contain(
        &calls[0],
        &[
            "build",
            "--packages-select",
            "d",
            "--install-base",
            &format!("{root}/install"),
        ],
    );
    assert!(!calls[0].args.contains(&"--merge-install".to_owned()));
    assert!(ws.path().join("install/d/share/d").is_dir());
    assert_eq!(built(&te).len(), 3, "the echo packages stay native");
}

#[test]
fn colcon_fallback_that_installs_nothing_is_an_error() {
    let ws = workspace();
    with_build_type(ws.path(), "d", "zig");
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve", "-p", "d"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "colcon fallback for build type `zig` did not install `d`",
        ));
}

#[test]
fn native_is_the_default_engine() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .env_remove("ROSUP_BUILD_ENGINE")
        .args(["build", "--no-resolve"])
        .assert()
        .success();
    assert_eq!(built(&te).len(), 4);
    assert!(te.colcon_calls().is_empty());

    te.cmd(ws.path())
        .env("ROSUP_BUILD_ENGINE", "colcon")
        .args(["build", "--no-resolve"])
        .assert()
        .success();
    assert_eq!(te.colcon_calls().len(), 1, "ROSUP_BUILD_ENGINE=colcon");
}

/// Replacing an overlay changes what the packages build against: they are
/// rebuilt, not reported up to date (#6). With colcon, the stale
/// `CMakeCache.txt` files are removed so every package configures again.
#[test]
fn changed_dependency_environment_rebuilds() {
    let ws = workspace();
    let overlay = TempDir::new().unwrap();
    std::fs::write(
        overlay.path().join("setup.bash"),
        format!("export AMENT_PREFIX_PATH={}\n", overlay.path().display()),
    )
    .unwrap();
    let te = TestEnv::new();
    let build = |extra: &[&str]| {
        te.cmd(ws.path())
            .args(["build", "--no-resolve"])
            .args(extra)
            .assert()
            .success();
    };
    build(&["--native"]);
    let first = built(&te).len();
    build(&["--native"]);
    assert_eq!(built(&te).len(), first, "up to date");

    std::fs::write(
        ws.path().join("rosup.toml"),
        format!(
            "[workspace]\n\n[resolve]\noverlays = [\"{}\"]\n",
            overlay.path().display()
        ),
    )
    .unwrap();
    build(&["--native"]);
    assert_eq!(built(&te).len(), 2 * first, "rebuilt after the change");

    // colcon: a cache configured in the old environment is removed.
    build(&["--colcon"]);
    let cache = ws.path().join("build/a/CMakeCache.txt");
    std::fs::write(&cache, "a_DIR:PATH=/old/share/a/cmake\n").unwrap();
    build(&["--colcon"]);
    assert!(cache.exists(), "same environment: kept");
    std::fs::write(ws.path().join("rosup.toml"), "[workspace]\n").unwrap();
    build(&["--colcon"]);
    assert!(!cache.exists(), "environment changed: removed");
}

/// The same stderr from every package (a user-site Python warning, say) is
/// shown once; later packages refer to the first (#11).
#[test]
fn identical_stderr_is_shown_once() {
    let ws = workspace();
    let te = TestEnv::new();
    let out = te
        .cmd(ws.path())
        .env("FAKE_TASK_STDERR", "ERROR: setuptools-scm noise")
        .args(["build", "--native", "--no-resolve", "-j", "1"])
        .assert()
        .success()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        stderr.matches("ERROR: setuptools-scm noise").count(),
        1,
        "{stderr}"
    );
    assert_eq!(stderr.matches("'s\n").count(), 3, "{stderr}");
}

/// A failing test does not skip the tests of its dependents: tests do not
/// depend on each other's results (velodyne, real-world check F3).
#[test]
fn a_failing_test_does_not_skip_dependents_tests() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve"])
        .assert()
        .success();
    clear_log(&te);
    te.cmd(ws.path())
        .env("FAKE_TASK_FAIL", "b")
        .args(["test", "--native", "--no-resolve", "--continue-on-error"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("a dependency failed").not());
    let tested: Vec<String> = echo_task_runs(te.log.path())
        .into_iter()
        .filter(|(verb, _)| verb == "test")
        .map(|(_, req)| req["package"].as_str().unwrap().to_owned())
        .collect();
    assert!(tested.contains(&"c".to_owned()), "{tested:?}");
}

/// A package removed from the workspace keeps its install tree, which
/// still shadows an installed copy at run time: the build says so and how
/// to remove it (vision_opencv moved out, real-world check C2).
#[test]
fn a_leftover_install_of_a_removed_member_is_reported() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve"])
        .assert()
        .success();
    let elsewhere = TempDir::new().unwrap();
    copy_dir(&ws.path().join("src/d"), &elsewhere.path().join("d"));
    std::fs::remove_dir_all(ws.path().join("src/d")).unwrap();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains("no longer in the workspace: d."))
        .stderr(predicate::str::contains("rosup clean -p d"));
}

/// The compiler job count does not change what is built: a different
/// `--compile-jobs` leaves packages up to date (MoveIt's 14-minute
/// dependency build, real-world check A2).
#[test]
fn compile_jobs_do_not_rebuild() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve"])
        .assert()
        .success();
    clear_log(&te);
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve", "--compile-jobs", "3"])
        .assert()
        .success();
    assert!(built(&te).is_empty(), "{:?}", built(&te));
}

/// `--retest-until-pass N` runs a failing package's tests up to N more
/// times with the native engine (real-world check A4).
#[test]
fn native_test_retests_until_pass() {
    let ws = workspace();
    let te = TestEnv::new();
    te.cmd(ws.path())
        .args(["build", "--native", "--no-resolve", "-p", "a"])
        .assert()
        .success();
    clear_log(&te);
    te.cmd(ws.path())
        .env("FAKE_TASK_FAIL", "a")
        .args([
            "test",
            "--native",
            "--no-resolve",
            "-p",
            "a",
            "--retest-until-pass",
            "2",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("attempt 3 of 3"));
    let tests = echo_task_runs(te.log.path())
        .into_iter()
        .filter(|(verb, _)| verb == "test")
        .count();
    assert_eq!(tests, 3);
}
