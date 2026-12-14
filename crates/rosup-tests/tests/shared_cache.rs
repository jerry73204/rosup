//! Source deps live in the shared user cache and are linked into projects
//! (Phase 2.8).

use rosup_tests::TestEnv;
use rosup_tests::project::{humble_cache_fixture, write_package_xml, write_rosup_toml};
use tempfile::TempDir;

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

fn bare_clone_calls(te: &TestEnv) -> usize {
    te.git_calls()
        .iter()
        .filter(|c| c.args.iter().any(|a| a == "--bare"))
        .count()
}

#[test]
fn projects_share_one_checkout() {
    let te = TestEnv::new().with_cache();
    let a = project(&["solo_pkg"]);
    let b = project(&["solo_pkg"]);

    for proj in [&a, &b] {
        te.cmd(proj.path())
            .env(NO_BINARY.0, NO_BINARY.1)
            .args(["resolve"])
            .assert()
            .success();
    }

    assert_eq!(bare_clone_calls(&te), 1, "second project reuses the clone");
    let link_a = std::fs::read_link(a.path().join(".rosup/src/solo_pkg")).unwrap();
    let link_b = std::fs::read_link(b.path().join(".rosup/src/solo_pkg")).unwrap();
    assert_eq!(link_a, link_b, "both projects link the same checkout");
    let checkouts = std::fs::read_dir(te.cache_dir().join("src/solo_pkg"))
        .unwrap()
        .count();
    assert_eq!(checkouts, 1);
}

#[test]
fn legacy_in_project_worktree_is_replaced_by_link() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);
    // Layout of older rosup versions: a real worktree inside the project.
    let legacy = proj.path().join(".rosup/src/solo_pkg");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("marker"), "old").unwrap();

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["resolve"])
        .assert()
        .success();

    let meta = std::fs::symlink_metadata(&legacy).unwrap();
    assert!(meta.file_type().is_symlink());
    assert!(!legacy.join("marker").exists());
}

#[test]
fn dep_layer_builds_from_the_shared_checkouts() {
    let te = TestEnv::new().with_cache();
    let proj = project(&["solo_pkg"]);

    te.cmd(proj.path())
        .env(NO_BINARY.0, NO_BINARY.1)
        .args(["build"])
        .assert()
        .success();

    let runs = rosup_tests::echo_task_runs(te.log.path());
    let req = &runs[0].1;
    let source = std::path::Path::new(req["source_path"].as_str().unwrap());
    let cache_src = std::fs::canonicalize(te.cache_dir().join("src/solo_pkg")).unwrap();
    assert!(
        source.starts_with(&cache_src),
        "{source:?} not under {cache_src:?}"
    );
    let install = req["install_base"].as_str().unwrap();
    assert!(install.contains("/install/humble/solo_pkg/"), "{install}");
}

#[test]
fn legacy_rosdistro_cache_is_migrated() {
    let te = TestEnv::new();
    let legacy = te.home.path().join(".rosup/cache");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::copy(humble_cache_fixture(), legacy.join("humble-cache.yaml")).unwrap();
    std::fs::write(legacy.join("humble-cache.timestamp"), "9999999999").unwrap();
    let dir = TempDir::new().unwrap();

    te.cmd(dir.path())
        .args(["search", "solo", "--distro", "humble"])
        .assert()
        .success()
        .stdout(predicates::str::contains("solo_pkg"));

    assert!(te.cache_dir().join("index/humble-cache.yaml").exists());
    assert!(!te.home.path().join(".rosup").exists());
}

#[test]
fn cache_gc_sources_removes_only_unlinked_checkouts() {
    let te = TestEnv::new().with_cache();
    let a = project(&["solo_pkg"]);
    let b = project(&["solo_pkg"]);
    for proj in [&a, &b] {
        te.cmd(proj.path())
            .env(NO_BINARY.0, NO_BINARY.1)
            .args(["resolve"])
            .assert()
            .success();
    }
    let src = te.cache_dir().join("src/solo_pkg");
    let gc = |te: &TestEnv| {
        te.cmd(a.path())
            .args(["cache", "gc", "--sources", "--older-than", "0"])
            .assert()
            .success()
    };

    // Project b is deleted; a still links the checkout.
    drop(b);
    gc(&te).stdout(predicates::str::contains("Removed 0 checkout(s)"));
    assert_eq!(std::fs::read_dir(&src).unwrap().count(), 1);

    // Once a no longer links it, the checkout goes.
    std::fs::remove_dir_all(a.path().join(".rosup")).unwrap();
    gc(&te).stdout(predicates::str::contains("Removed 1 checkout(s)"));
    assert!(!src.exists());
}
