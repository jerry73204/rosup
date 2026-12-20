//! The registry metadata overlay (Phase 6.7): yanks, advisories and
//! `rosup audit`, release tag records, the source mirror.

use predicates::prelude::*;
use rosup_tests::project::{core_fixture, write_package_xml, write_rosup_toml};
use rosup_tests::{TestEnv, copy_dir};
use tempfile::TempDir;

/// Make rosdep resolve nothing, so deps fall through to rosdistro release.
const NO_BINARY: (&str, &str) = ("FAKE_ROSDEP_PACKAGES", "nothing_resolves");

fn project(deps: &[&str]) -> TempDir {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", deps);
    write_rosup_toml(
        dir.path(),
        "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n",
    );
    dir
}

/// A copy of the fixture overlay to modify.
fn overlay() -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(&core_fixture("registry_overlay"), dir.path());
    dir
}

fn write(dir: &TempDir, rel: &str, text: &str) {
    let path = dir.path().join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn cmd(te: &TestEnv, proj: &TempDir, ov: &TempDir) -> assert_cmd::Command {
    let mut c = te.cmd(proj.path());
    c.env(NO_BINARY.0, NO_BINARY.1)
        .env("ROSUP_REGISTRY_OVERLAY", ov.path());
    c
}

const SOLO_YANK: &str =
    "[[yank]]\nversion = \"1.0.0\"\nreason = \"corrupts the map\"\ndate = \"2026-12-01\"\n";

#[test]
fn yanked_release_is_refused_unless_allowed() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);
    let ov = overlay();
    write(&ov, "curated/yanks/humble/solo_pkg.toml", SOLO_YANK);

    cmd(&te, &proj, &ov)
        .args(["resolve"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "solo_pkg 1.0.0-1 is yanked: corrupts the map",
        ))
        .stderr(predicate::str::contains("--allow-yanked"));
    assert!(!proj.path().join("rosup.lock").exists());

    cmd(&te, &proj, &ov)
        .args(["resolve", "--allow-yanked"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "warning: solo_pkg 1.0.0-1 is yanked",
        ));

    // Now rosup.lock pins 1.0.0: a warning only.
    cmd(&te, &proj, &ov)
        .args(["resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "warning: solo_pkg 1.0.0 is yanked",
        ));
}

const SOLO_ADVISORY: &str = r#"{
  "id": "ROS-2026-0042",
  "summary": "Remote crash",
  "affected": [{
    "package": { "ecosystem": "ROS:humble", "name": "solo_pkg" },
    "ranges": [{ "type": "ECOSYSTEM", "events": [{ "introduced": "0" }, { "fixed": "1.0.1" }] }]
  }]
}"#;

#[test]
fn audit_reports_matching_advisories() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);
    let ov = overlay();
    cmd(&te, &proj, &ov).args(["resolve"]).assert().success();

    // No advisory for solo_pkg yet.
    cmd(&te, &proj, &ov)
        .args(["audit"])
        .assert()
        .success()
        .stdout(predicate::str::contains("No advisories match"));

    write(&ov, "curated/advisories/ROS-2026-0042.json", SOLO_ADVISORY);
    cmd(&te, &proj, &ov)
        .args(["audit"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains(
            "ROS-2026-0042  solo_pkg 1.0.0  Remote crash  (fixed in 1.0.1)",
        ));

    // The build shows a notice and still builds.
    cmd(&te, &proj, &ov)
        .args(["build"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "warning: advisory ROS-2026-0042 affects solo_pkg 1.0.0",
        ));
}

#[test]
fn audit_needs_a_lock_and_an_overlay() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);
    te.cmd(proj.path())
        .args(["audit"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("rosup.lock does not exist"));
    let ov = overlay();
    cmd(&te, &proj, &ov).args(["resolve"]).assert().success();
    te.cmd(proj.path())
        .env("ROSUP_REGISTRY_OVERLAY", "false")
        .args(["audit"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no registry overlay configured"));
}

fn tag_record(commit: &str) -> String {
    format!(
        "url = \"https://github.com/ros2-gbp/solo_pkg-release.git\"\n\n[tags]\n\
         \"release/humble/1.0.0-1\" = {{ commit = \"{commit}\", seen = \"2026-12-01\" }}\n"
    )
}

#[test]
fn moved_release_tag_is_an_error_unless_allowed() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);
    let ov = overlay();
    let wrong = "2222222222222222222222222222222222222222";
    write(
        &ov,
        "recorded/tags/humble/solo_pkg.toml",
        &tag_record(wrong),
    );

    cmd(&te, &proj, &ov)
        .args(["resolve"])
        .assert()
        .failure()
        .stderr(predicate::str::contains(
            "release tag release/humble/1.0.0-1",
        ))
        .stderr(predicate::str::contains(wrong))
        .stderr(predicate::str::contains("--allow-moved-tag"));

    cmd(&te, &proj, &ov)
        .args(["resolve", "--allow-moved-tag"])
        .assert()
        .success();

    // A record that matches the fetched commit passes silently.
    let refs = std::fs::read_to_string(proj.path().join(".rosup/refs/solo_pkg")).unwrap();
    let fetched = refs.lines().nth(2).unwrap().to_owned();
    write(
        &ov,
        "recorded/tags/humble/solo_pkg.toml",
        &tag_record(&fetched),
    );
    std::fs::remove_dir_all(proj.path().join(".rosup")).unwrap();
    cmd(&te, &proj, &ov)
        .args(["resolve"])
        .assert()
        .success()
        .stderr(predicate::str::contains("moved").not());
}

