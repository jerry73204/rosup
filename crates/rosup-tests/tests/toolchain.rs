//! `rosup distro`, `rosup publish`, `rosup package`, and `[resolve]
//! rosdep-sources` (Phase 6).

use std::fs;
use std::path::{Path, PathBuf};

use predicates::prelude::*;
use rosup_tests::{PackageProject, TestEnv, WorkspaceProject};

fn core_fixture(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rosup-core/tests/fixtures")
        .join(rel)
}

/// A TestEnv whose rosdistro index is the trimmed fixture, with rosdep
/// initialised and updated (colcon and rosdep are shims on PATH).
fn index_env() -> (TestEnv, String) {
    let (env, index) = fresh_env();
    rosdep_ready(&env);
    (env, index)
}

/// Like [`index_env`], but rosdep has never been initialised or updated.
fn fresh_env() -> (TestEnv, String) {
    let env = TestEnv::new().with_cache();
    let index = core_fixture("distro/index-v4.yaml").display().to_string();
    (env, index)
}

/// What `sudo rosdep init` and `rosdep update` leave behind.
fn rosdep_ready(env: &TestEnv) {
    let lists = env.home.path().join("rosdep-sources.list.d");
    fs::create_dir_all(&lists).unwrap();
    fs::write(lists.join("20-default.list"), "").unwrap();
    let cache = env.home.path().join(".ros/rosdep");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("sources.cache"), "").unwrap();
}

/// A PATH holding the shims rosup's distro install calls, but no colcon:
/// a host where the development tools are missing.
fn path_without_colcon(dir: &Path) -> PathBuf {
    let bin = dir.join("bin-no-colcon");
    fs::create_dir_all(&bin).unwrap();
    let shims = rosup_tests::shims::shim_dir();
    for tool in ["sudo", "apt-cache", "dpkg-query", "rosdep"] {
        std::os::unix::fs::symlink(shims.join(tool), bin.join(tool)).unwrap();
    }
    bin
}

#[test]
fn distro_list_shows_status_install_state_and_default() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    env.cmd(dir.path())
        .args(["distro", "default", "jazzy"])
        .assert()
        .success();
    let out = env
        .cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .args(["distro", "list"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    let line = |name: &str| {
        out.lines()
            .find(|l| l[2..].starts_with(name))
            .unwrap_or_else(|| panic!("{name} missing in:\n{out}"))
            .to_owned()
    };
    assert!(line("foxy").contains("end-of-life"), "{out}");
    // The fake distro root holds humble, jazzy, rolling.
    assert!(line("humble").contains("installed"), "{out}");
    assert!(!line("foxy").contains("installed"), "{out}");
    assert!(line("jazzy").starts_with('*'), "{out}");
}

#[test]
fn distro_default_is_used_by_init() {
    let env = TestEnv::new();
    let dir = tempfile::TempDir::new().unwrap();
    env.cmd(dir.path())
        .args(["distro", "default", "jazzy"])
        .assert()
        .success();
    env.cmd(dir.path())
        .args(["distro", "default"])
        .assert()
        .success()
        .stdout("jazzy\n");
    fs::write(
        dir.path().join("package.xml"),
        fs::read_to_string(core_fixture("release/pkg/package.xml")).unwrap(),
    )
    .unwrap();
    env.cmd(dir.path()).arg("init").assert().success();
    let toml = fs::read_to_string(dir.path().join("rosup.toml")).unwrap();
    assert!(toml.contains("ros-distro = \"jazzy\""), "{toml}");
}

#[test]
fn distro_install_apt_installs_the_base_package() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
        .env("FAKE_APT_CANDIDATE", "0.10.0-1jammy")
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .success();
    let sudo = env.sudo_calls();
    assert_eq!(sudo.len(), 1);
    assert_eq!(
        sudo[0].args,
        [
            "DEBIAN_FRONTEND=noninteractive",
            "apt-get",
            "install",
            "-y",
            "ros-humble-ros-base"
        ]
    );
}

/// Put a `ros2-apt-source` package for `codename` where the test serves it.
fn serve_apt_source(env: &TestEnv, codename: &str) -> PathBuf {
    let dir = env.apt_source_dir().join("1.1.0");
    fs::create_dir_all(&dir).unwrap();
    let deb = dir.join(format!("ros2-apt-source_1.1.0.{codename}_all.deb"));
    fs::write(&deb, "fake deb").unwrap();
    deb
}

