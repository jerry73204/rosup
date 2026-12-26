//! The layered project environment, `rosup env`, and `rosup shell`
//! (Phase 4.3–4.5).

use predicates::prelude::*;
use rosup_tests::project::{core_fixture, write_package_xml, write_rosup_toml};
use rosup_tests::{TestEnv, copy_dir};
use tempfile::TempDir;

fn project(resolve: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", &[]);
    write_rosup_toml(
        dir.path(),
        &format!("[package]\nname = \"my_pkg\"\n\n[resolve]\n{resolve}"),
    );
    dir
}

fn env_output(te: &TestEnv, proj: &TempDir, extra: &[(&str, &str)]) -> String {
    let out = te
        .cmd(proj.path())
        .envs(extra.iter().copied())
        .args(["env"])
        .assert()
        .success();
    String::from_utf8(out.get_output().stdout.clone()).unwrap()
}

#[test]
fn env_activates_base_distro_and_workspace_install() {
    let te = TestEnv::new();
    let proj = project("ros-distro = \"humble\"\n");
    let install = proj.path().join("install");
    copy_dir(&core_fixture("ros_prefix/colcon_isolated"), &install);

    let out = env_output(&te, &proj, &[]);
    let base = te.distro_root().join("humble");
    let i = install.display();
    assert!(out.contains("export ROS_DISTRO='humble';"), "{out}");
    assert!(
        out.contains(&format!(
            "export AMENT_PREFIX_PATH='{i}/pkg_b:{i}/pkg_a:{}';",
            base.display()
        )),
        "{out}"
    );
    assert!(out.contains(&format!("export COLCON_PREFIX_PATH='{i}';")));
}

#[test]
fn env_replaces_a_sourced_foreign_distro() {
    let te = TestEnv::new();
    let proj = project("ros-distro = \"humble\"\n");
    let path = format!("/opt/ros/jazzy/bin:{}", std::env::var("PATH").unwrap());
    let out = env_output(
        &te,
        &proj,
        &[
            ("ROS_DISTRO", "jazzy"),
            ("AMENT_PREFIX_PATH", "/opt/ros/jazzy"),
            ("PATH", &path),
        ],
    );
    assert!(out.contains("export ROS_DISTRO='humble';"));
    let path_line = out
        .lines()
        .find(|l| l.starts_with("export PATH="))
        .expect("PATH changes");
    assert!(!path_line.contains("jazzy"), "{path_line}");
}

#[test]
fn inherit_env_refuses_a_different_sourced_distro() {
    let te = TestEnv::new();
    let proj = project("ros-distro = \"humble\"\n");
    te.cmd(proj.path())
        .env("ROS_DISTRO", "jazzy")
        .args(["env", "--inherit-env"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "the shell has ROS jazzy sourced, but this project uses humble",
        ));
}

#[test]
fn missing_distro_is_an_error_with_install_hint() {
    let te = TestEnv::new();
    let proj = project("ros-distro = \"kilted\"\n");
    te.cmd(proj.path())
        .args(["build"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("ROS 2 kilted not found"))
        .stderr(predicate::str::contains("rosup distro install kilted"));
    assert!(te.colcon_calls().is_empty());
}

#[test]
fn distro_prefix_overrides_the_default_location() {
    let te = TestEnv::new();
    let custom = TempDir::new().unwrap();
    rosup_tests::write_fake_distro(custom.path(), "kilted");
    let proj = project(&format!(
        "ros-distro = \"kilted\"\ndistro-prefix = \"{}\"\n",
        custom.path().display()
    ));
    let out = env_output(&te, &proj, &[]);
    assert!(out.contains("export ROS_DISTRO='kilted';"));
}

#[test]
fn env_fish_syntax_splits_path_lists() {
    let te = TestEnv::new();
    let proj = project("ros-distro = \"humble\"\n");
    let out = te
        .cmd(proj.path())
        .args(["env", "--shell", "fish"])
        .assert()
        .success();
    let out = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert!(out.contains("set -gx ROS_DISTRO 'humble';"), "{out}");
    let base = te.distro_root().join("humble");
    assert!(out.contains(&format!("set -gx AMENT_PREFIX_PATH '{}';", base.display())));
}

#[test]
fn shell_runs_with_project_environment() {
    let te = TestEnv::new();
    let proj = project("ros-distro = \"humble\"\n");
    te.cmd(proj.path())
        .env("SHELL", "sh")
        .args(["shell"])
        .write_stdin("echo \"distro=$ROS_DISTRO\"\nexit 3\n")
        .assert()
        .code(3)
        .stdout(predicate::str::contains("distro=humble"));
}

#[test]
fn overlay_environment_is_cached() {
    let te = TestEnv::new();
    let overlay = TempDir::new().unwrap();
    // Outside the overlay: writing into it would change its mtime.
    let counter_dir = TempDir::new().unwrap();
    let counter = counter_dir.path().join("sourced");
    std::fs::write(
        overlay.path().join("setup.bash"),
        "echo x >> \"$OVERLAY_COUNTER\"\nexport MY_OVERLAY=on\n",
    )
    .unwrap();
    let proj = project(&format!(
        "ros-distro = \"humble\"\noverlays = [\"{}\"]\n",
        overlay.path().display()
    ));
    let counter_env = counter.display().to_string();
    for _ in 0..2 {
        let out = env_output(&te, &proj, &[("OVERLAY_COUNTER", &counter_env)]);
        assert!(out.contains("export MY_OVERLAY='on';"));
    }
    assert_eq!(std::fs::read_to_string(&counter).unwrap(), "x\n");

    // Rebuilding the overlay (new setup.bash) invalidates the cache.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(
        overlay.path().join("setup.bash"),
        "echo x >> \"$OVERLAY_COUNTER\"\nexport MY_OVERLAY=again\n",
    )
    .unwrap();
    let out = env_output(&te, &proj, &[("OVERLAY_COUNTER", &counter_env)]);
    assert!(out.contains("export MY_OVERLAY='again';"));
}

#[test]
fn overlay_that_prints_does_not_break_the_environment() {
    // Autoware's setup.bash echoes "Autoware <v> environment loaded." (#3).
    let te = TestEnv::new();
    let overlay = tempfile::TempDir::new().unwrap();
    std::fs::write(
        overlay.path().join("setup.bash"),
        "echo \"Overlay 1.0 environment loaded.\"\nexport MY_OVERLAY=on\n",
    )
    .unwrap();
    let proj = project(&format!(
        "ros-distro = \"humble\"\noverlays = [\"{}\"]\n",
        overlay.path().display()
    ));
    let out = env_output(&te, &proj, &[("SHELL", "/bin/zsh")]);
    assert!(out.contains("export MY_OVERLAY='on';"), "{out}");
    assert!(!out.contains("loaded"), "{out}");
    assert!(!out.contains("unset SHELL"), "{out}");
    for line in out.lines() {
        assert!(
            line.starts_with("export ") && line.contains("='") || line.starts_with("unset "),
            "{line}"
        );
    }
}
