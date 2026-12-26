//! `.repos` repositories at scale (`docs/dev/design/repositories.md`,
//! "`.repos` repositories"): packages found by scanning each repository at
//! its pinned commit, their dependencies followed, one checkout per
//! repository, and the lock pinning commits and the `.repos` file.

use rosup_tests::TestEnv;
use rosup_tests::project::{write_package_xml, write_rosup_toml};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const CORE: &str = "https://example.com/vendor/vendor_core.git";
const UNIVERSE: &str = "https://example.com/vendor/vendor_universe.git";

/// Two vendor repositories: the planner (in a subdirectory) needs the
/// utilities and messages of the core repository, which need std_msgs
/// from stock ROS.
fn fake_repos() -> String {
    serde_json::json!({
        CORE: [
            {"name": "vendor_msgs", "path": "vendor_msgs"},
            {"name": "vendor_utils", "path": "common/vendor_utils",
             "deps": ["vendor_msgs", "std_msgs"]},
        ],
        UNIVERSE: [
            {"name": "vendor_planner", "path": "planning/vendor_planner",
             "deps": ["vendor_utils"]},
            {"name": "vendor_unused", "path": "tools/vendor_unused"},
        ],
    })
    .to_string()
}

fn write_repos(dir: &Path, extra: &str) {
    fs::write(
        dir.join("vendor.repos"),
        format!(
            "repositories:\n  core/vendor_core:\n    type: git\n    url: {CORE}\n    version: 1.0.0\n  \
             universe/vendor_universe:\n    type: git\n    url: {UNIVERSE}\n    version: 2.0.0\n{extra}"
        ),
    )
    .unwrap();
}

fn project() -> TempDir {
    let dir = TempDir::new().unwrap();
    write_package_xml(dir.path(), "my_pkg", &["vendor_planner"]);
    write_repos(dir.path(), "");
    write_rosup_toml(
        dir.path(),
        "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n\n\
         [[resolve.sources]]\nname = \"vendor\"\nrepos = \"vendor.repos\"\n",
    );
    dir
}