#[test]
fn distro_install_sets_up_the_ros_apt_repository() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    serve_apt_source(&env, "jammy");
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
        .env("FAKE_APT_CANDIDATE_AFTER_UPDATE", "0.10.0-1jammy")
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("ros2-apt-source"));
    let sudo: Vec<Vec<String>> = env.sudo_calls().into_iter().map(|c| c.args).collect();
    assert_eq!(sudo.len(), 3, "{sudo:?}");
    assert_eq!(sudo[0][..2], ["dpkg", "-i"], "{sudo:?}");
    assert!(sudo[0][2].ends_with("ros2-apt-source.deb"), "{sudo:?}");
    assert_eq!(sudo[1], ["apt-get", "update"]);
    assert_eq!(sudo[2].last().unwrap(), "ros-humble-ros-base");
}

#[test]
fn distro_install_without_apt_source_for_the_release_changes_nothing() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    serve_apt_source(&env, "jammy");
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
        .env("ROSUP_HOST_PLATFORM", "ubuntu:lunar:amd64")
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "no ros2-apt-source for Ubuntu lunar",
        ))
        .stderr(predicate::str::contains("rep-2000"));
    assert!(env.sudo_calls().is_empty());
}

#[test]
fn distro_install_reports_a_distro_not_built_for_the_host() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
        .env("FAKE_DPKG_INSTALLED", "ros2-apt-source")
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not built for Ubuntu jammy amd64"))
        .stderr(predicate::str::contains("--archive"));
    let sudo: Vec<Vec<String>> = env.sudo_calls().into_iter().map(|c| c.args).collect();
    assert_eq!(sudo, [["apt-get", "update"]]);
}

#[test]
fn distro_install_explains_an_expired_legacy_repository() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    let list = env.apt_dir().join("sources.list.d/ros2.list");
    fs::create_dir_all(list.parent().unwrap()).unwrap();
    fs::write(
        &list,
        fs::read_to_string(core_fixture("distro/legacy-ros2.list")).unwrap(),
    )
    .unwrap();
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("expired"))
        .stderr(predicate::str::contains(format!(
            "sudo rm {}",
            list.display()
        )));
    assert!(env.sudo_calls().is_empty());
}

#[test]
fn distro_install_on_other_platforms_points_at_distro_prefix() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    for extra in [&[][..], &["--archive"][..]] {
        env.cmd(dir.path())
            .env("ROSDISTRO_INDEX_URL", &index)
            .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
            .env("ROSUP_HOST_PLATFORM", "arch::amd64")
            .args(["distro", "install", "humble", "--yes"])
            .args(extra)
            .assert()
            .failure()
            .stderr(predicate::str::contains("--source"))
            .stderr(predicate::str::contains("distro-prefix"));
    }
    assert!(env.sudo_calls().is_empty());
}

