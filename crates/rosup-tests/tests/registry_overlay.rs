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
        .env_remove("ROSUP_REGISTRY_OVERLAY")
        .args(["audit"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no registry overlay configured"));
}