fn stdout_of(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn dependencies_of_repos_packages_are_followed() {
    let te = TestEnv::new().with_cache();
    let proj = project();
    let out = te
        .cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .get_output()
        .clone();
    let out = stdout_of(&out);
    for (pkg, repo) in [
        ("vendor_planner", "vendor_universe"),
        ("vendor_utils", "vendor_core"),
        ("vendor_msgs", "vendor_core"),
    ] {
        assert!(
            out.lines()
                .any(|l| l.starts_with(&format!("would resolve {pkg}: repos (vendor): {repo} "))),
            "{pkg} from {repo}:\n{out}"
        );
    }
    // A dependency outside the file comes from stock ROS.
    assert!(
        out.contains("would resolve std_msgs: apt: ros-humble-std-msgs"),
        "{out}"
    );
    // Packages nobody needs are not planned.
    assert!(!out.contains("vendor_unused"), "{out}");
}

#[test]
fn one_checkout_per_repository_and_a_pinned_lock() {
    let te = TestEnv::new().with_cache();
    let proj = project();
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--yes"])
        .assert()
        .success();

    let mut links: Vec<String> = fs::read_dir(proj.path().join(".rosup/src"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    links.sort();
    assert_eq!(links, ["vendor_core", "vendor_universe"]);

    let lock = fs::read_to_string(proj.path().join("rosup.lock")).unwrap();
    assert!(
        lock.contains("[[source]]\nname = \"vendor\"\nrepos = \"vendor.repos\"\nsha256 = "),
        "{lock}"
    );
    let doc: toml::Value = toml::from_str(&lock).unwrap();
    let deps = doc["dependency"].as_array().unwrap();
    let utils = deps
        .iter()
        .find(|d| d["name"].as_str() == Some("vendor_utils"))
        .expect("vendor_utils is locked");
    assert_eq!(utils["source"].as_str(), Some("repos"));
    assert_eq!(utils["ref"].as_str(), Some("1.0.0"));
    assert_eq!(utils["commit"].as_str().map(str::len), Some(40));

    // A changed .repos file at the same location is drift for --locked...
    write_repos(proj.path(), "# edited\n");
    let out = te
        .cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--locked", "--yes"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("repository file vendor (vendor.repos) changed"),
        "{err}"
    );
    // ...and a plain resolve records it.
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--yes"])
        .assert()
        .success();
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--locked", "--yes"])
        .assert()
        .success();
}

#[test]
fn locked_commit_pins_discovery() {
    let te = TestEnv::new().with_cache();
    let proj = project();
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--dry-run"])
        .assert()
        .success();
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--yes"])
        .assert()
        .success();
    // Pin the core repository to another commit, as if the tag moved after
    // the lock was made.
    let pinned = "0123456789abcdef0123456789abcdef01234567";
    let lock = fs::read_to_string(proj.path().join("rosup.lock")).unwrap();
    let mut doc: toml::Value = toml::from_str(&lock).unwrap();
    for d in doc["dependency"].as_array_mut().unwrap() {
        if d.get("ref").and_then(|r| r.as_str()) == Some("1.0.0") {
            d["commit"] = toml::Value::String(pinned.to_owned());
        }
    }
    fs::write(
        proj.path().join("rosup.lock"),
        toml::to_string(&doc).unwrap(),
    )
    .unwrap();
    let out = te
        .cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--dry-run"])
        .assert()
        .success()
        .get_output()
        .clone();
    let out = stdout_of(&out);
    assert!(
        out.contains(&format!(
            "vendor_utils: repos (vendor): vendor_core {CORE} @ 1.0.0 (0123456789ab)"
        )),
        "{out}"
    );
}

#[test]
fn a_repository_that_cannot_be_scanned_is_an_error() {
    let te = TestEnv::new().with_cache();
    let proj = project();
    let out = te
        .cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .env("FAKE_GIT_FAIL_URLS", UNIVERSE)
        .args(["resolve", "--dry-run"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("universe/vendor_universe") && err.contains(UNIVERSE),
        "{err}"
    );
}

/// Packages the dep layer built, by name.
fn built_deps(te: &TestEnv) -> Vec<String> {
    let mut names: Vec<String> = rosup_tests::echo_task_runs(te.log.path())
        .into_iter()
        .filter(|(verb, _)| verb == "build")
        .filter_map(|(_, req)| req["package"].as_str().map(str::to_owned))
        .collect();
    names.sort();
    names
}

#[test]
fn ignored_dependency_of_a_repos_package_is_not_built() {
    // The planner also names a package of its own repository, which the
    // project ignores (it does not build on this host, say). The checkout
    // holds it, but the dep layer must leave it out (issue #2).
    let repos = serde_json::json!({
        CORE: [
            {"name": "vendor_msgs", "path": "vendor_msgs"},
            {"name": "vendor_utils", "path": "common/vendor_utils",
             "deps": ["vendor_msgs"]},
        ],
        UNIVERSE: [
            {"name": "vendor_planner", "path": "planning/vendor_planner",
             "deps": ["vendor_utils", "vendor_broken"]},
            {"name": "vendor_broken", "path": "tools/vendor_broken"},
        ],
    })
    .to_string();
    let te = TestEnv::new().with_cache();
    let proj = project();
    write_rosup_toml(
        proj.path(),
        "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n\
         ignore-deps = [\"vendor_broken\"]\n\n\
         [[resolve.sources]]\nname = \"vendor\"\nrepos = \"vendor.repos\"\n",
    );
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", &repos)
        .args(["build", "--yes"])
        .assert()
        .success();
    assert_eq!(
        built_deps(&te),
        ["vendor_msgs", "vendor_planner", "vendor_utils"]
    );
}

#[test]
fn tree_follows_dependents_through_source_dependencies() {
    let te = TestEnv::new().with_cache();
    let proj = project();
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--yes"])
        .assert()
        .success();
    let out = te
        .cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["tree", "-i", "vendor_msgs"])
        .assert()
        .success()
        .get_output()
        .clone();
    let out = stdout_of(&out);
    assert!(
        out.contains(
            "└── vendor_utils v1.0.0 (source dependency)\n    \
             └── vendor_planner v1.0.0 (source dependency)\n        \
             └── my_pkg v0.0.0\n"
        ),
        "{out}"
    );

    // A source dependency can be shown with -p.
    let out = te
        .cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["tree", "-p", "vendor_utils"])
        .assert()
        .success()
        .get_output()
        .clone();
    let out = stdout_of(&out);
    assert!(out.starts_with("vendor_utils v1.0.0\n"), "{out}");
    assert!(out.contains("vendor_msgs"), "{out}");
}

#[test]
fn failed_dependency_skips_only_the_members_that_need_it() {
    // vendor_utils fails to build: vendor_planner and app_planner (which
    // need it) are skipped; vendor_msgs and app_msgs still build (#4).
    let te = TestEnv::new().with_cache();
    let dir = TempDir::new().unwrap();
    for (name, dep) in [
        ("app_planner", "vendor_planner"),
        ("app_msgs", "vendor_msgs"),
    ] {
        let pkg = dir.path().join("src").join(name);
        fs::create_dir_all(&pkg).unwrap();
        write_package_xml(&pkg, name, &[dep]);
        // Built by the echo task under --native.
        let xml = pkg.join("package.xml");
        let text = fs::read_to_string(&xml).unwrap().replace(
            "</package>",
            "  <export>\n    <build_type>echo</build_type>\n  </export>\n</package>",
        );
        fs::write(&xml, text).unwrap();
    }
    write_repos(dir.path(), "");
    write_rosup_toml(
        dir.path(),
        "[workspace]\n\n[resolve]\nros-distro = \"humble\"\n\n\
         [[resolve.sources]]\nname = \"vendor\"\nrepos = \"vendor.repos\"\n",
    );
    let out = te
        .cmd(dir.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .env("FAKE_TASK_FAIL", "vendor_utils")
        .args(["build", "--yes", "--continue-on-error"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Skipped  <<< app_planner (a dependency failed: vendor_planner)"),
        "{stderr}"
    );
    assert!(
        stderr.contains("2 dependency build(s) did not finish: "),
        "{stderr}"
    );
    assert!(
        stderr.contains("1 workspace package(s) skipped because of them: app_planner"),
        "{stderr}"
    );
    assert_eq!(built_deps(&te), ["vendor_msgs", "vendor_utils"]);
    // The workspace was built, without the blocked member.
    let calls = te.colcon_calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    let args = &calls[0].args;
    let skip = args.iter().position(|a| a == "--packages-skip").unwrap();
    assert_eq!(args[skip + 1], "app_planner", "{args:?}");

    // The native engine counts the blocked member as skipped (#9).
    let out = te
        .cmd(dir.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .env("FAKE_TASK_FAIL", "vendor_utils")
        .args(["build", "--yes", "--continue-on-error", "--native"])
        .assert()
        .failure()
        .get_output()
        .clone();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("0 failed, 1 skipped"), "{stderr}");
    assert!(
        stderr.contains("skipped, a dependency failed: app_planner"),
        "{stderr}"
    );
}

#[test]
fn no_install_still_fetches_sources() {
    // std_msgs needs apt; the vendor sources need no root and are fetched
    // before --no-install fails on the binary (#5).
    let te = TestEnv::new().with_cache();
    let proj = project();
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .env("FAKE_DPKG_INSTALLED", "")
        .args(["resolve", "--no-install"])
        .assert()
        .failure()
        .stderr(predicates::str::contains("ros-humble-std-msgs"));
    assert!(proj.path().join(".rosup/src/vendor_core").exists());
    assert!(proj.path().join(".rosup/src/vendor_universe").exists());
}

#[test]
fn compile_jobs_apply_to_dependency_builds() {
    // -j and --compile-jobs are machine limits: the dep layer uses them
    // too (#8).
    let te = TestEnv::new().with_cache();
    let proj = project();
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["build", "--yes", "-j", "2", "--compile-jobs", "3"])
        .assert()
        .success();
    let jobs: Vec<serde_json::Value> = rosup_tests::echo_task_runs(te.log.path())
        .into_iter()
        .filter(|(verb, _)| verb == "build")
        .map(|(_, req)| req["jobs"].clone())
        .collect();
    assert_eq!(jobs.len(), 3, "{jobs:?}");
    assert!(jobs.iter().all(|j| j == 3), "{jobs:?}");
}

#[test]
fn patches_are_applied_to_a_copy_of_the_source_dependency() {
    // [resolve.patches] changes one package without forking its repository
    // (#11); the shared checkout stays untouched.
    let te = TestEnv::new().with_cache();
    let proj = project();
    fs::create_dir_all(proj.path().join("patches")).unwrap();
    for f in ["add-file.patch", "does-not-apply.patch"] {
        fs::copy(
            rosup_tests::project::core_fixture(&format!("patches/{f}")),
            proj.path().join("patches").join(f),
        )
        .unwrap();
    }
    let toml = |patch: &str| {
        format!(
            "[package]\nname = \"my_pkg\"\n\n[resolve]\nros-distro = \"humble\"\n\n\
             [resolve.patches]\nvendor_utils = [\"patches/{patch}\"]\n\n\
             [[resolve.sources]]\nname = \"vendor\"\nrepos = \"vendor.repos\"\n"
        )
    };
    write_rosup_toml(proj.path(), &toml("add-file.patch"));
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["build", "--yes"])
        .assert()
        .success();
    let utils = rosup_tests::echo_task_runs(te.log.path())
        .into_iter()
        .find(|(_, req)| req["package"] == "vendor_utils")
        .unwrap()
        .1;
    let source = Path::new(utils["source_path"].as_str().unwrap()).to_owned();
    assert!(
        source
            .display()
            .to_string()
            .contains("/patched/vendor_utils/")
    );
    assert_eq!(
        fs::read_to_string(source.join("PATCHED")).unwrap(),
        "patched by rosup\n"
    );
    let checkout = fs::canonicalize(proj.path().join(".rosup/src/vendor_core")).unwrap();
    assert!(!checkout.join("common/vendor_utils/PATCHED").exists());

    write_rosup_toml(proj.path(), &toml("does-not-apply.patch"));
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["build", "--yes"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "patches/does-not-apply.patch does not apply to vendor_utils",
        ));
}