#[test]
fn distro_list_and_install_see_a_sourced_distro() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    let prefix = dir.path().join("foxy-src/install");
    fs::create_dir_all(prefix.join("share/ros_environment")).unwrap();
    fs::write(prefix.join("share/ros_environment/package.xml"), "").unwrap();
    let out = env
        .cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROS_DISTRO", "foxy")
        .env("AMENT_PREFIX_PATH", &prefix)
        .args(["distro", "list"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let out = String::from_utf8(out).unwrap();
    let foxy = out.lines().find(|l| l[2..].starts_with("foxy")).unwrap();
    assert!(
        foxy.contains(&format!("installed ({}, sourced)", prefix.display())),
        "{out}"
    );
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROS_DISTRO", "foxy")
        .env("AMENT_PREFIX_PATH", &prefix)
        .args(["distro", "install", "foxy", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("already installed"));
    assert!(env.sudo_calls().is_empty());
}

#[test]
fn distro_list_shows_the_projects_distro_prefix() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    fs::write(
        dir.path().join("package.xml"),
        fs::read_to_string(core_fixture("release/pkg/package.xml")).unwrap(),
    )
    .unwrap();
    env.cmd(dir.path())
        .args(["init", "--ros-distro", "foxy"])
        .assert()
        .success();
    let toml_path = dir.path().join("rosup.toml");
    let toml = fs::read_to_string(&toml_path).unwrap().replace(
        "ros-distro = \"foxy\"",
        "ros-distro = \"foxy\"\ndistro-prefix = \"ros/foxy\"",
    );
    fs::write(&toml_path, toml).unwrap();
    fs::create_dir_all(dir.path().join("ros/foxy")).unwrap();
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .args(["distro", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("distro-prefix)"));
}

#[test]
fn distro_install_rejects_unknown_distro() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .args(["distro", "install", "humbel", "--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not listed"));
}

/// A fake `ros2-linux` archive and a releases JSON pointing at it.
fn fake_archive(dir: &Path) -> PathBuf {
    let root = dir.join("ros2-linux");
    rosup_tests::write_fake_distro(&root, "humble");
    fs::write(root.join("setup.bash"), "# fake\n").unwrap();
    let tarball = dir.join("ros2-humble-20250721-linux-jammy-amd64.tar.bz2");
    let status = std::process::Command::new("tar")
        .arg("-cjf")
        .arg(&tarball)
        .arg("-C")
        .arg(dir)
        .arg("ros2-linux")
        .status()
        .unwrap();
    assert!(status.success());
    let releases = serde_json::json!([{
        "tag_name": "release-humble-20250721",
        "assets": [{
            "name": "ros2-humble-20250721-linux-jammy-amd64.tar.bz2",
            "browser_download_url": tarball.display().to_string(),
        }]
    }]);
    let json = dir.join("releases.json");
    fs::write(&json, releases.to_string()).unwrap();
    json
}

#[test]
fn distro_install_archive_unpacks_and_is_found_by_the_environment() {
    let (env, index) = index_env();
    let work = tempfile::TempDir::new().unwrap();
    let releases = fake_archive(work.path());
    let empty_root = work.path().join("no-opt-ros");
    let run = |args: &[&str]| {
        let mut cmd = env.cmd(work.path());
        cmd.env("ROSDISTRO_INDEX_URL", &index)
            .env("ROSUP_DISTRO_ROOT", &empty_root)
            .env("ROSUP_ARCHIVE_RELEASES_URL", &releases)
            .env("ROSUP_HOST_PLATFORM", "ubuntu:jammy:amd64")
            .args(args);
        cmd
    };
    run(&["distro", "install", "humble", "--archive"])
        .assert()
        .success()
        .stdout(predicate::str::contains("rosdep install"));
    let prefix = env.data_dir().join("distros/humble");
    assert!(prefix.join("setup.bash").is_file());
    // First install becomes the default.
    run(&["distro", "default"]).assert().stdout("humble\n");

    // A project on humble now finds the managed prefix.
    let proj = PackageProject::with_toml(
        "my_pkg",
        "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n",
    );
    let mut cmd = env.cmd(proj.root());
    cmd.env("ROSUP_DISTRO_ROOT", &empty_root)
        .args(["env"])
        .assert()
        .success()
        .stdout(predicate::str::contains(prefix.display().to_string()));

    run(&["distro", "remove", "humble"]).assert().success();
    assert!(!prefix.exists());
    run(&["distro", "default"])
        .assert()
        .stdout("No default distro set.\n");
}

#[test]
fn distro_install_archive_reports_missing_platform() {
    let (env, index) = index_env();
    let work = tempfile::TempDir::new().unwrap();
    let releases = fake_archive(work.path());
    env.cmd(work.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", work.path().join("none"))
        .env("ROSUP_ARCHIVE_RELEASES_URL", &releases)
        .env("ROSUP_HOST_PLATFORM", "ubuntu:noble:arm64")
        .args(["distro", "install", "humble", "--archive"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("jammy-amd64"));
}

#[test]
fn distro_remove_refuses_system_installs() {
    let env = TestEnv::new();
    let dir = tempfile::TempDir::new().unwrap();
    env.cmd(dir.path())
        .args(["distro", "remove", "humble"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("apt remove"));
    assert!(env.distro_root().join("humble").exists());
}

#[test]
fn eol_distro_warns() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    // Populate the index cache.
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .args(["distro", "list"])
        .assert()
        .success();
    rosup_tests::write_fake_distro(&env.distro_root().join("foxy"), "foxy");
    let proj = PackageProject::with_toml(
        "my_pkg",
        "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"foxy\"\n",
    );
    env.cmd(proj.root())
        .env("ROSDISTRO_INDEX_URL", &index)
        .args(["env"])
        .assert()
        .success()
        .stderr(predicate::str::contains("end-of-life"));
}

// ── rosdep-sources ──────────────────────────────────────────────────────────

#[test]
fn rosdep_sources_run_rosdep_with_private_source_path() {
    let env = TestEnv::new().with_cache();
    let proj = PackageProject::with_deps("my_pkg", &["private_dep"]);
    fs::write(
        proj.root().join("private.yaml"),
        "private_dep:\n  ubuntu: [libprivate-dev]\n",
    )
    .unwrap();
    let toml = "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n\
                rosdep-sources = [\"private.yaml\"]\n";
    fs::write(proj.root().join("rosup.toml"), toml).unwrap();
    env.cmd(proj.root())
        .args(["resolve", "--dry-run"])
        .assert()
        .success();

    let calls = env.rosdep_calls();
    let update = calls
        .iter()
        .find(|c| c.args.first().map(String::as_str) == Some("update"))
        .expect("rosdep update with the private sources");
    let source_path = PathBuf::from(&update.env["ROSDEP_SOURCE_PATH"]);
    let list = fs::read_to_string(source_path.join("10-rosup.list")).unwrap();
    assert!(
        list.contains(&format!(
            "yaml file://{}",
            proj.root().join("private.yaml").display()
        )),
        "{list}"
    );
    assert!(update.env["ROS_HOME"].starts_with(&env.cache_dir().display().to_string()));
    let resolve = calls
        .iter()
        .find(|c| c.args.first().map(String::as_str) == Some("resolve"))
        .expect("rosdep resolve");
    assert_eq!(
        resolve.env.get("ROSDEP_SOURCE_PATH"),
        update.env.get("ROSDEP_SOURCE_PATH")
    );

    // A second run with the same sources does not update again.
    env.cmd(proj.root())
        .args(["resolve", "--dry-run"])
        .assert()
        .success();
    let updates = env
        .rosdep_calls()
        .into_iter()
        .filter(|c| c.args.first().map(String::as_str) == Some("update"))
        .count();
    assert_eq!(updates, 1);
}

#[test]
fn without_rosdep_sources_rosdep_env_is_untouched() {
    let env = TestEnv::new().with_cache();
    let proj = PackageProject::with_deps("my_pkg", &["rclcpp"]);
    fs::write(
        proj.root().join("rosup.toml"),
        "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n",
    )
    .unwrap();
    env.cmd(proj.root())
        .args(["resolve", "--dry-run"])
        .assert()
        .success();
    assert!(
        env.rosdep_calls()
            .iter()
            .all(|c| !c.env.contains_key("ROSDEP_SOURCE_PATH"))
    );
}

// ── publish ─────────────────────────────────────────────────────────────────

fn release_project(version: &str, changelog: bool) -> PackageProject {
    let proj = PackageProject::with_toml(
        "solo_pkg",
        "[package]\nname = \"solo_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n",
    );
    let xml = fs::read_to_string(proj.root().join("package.xml"))
        .unwrap()
        .replace(
            "<version>0.0.0</version>",
            &format!("<version>{version}</version>"),
        );
    fs::write(proj.root().join("package.xml"), xml).unwrap();
    if changelog {
        fs::write(
            proj.root().join("CHANGELOG.rst"),
            format!("Changelog\n=========\n\n{version} (2026-12-01)\n------------------\n* x\n"),
        )
        .unwrap();
    }
    proj
}

#[test]
fn publish_preflight_rejects_unbumped_version() {
    let env = TestEnv::new().with_cache();
    // solo_pkg is released as 1.0.0-1 in the fixture cache.
    let proj = release_project("1.0.0", true);
    env.cmd(proj.root())
        .args(["publish", "--dry-run"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("not newer than released 1.0.0-1"));
    assert!(env.calls("bloom-release").is_empty());
}

#[test]
fn publish_preflight_requires_changelog_section() {
    let env = TestEnv::new().with_cache();
    let proj = release_project("1.1.0", false);
    env.cmd(proj.root())
        .args(["publish", "--dry-run"])
        .assert()
        .failure()
        .stdout(predicate::str::contains("no CHANGELOG.rst"));
}

#[test]
fn publish_runs_bloom_release_for_the_released_repo() {
    let env = TestEnv::new().with_cache();
    let proj = release_project("1.1.0", true);
    env.cmd(proj.root())
        .args(["publish", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "bloom-release --rosdistro humble --track humble solo_pkg",
        ));
    assert!(env.calls("bloom-release").is_empty());

    env.cmd(proj.root()).args(["publish"]).assert().success();
    let calls = env.calls("bloom-release");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].args,
        ["--rosdistro", "humble", "--track", "humble", "solo_pkg"]
    );
}

#[test]
fn publish_suggests_ros2_gbp_for_third_party_release_repos() {
    let env = TestEnv::new().with_cache();
    let proj = release_project("1.1.0", true);
    env.cmd(proj.root())
        .args(["publish", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("outside ros2-gbp").not());

    // The released repository moves to a third-party organisation.
    let cache = env.cache_dir().join("index/humble-cache.yaml");
    let text = fs::read_to_string(&cache).unwrap().replace(
        "https://github.com/ros2-gbp/solo_pkg-release.git",
        "https://github.com/acme/solo_pkg-release.git",
    );
    fs::write(&cache, text).unwrap();
    env.cmd(proj.root())
        .args(["publish", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "https://github.com/acme/solo_pkg-release.git is outside ros2-gbp",
        ));
}

#[test]
fn publish_of_unreleased_package_needs_repo() {
    let env = TestEnv::new().with_cache();
    let proj = PackageProject::with_toml(
        "brand_new",
        "[package]\nname = \"brand_new\"\n\n[resolve]\nros-distro = \"humble\"\n",
    );
    fs::write(
        proj.root().join("CHANGELOG.rst"),
        "0.0.0 (2026-12-01)\n------------------\n",
    )
    .unwrap();
    env.cmd(proj.root())
        .args(["publish", "--dry-run"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--repo"));
    env.cmd(proj.root())
        .args(["publish", "--repo", "brand_new", "--new-track"])
        .assert()
        .success();
    assert_eq!(
        env.calls("bloom-release")[0].args,
        [
            "--rosdistro",
            "humble",
            "--track",
            "humble",
            "--new-track",
            "brand_new"
        ]
    );
}

// ── package ─────────────────────────────────────────────────────────────────

#[test]
fn package_builds_debs_in_dependency_order() {
    let env = TestEnv::new();
    let ws = WorkspaceProject::new(&["pkg_a", "pkg_b"]);
    // pkg_a depends on pkg_b, so pkg_b is packaged first.
    let a = ws.root().join("src/pkg_a/package.xml");
    let xml = fs::read_to_string(&a)
        .unwrap()
        .replace("</description>", "</description>\n  <depend>pkg_b</depend>");
    fs::write(&a, xml).unwrap();
    let toml = fs::read_to_string(ws.root().join("rosup.toml")).unwrap()
        + "\n[resolve]\nros-distro = \"humble\"\n";
    fs::write(ws.root().join("rosup.toml"), toml).unwrap();

    env.cmd(ws.root())
        .args(["package"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Built 2 package(s)"));

    let out = ws.root().join("target/deb");
    assert!(out.join("ros-humble-pkg-a_0.0.0-0_amd64.deb").is_file());
    assert!(out.join("ros-humble-pkg-b_0.0.0-0_amd64.deb").is_file());
    assert!(!out.join("work").exists());
    // Sources are not touched: bloom runs on a copy.
    assert!(!ws.root().join("src/pkg_a/debian").exists());

    let generate = env.calls("bloom-generate");
    assert_eq!(generate.len(), 2);
    assert!(generate[0].cwd.as_ref().unwrap().ends_with("pkg_b"));
    assert_eq!(generate[0].args, ["rosdebian", "--ros-distro", "humble"]);
    assert_eq!(env.calls("dpkg-buildpackage")[0].args, ["-b", "-us", "-uc"]);
}

#[test]
fn package_selects_members() {
    let env = TestEnv::new();
    let ws = WorkspaceProject::new(&["pkg_a", "pkg_b"]);
    env.cmd(ws.root())
        .args(["package", "-p", "pkg_b", "--distro", "jazzy"])
        .assert()
        .success();
    assert!(
        ws.root()
            .join("target/deb/ros-jazzy-pkg-b_0.0.0-0_amd64.deb")
            .is_file()
    );
    assert_eq!(env.calls("bloom-generate").len(), 1);
    env.cmd(ws.root())
        .args(["package", "-p", "nope", "--distro", "jazzy"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not a workspace member"));
}

#[test]
fn distro_install_sets_up_tools_and_rosdep_once() {
    let (env, index) = fresh_env();
    let dir = tempfile::TempDir::new().unwrap();
    serve_apt_source(&env, "jammy");
    let path = path_without_colcon(dir.path());
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
        .env("PATH", &path)
        .env("FAKE_APT_CANDIDATE_AFTER_UPDATE", "0.10.0-1jammy")
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Installed ros-dev-tools"));
    let sudo: Vec<Vec<String>> = env.sudo_calls().into_iter().map(|c| c.args).collect();
    assert_eq!(sudo.len(), 4, "{sudo:?}");
    assert_eq!(sudo[0][..2], ["dpkg", "-i"], "{sudo:?}");
    assert_eq!(sudo[1], ["apt-get", "update"]);
    assert_eq!(
        sudo[2][sudo[2].len() - 2..],
        ["ros-humble-ros-base", "ros-dev-tools"],
        "{sudo:?}"
    );
    assert_eq!(sudo[3], ["rosdep", "init"]);
    let rosdep: Vec<Vec<String>> = env.calls("rosdep").into_iter().map(|c| c.args).collect();
    assert_eq!(rosdep, [["update"]]);

    // Everything in place now: a second run does nothing.
    rosdep_ready(&env);
    fs::create_dir_all(dir.path().join("ros/humble")).unwrap();
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("ros"))
        .env("PATH", &path)
        .env("FAKE_DPKG_INSTALLED", "ros-dev-tools")
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("colcon and rosdep are ready"));
    assert_eq!(env.sudo_calls().len(), 4);
    assert_eq!(env.calls("rosdep").len(), 1);
}

#[test]
fn distro_install_on_an_installed_distro_only_sets_up_rosdep() {
    let (env, index) = fresh_env();
    let dir = tempfile::TempDir::new().unwrap();
    // humble is in the fake distro root; colcon and rosdep are on PATH.
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("already installed"));
    let sudo: Vec<Vec<String>> = env.sudo_calls().into_iter().map(|c| c.args).collect();
    assert_eq!(sudo, [["rosdep", "init"]]);
    let rosdep: Vec<Vec<String>> = env.calls("rosdep").into_iter().map(|c| c.args).collect();
    assert_eq!(rosdep, [["update"]]);
}

#[test]
fn distro_install_no_tools_installs_only_the_distro() {
    let (env, index) = fresh_env();
    let dir = tempfile::TempDir::new().unwrap();
    let path = path_without_colcon(dir.path());
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
        .env("PATH", &path)
        .env("FAKE_APT_CANDIDATE", "0.10.0-1jammy")
        .args(["distro", "install", "humble", "--yes", "--no-tools"])
        .assert()
        .success();
    let sudo: Vec<Vec<String>> = env.sudo_calls().into_iter().map(|c| c.args).collect();
    assert_eq!(sudo.len(), 1, "{sudo:?}");
    assert_eq!(sudo[0].last().unwrap(), "ros-humble-ros-base");
    assert!(env.calls("rosdep").is_empty());
}

/// `rosup distro install jazzy --source` against fixtures: the release
/// list, a one-repository `ros2.repos`, git cloning `ros_core` and
/// `ros_base` stubs, and colcon writing a merge install.
fn source_cmd(env: &TestEnv, dir: &Path, index: &str) -> assert_cmd::Command {
    let mut cmd = env.cmd(dir);
    cmd.env("ROSDISTRO_INDEX_URL", index)
        .env("ROSUP_DISTRO_ROOT", dir.join("none"))
        .env(
            "ROSUP_ARCHIVE_RELEASES_URL",
            core_fixture("distro/releases.json"),
        )
        .env("ROSUP_ROS2_REPOS_URL", core_fixture("distro/ros2.repos"))
        .env("FAKE_GIT_PKG_XMLS", "ros_core,ros_base")
        .env("FAKE_COLCON_CREATE_ARTIFACTS", "1");
    cmd
}

#[test]
fn distro_install_source_builds_once() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    source_cmd(&env, dir.path(), &index)
        .args(["distro", "install", "jazzy", "--source", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Installed jazzy (ros_base, release-jazzy-20260618)",
        ));
    let prefix = env.data_dir().join("distros/jazzy");
    let colcon = env.calls("colcon");
    assert_eq!(colcon.len(), 1);
    let args = &colcon[0].args;
    let after = |flag: &str| args[args.iter().position(|a| a == flag).unwrap() + 1].clone();
    assert_eq!(after("--packages-up-to"), "ros_base");
    assert_eq!(after("--install-base"), prefix.display().to_string());
    assert!(args.contains(&"--merge-install".to_owned()));
    // ros2.repos (one repository) plus ros2/variants.
    assert_eq!(env.calls("git").len(), 2);
    assert!(prefix.join(".rosup-source.toml").is_file());
    assert!(!prefix.join(".rosup-building").exists());

    // Same release and variant: nothing to do.
    source_cmd(&env, dir.path(), &index)
        .args(["distro", "install", "jazzy", "--source", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("up to date"));
    assert_eq!(env.calls("colcon").len(), 1);
    assert_eq!(env.calls("git").len(), 2);

    // Another variant rebuilds without cloning again.
    source_cmd(&env, dir.path(), &index)
        .args([
            "distro",
            "install",
            "jazzy",
            "--source",
            "--variant",
            "ros_core",
            "--yes",
        ])
        .assert()
        .success();
    assert_eq!(env.calls("colcon").len(), 2);
    assert_eq!(env.calls("git").len(), 2);

    // The environment finds it, `list` shows it, `remove` deletes the
    // prefix and the build tree.
    source_cmd(&env, dir.path(), &index)
        .args(["distro", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("installed by rosup"));
    source_cmd(&env, dir.path(), &index)
        .args(["distro", "remove", "jazzy"])
        .assert()
        .success();
    assert!(!prefix.exists());
    assert!(!env.data_dir().join("distros/.src/jazzy").exists());
}

#[test]
fn failed_source_build_is_not_installed() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    source_cmd(&env, dir.path(), &index)
        .env("FAKE_COLCON_EXIT", "1")
        .args(["distro", "install", "jazzy", "--source", "--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("to continue"));
    let out = source_cmd(&env, dir.path(), &index)
        .args(["distro", "list"])
        .output()
        .unwrap();
    let out = String::from_utf8(out.stdout).unwrap();
    let jazzy = out.lines().find(|l| l[2..].starts_with("jazzy")).unwrap();
    assert!(!jazzy.contains("installed"), "{out}");
    // The rerun continues: no new clone, colcon again.
    source_cmd(&env, dir.path(), &index)
        .args(["distro", "install", "jazzy", "--source", "--yes"])
        .assert()
        .success();
    assert_eq!(env.calls("git").len(), 2);
    assert_eq!(env.calls("colcon").len(), 2);
}

#[test]
fn distro_install_on_rhel_sets_up_the_rpm_repository() {
    let (env, index) = fresh_env();
    let dir = tempfile::TempDir::new().unwrap();
    let path = path_without_colcon(dir.path());
    for tool in ["dnf", "rpm"] {
        std::os::unix::fs::symlink(rosup_tests::shims::shim_dir().join(tool), path.join(tool))
            .unwrap();
    }
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
        .env("ROSUP_HOST_PLATFORM", "almalinux::amd64:9")
        .env("PATH", &path)
        .env(
            "FAKE_DNF_AVAILABLE_AFTER_SETUP",
            "ros-humble-ros-base,ros-dev-tools",
        )
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("ROS 2 RPM repository"));
    let sudo: Vec<Vec<String>> = env.sudo_calls().into_iter().map(|c| c.args).collect();
    let lines: Vec<String> = sudo.iter().map(|a| a.join(" ")).collect();
    assert_eq!(
        lines[0], "dnf install -y epel-release dnf-plugins-core",
        "{lines:?}"
    );
    assert_eq!(lines[1], "dnf config-manager --set-enabled crb");
    assert!(
        lines[2].starts_with("dnf install -y ")
            && lines[2].ends_with("ros2-release-1.1.0-1.el.noarch.rpm"),
        "{lines:?}"
    );
    assert_eq!(lines[3], "dnf makecache -y");
    assert_eq!(lines[4], "dnf install -y ros-humble-ros-base ros-dev-tools");
    assert_eq!(lines[5], "rosdep init");
    assert_eq!(lines.len(), 6, "{lines:?}");
}

#[test]
fn distro_install_on_rhel_arm64_points_at_source() {
    let (env, index) = index_env();
    let dir = tempfile::TempDir::new().unwrap();
    env.cmd(dir.path())
        .env("ROSDISTRO_INDEX_URL", &index)
        .env("ROSUP_DISTRO_ROOT", dir.path().join("none"))
        .env("ROSUP_HOST_PLATFORM", "almalinux::arm64:9")
        .args(["distro", "install", "humble", "--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("x86_64 only"))
        .stderr(predicate::str::contains("--source"));
    assert!(env.sudo_calls().is_empty());
}
