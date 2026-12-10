use rosup_tests::{PackageProject, TestEnv, WorkspaceProject, assert_args_contain};

fn env() -> TestEnv {
    TestEnv::new()
}

#[test]
fn build_default_invokes_colcon() {
    let proj = PackageProject::new("my_pkg");
    let te = env();

    te.cmd(proj.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();

    let calls = te.colcon_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].args[0], "build");
}

#[test]
fn build_release_flag() {
    let proj = PackageProject::new("my_pkg");
    let te = env();

    te.cmd(proj.root())
        .args(["build", "--no-resolve", "--release"])
        .assert()
        .success();

    let calls = te.colcon_calls();
    assert_eq!(calls.len(), 1);
    assert_args_contain(&calls[0], &["--cmake-args", "-DCMAKE_BUILD_TYPE=Release"]);
}

#[test]
fn build_debug_flag() {
    let proj = PackageProject::new("my_pkg");
    let te = env();

    te.cmd(proj.root())
        .args(["build", "--no-resolve", "--debug"])
        .assert()
        .success();

    let calls = te.colcon_calls();
    assert_eq!(calls.len(), 1);
    assert_args_contain(&calls[0], &["--cmake-args", "-DCMAKE_BUILD_TYPE=Debug"]);
}

#[test]
fn build_packages_select() {
    let proj = PackageProject::new("my_pkg");
    let te = env();

    te.cmd(proj.root())
        .args(["build", "--no-resolve", "-p", "my_pkg"])
        .assert()
        .success();

    let calls = te.colcon_calls();
    assert_eq!(calls.len(), 1);
    assert_args_contain(&calls[0], &["--packages-select", "my_pkg"]);
}

#[test]
fn build_packages_up_to() {
    let proj = PackageProject::new("my_pkg");
    let te = env();

    te.cmd(proj.root())
        .args(["build", "--no-resolve", "-p", "my_pkg", "--deps"])
        .assert()
        .success();

    let calls = te.colcon_calls();
    assert_eq!(calls.len(), 1);
    assert_args_contain(&calls[0], &["--packages-up-to", "my_pkg"]);
}

#[test]
fn build_colcon_failure_propagates() {
    let proj = PackageProject::new("my_pkg");

    env()
        .cmd(proj.root())
        .env("FAKE_COLCON_EXIT", "1")
        .args(["build", "--no-resolve"])
        .assert()
        .failure();
}

#[test]
fn build_cmake_args_from_toml() {
    let toml = "[package]\nname = \"my_pkg\"\n\n[build]\ncmake-args = [\"-DFOO=bar\"]\n";
    let proj = PackageProject::with_toml("my_pkg", toml);
    let te = env();

    te.cmd(proj.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();

    let calls = te.colcon_calls();
    assert_eq!(calls.len(), 1);
    assert_args_contain(&calls[0], &["--cmake-args", "-DFOO=bar"]);
}

fn echo_builds(te: &TestEnv) -> Vec<serde_json::Value> {
    rosup_tests::echo_task_runs(te.log.path())
        .into_iter()
        .filter(|(verb, _)| verb == "build")
        .map(|(_, req)| req)
        .collect()
}

#[test]
fn source_dep_is_built_once_into_the_cache() {
    let proj = PackageProject::with_deps("my_pkg", &["some_dep"]).with_dep_package("some_dep");
    let te = env();

    te.cmd(proj.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();
    let builds = echo_builds(&te);
    assert_eq!(builds.len(), 1);
    let prefix = builds[0]["install_base"].as_str().unwrap().to_owned();
    assert!(
        prefix.starts_with(
            &te.cache_dir()
                .join("install/unknown/some_dep")
                .display()
                .to_string()
        ),
        "{prefix}"
    );
    assert!(
        std::path::Path::new(&prefix)
            .join(".rosup-build.toml")
            .exists()
    );
    let layer = std::fs::read_to_string(proj.root().join(".rosup/dep-prefixes")).unwrap();
    assert_eq!(layer, format!("some_dep\t{prefix}\n"));
    // Only the workspace goes through colcon.
    assert_eq!(te.colcon_calls().len(), 1);

    // Up to date: not built again.
    te.cmd(proj.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();
    assert_eq!(echo_builds(&te).len(), 1);

    // --rebuild-deps forces it.
    te.cmd(proj.root())
        .args(["build", "--no-resolve", "--rebuild-deps"])
        .assert()
        .success();
    assert_eq!(echo_builds(&te).len(), 2);
}

#[test]
fn second_project_reuses_the_cached_build() {
    let te = env();
    let a = PackageProject::with_deps("my_pkg", &["some_dep"]).with_dep_package("some_dep");
    te.cmd(a.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();
    assert_eq!(echo_builds(&te).len(), 1);

    // Same dependency, but a copy of the sources at another path: a
    // different checkout, so a different build. Identical sources in the
    // shared source cache would be one build; here only the contents decide.
    let b = PackageProject::with_deps("other_pkg", &["some_dep"]).with_dep_package("some_dep");
    te.cmd(b.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();
    let builds = echo_builds(&te);
    assert_eq!(builds.len(), 2);
    assert_ne!(builds[0]["install_base"], builds[1]["install_base"]);
}

#[test]
fn legacy_per_project_dep_layer_is_removed() {
    let ws = WorkspaceProject::auto_discovery(&["pkg_a"]).with_stale_dep("external_dep");
    assert!(ws.root().join(".rosup/install").exists());

    env()
        .cmd(ws.root())
        .args(["build", "--no-resolve"])
        .assert()
        .success();

    assert!(!ws.root().join(".rosup/install").exists());
}

#[test]
fn build_override_pkg_separate_invocation() {
    let toml = "[package]\nname = \"my_pkg\"\n\n[build.overrides.my_pkg]\ncmake-args = [\"-DOVERRIDE=1\"]\n";
    let proj = PackageProject::with_toml("my_pkg", toml);
    let te = env();

    te.cmd(proj.root())
        .args(["build", "--no-resolve", "-p", "my_pkg"])
        .assert()
        .success();

    let calls = te.colcon_calls();
    // Only the override invocation (base skipped because all selected pkgs have overrides).
    assert_eq!(calls.len(), 1);
    assert_args_contain(&calls[0], &["--packages-select", "my_pkg", "-DOVERRIDE=1"]);
}