#[test]
fn removed_dependency_leaves_the_environment_on_resolve() {
    // After a dependency is removed and the project resolved, `env` and
    // `check` must not keep seeing it until the next build (#12).
    let te = TestEnv::new().with_cache();
    let proj = project();
    fs::create_dir_all(proj.path().join("launch")).unwrap();
    fs::write(
        proj.path().join("launch/plan.launch.xml"),
        "<launch>\n  <node pkg=\"vendor_planner\" exec=\"planner\"/>\n</launch>\n",
    )
    .unwrap();
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["build", "--yes"])
        .assert()
        .success();
    let layer = || fs::read_to_string(proj.path().join(".rosup/dep-prefixes")).unwrap();
    assert!(layer().contains("vendor_planner\t"), "{}", layer());
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["check"])
        .assert()
        .success();

    write_package_xml(proj.path(), "my_pkg", &["std_msgs"]);
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["resolve", "--yes"])
        .assert()
        .success();
    assert!(!layer().contains("vendor_"), "{}", layer());
    te.cmd(proj.path())
        .env("FAKE_GIT_REPOS", fake_repos())
        .args(["check"])
        .assert()
        .failure()
        .stderr(predicates::str::contains(
            "vendor_planner  referenced by my_pkg (launch/plan.launch.xml:2)",
        ));
}