/// A private index whose `private_pkg` release repository is third party
/// (`https://github.com/acme/private_pkg-release.git`).
fn third_party_index() -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(&core_fixture("rosdistro/private-index"), dir.path());
    let cache = dir.path().join("humble-cache.yaml");
    let text = std::fs::read_to_string(&cache).unwrap().replace(
        "https://git.example.com/private_pkg-release.git",
        "https://github.com/acme/private_pkg-release.git",
    );
    std::fs::write(cache, text).unwrap();
    dir
}

#[test]
fn unreachable_release_repo_falls_back_to_the_mirror() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["private_pkg"]);
    let ov = overlay();
    let index = third_party_index();
    let upstream = "https://github.com/acme/private_pkg-release.git";
    let mirror = "https://github.com/rosup-mirror/github.com--acme--private_pkg-release.git";

    cmd(&te, &proj, &ov)
        .env("ROSDISTRO_INDEX_URL", index.path().join("index.yaml"))
        .env("FAKE_GIT_FAIL_URLS", upstream)
        .args(["build"])
        .assert()
        .success()
        .stderr(predicate::str::contains(format!(
            "trying the mirror {mirror}"
        )));

    let calls = te.git_calls();
    let cloned_from_mirror = calls
        .iter()
        .any(|c| c.args.iter().any(|a| a == "clone") && c.args.iter().any(|a| a == mirror));
    assert!(cloned_from_mirror, "mirror cloned");
    let reset_origin = calls.iter().any(|c| {
        c.args
            .windows(3)
            .any(|w| w == ["set-url", "origin", upstream])
    });
    assert!(reset_origin, "origin points at the upstream again");
    assert!(proj.path().join(".rosup/src/private_pkg").exists());

    // Without an overlay there is no mirror: the clone error stands.
    let other = project(&["private_pkg"]);
    let te2 = TestEnv::new().with_cache();
    te2.cmd(other.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .env("ROSDISTRO_INDEX_URL", index.path().join("index.yaml"))
        .env("FAKE_GIT_FAIL_URLS", upstream)
        .args(["build"])
        .assert()
        .failure();
}

// ── old binary versions (6.7.7) ─────────────────────────────────────────────

fn set_locked_version(proj: &TempDir, dep: &str, version: &str) {
    let path = proj.path().join("rosup.lock");
    let mut lock: toml::Table = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for d in lock["dependency"].as_array_mut().unwrap() {
        if d["name"].as_str() == Some(dep) {
            d["version"] = toml::Value::String(version.to_owned());
        }
    }
    std::fs::write(&path, toml::to_string(&lock).unwrap()).unwrap();
}

fn locked_version(proj: &TempDir, dep: &str) -> Option<String> {
    let lock: toml::Table =
        toml::from_str(&std::fs::read_to_string(proj.path().join("rosup.lock")).unwrap()).unwrap();
    lock["dependency"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"].as_str() == Some(dep))
        .and_then(|d| d.get("version")?.as_str().map(str::to_owned))
}

#[test]
fn locked_old_binary_is_built_from_its_release_tag_with_its_dependants() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["std_msgs", "rclcpp_action"]);
    te.cmd(proj.path())
        .args(["resolve", "--yes"])
        .assert()
        .success();
    assert_eq!(
        locked_version(&proj, "std_msgs").as_deref(),
        Some("4.2.4-1")
    );
    assert_eq!(
        locked_version(&proj, "rclcpp_action").as_deref(),
        Some("16.0.18-1")
    );

    // The lock pins an older std_msgs than rosdistro now ships.
    set_locked_version(&proj, "std_msgs", "4.2.3-1");
    te.cmd(proj.path())
        .args(["resolve", "--locked", "--yes"])
        .assert()
        .success()
        .stderr(predicate::str::contains(
            "building std_msgs 4.2.3-1 from its release tag: rosup.lock pins 4.2.3-1, rosdistro ships 4.2.4-1",
        ))
        // rclcpp_action's apt build links against the newer std_msgs, via
        // rclcpp: both are built from source too.
        .stderr(predicate::str::contains("building rclcpp 16.0.18-1 from its release tag"))
        .stderr(predicate::str::contains(
            "building rclcpp_action 16.0.18-1 from its release tag",
        ));
    let tags: Vec<String> = te
        .git_calls()
        .iter()
        .filter(|c| c.args.iter().any(|a| a == "rev-parse"))
        .filter_map(|c| c.args.last().cloned())
        .collect();
    assert!(
        tags.iter()
            .any(|t| t == "release/humble/std_msgs/4.2.3-1^{commit}"),
        "{tags:?}"
    );
    assert!(proj.path().join(".rosup/src/rclcpp").exists());

    // Without --locked the lock follows rosdistro instead.
    te.cmd(proj.path())
        .args(["resolve", "--yes"])
        .assert()
        .success()
        .stderr(predicate::str::contains("from its release tag").not());
    assert_eq!(
        locked_version(&proj, "std_msgs").as_deref(),
        Some("4.2.4-1")
    );
}
