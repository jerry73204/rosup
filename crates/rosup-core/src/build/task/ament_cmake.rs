//! Build task for `ament_cmake` packages.
//!
//! Steps:
//! 1. Configure: `cmake <source> -B <build> -DCMAKE_INSTALL_PREFIX=<install> ...`
//! 2. Build: `cmake --build <build> --parallel <jobs>`
//! 3. Install: `cmake --install <build>`
//! 4. Write ament index + environment scripts

use std::collections::HashMap;
use std::path::Path;

use tracing::info;

use super::{BuildContext, BuildTask, TaskError, run_command};
use crate::build::post_install;

pub struct AmentCmakeBuildTask;

impl BuildTask for AmentCmakeBuildTask {
    fn build(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        std::fs::create_dir_all(&ctx.build_base).map_err(|e| TaskError::Io {
            cmd: "mkdir build_base".into(),
            source: e,
        })?;
        std::fs::create_dir_all(&ctx.install_base).map_err(|e| TaskError::Io {
            cmd: "mkdir install_base".into(),
            source: e,
        })?;

        // Phase 1: configure, when colcon would: no cache, no build file
        // (removed after a failed configure), or different arguments.
        let args = configure_args(ctx);
        // CMakeCache.txt keeps absolute `<pkg>_DIR` paths from the first
        // configure; a reconfigure does not look again. When the prefixes
        // the package builds against changed (an overlay replaced by source
        // dependencies, say), start from a fresh cache (#6).
        let env_key = super::dep_env_key(&cmake_env(&ctx.env));
        if dep_env_changed(&ctx.build_base, &env_key) {
            info!(
                "{}: dependency environment changed since the last configure; configuring from scratch",
                ctx.pkg_name
            );
            let _ = std::fs::remove_file(ctx.build_base.join("CMakeCache.txt"));
        }
        if needs_configure(&ctx.build_base, &args) {
            info!("{}: cmake configure", ctx.pkg_name);
            self.configure(ctx, &args)?;
        }

        // Phase 2: build
        info!("{}: cmake build", ctx.pkg_name);
        self.cmake_build(ctx)?;

        // Phase 3: install (ament_cmake generates ament_index, environment/,
        // local_setup, package.xml, cmake configs — we do NOT duplicate these)
        info!("{}: cmake install", ctx.pkg_name);
        self.cmake_install(ctx)?;

        // Phase 4: colcon post-install (hook/ dir + colcon-core/packages/)
        post_install::post_install_with_source(
            &ctx.install_base,
            &ctx.pkg_name,
            &ctx.runtime_deps,
            &[],
            Some(&ctx.source_path),
        )
        .map_err(|e| TaskError::Other(e.to_string()))?;

        Ok(())
    }

    fn test(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        // Run ctest from the build directory
        let mut args = vec!["--test-dir", ctx.build_base.to_str().unwrap_or(".")];
        args.push("--output-on-failure");
        if let Some(jobs) = ctx.parallel_jobs {
            let jobs_str = jobs.to_string();
            // ctest -j <n>
            run_command(
                "ctest",
                &[
                    "--test-dir",
                    ctx.build_base.to_str().unwrap_or("."),
                    "--output-on-failure",
                    "-j",
                    &jobs_str,
                ],
                &ctx.build_base,
                &ctx.env,
            )
        } else {
            run_command("ctest", &args, &ctx.build_base, &ctx.env)
        }
    }
}

/// The environment for cmake: `env` with every `AMENT_PREFIX_PATH` entry
/// added to `CMAKE_PREFIX_PATH`, as colcon-ros's `add_app_to_cpp` does.
/// An underlay that only sets `AMENT_PREFIX_PATH` (a merged install whose
/// packages export no colcon `cmake_prefix_path` hook) is then visible to
/// `find_package`. Each missing entry goes before the first prefix with a
/// `.catkin` marker, else at the end.
fn cmake_env(env: &HashMap<String, String>) -> HashMap<String, String> {
    let mut env = env.clone();
    let Some(app) = env
        .get("AMENT_PREFIX_PATH")
        .filter(|v| !v.is_empty())
        .cloned()
    else {
        return env;
    };
    let mut cpp: Vec<String> = env
        .get("CMAKE_PREFIX_PATH")
        .filter(|v| !v.is_empty())
        .map(|v| v.split(':').map(str::to_owned).collect())
        .unwrap_or_default();
    for p in app.split(':') {
        if cpp.iter().any(|c| c == p) {
            continue;
        }
        let catkin = cpp
            .iter()
            .position(|c| Path::new(c).join(".catkin").exists());
        match catkin {
            Some(i) => cpp.insert(i, p.to_owned()),
            None => cpp.push(p.to_owned()),
        }
    }
    env.insert("CMAKE_PREFIX_PATH".to_owned(), cpp.join(":"));
    env
}

/// colcon-cmake's make arguments: `-- -j<N> -l<M>`, unless `MAKEFLAGS`
/// already sets jobs or a load limit. N is the usable CPU count (a
/// container's CPU quota included); the load limit keeps parallel package
/// builds from oversubscribing. M is the host's online CPU count, not N:
/// the load average make compares against is host-wide, so in a container
/// limited to 16 of 80 CPUs on a busy host `-l16` holds make to one job.
fn make_job_args(env: &HashMap<String, String>) -> Vec<String> {
    let makeflags = env.get("MAKEFLAGS").map(String::as_str).unwrap_or("");
    let sets_jobs = makeflags.split_whitespace().any(|f| {
        let f = f.trim_start_matches('-');
        f.starts_with("jobs")
            || f.starts_with("load-average")
            || ((f.starts_with('j') || f.starts_with('l'))
                && f[1..].chars().all(|c| c.is_ascii_digit()))
    });
    if sets_jobs {
        return Vec::new();
    }
    let Ok(jobs) = std::thread::available_parallelism() else {
        return Vec::new();
    };
    let load = online_cpus().unwrap_or(jobs.get()).max(jobs.get());
    vec!["--".into(), format!("-j{jobs}"), format!("-l{load}")]
}

/// The host's online CPUs (`/sys/devices/system/cpu/online`, e.g. `0-79` or
/// `0-3,8-11`), which the load average is measured against.
fn online_cpus() -> Option<usize> {
    let text = std::fs::read_to_string("/sys/devices/system/cpu/online").ok()?;
    parse_cpu_list(text.trim())
}

fn parse_cpu_list(list: &str) -> Option<usize> {
    let mut n = 0;
    for part in list.split(',').filter(|p| !p.is_empty()) {
        n += match part.split_once('-') {
            Some((a, b)) => b.parse::<usize>().ok()? + 1 - a.parse::<usize>().ok()?,
            None => {
                part.parse::<usize>().ok()?;
                1
            }
        };
    }
    (n > 0).then_some(n)
}

/// The arguments of the last successful configure, one per line.
const LAST_ARGS: &str = "rosup_cmake_args.last";

/// The dependency environment of the last successful configure.
const LAST_ENV: &str = "rosup_cmake_env.last";

/// Whether `build_base` was configured in another dependency environment.
/// A cache from before this was recorded counts as changed.
fn dep_env_changed(build_base: &Path, key: &str) -> bool {
    build_base.join("CMakeCache.txt").exists()
        && std::fs::read_to_string(build_base.join(LAST_ENV))
            .ok()
            .as_deref()
            != Some(key)
}

/// The build files a configure writes (Makefiles or Ninja).
const BUILD_FILES: [&str; 2] = ["Makefile", "build.ninja"];

/// The `cmake` configure command line for `ctx`.
fn configure_args(ctx: &BuildContext) -> Vec<String> {
    let mut args: Vec<String> = vec![
        ctx.source_path.display().to_string(),
        format!("-B{}", ctx.build_base.display()),
        format!("-DCMAKE_INSTALL_PREFIX={}", ctx.install_base.display()),
    ];

    // CMAKE_PREFIX_PATH from resolved deps
    if !ctx.dep_install_paths.is_empty() {
        let prefix_path: String = ctx
            .dep_install_paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(";");
        args.push(format!("-DCMAKE_PREFIX_PATH={prefix_path}"));
    }

    if ctx.symlink_install {
        args.push("-DAMENT_CMAKE_SYMLINK_INSTALL=1".into());
    }

    // BUILD_TESTING is left to the package default (ON for ament), as
    // colcon does; `rosup test` needs the test targets. Pass
    // `-DBUILD_TESTING=OFF` in the profile's cmake-args to skip them.

    args.extend(ctx.cmake_args.iter().cloned());
    args
}

/// Whether `build_base` needs a configure with `args`: colcon-cmake's
/// rule (no `CMakeCache.txt`, no build file, or arguments that differ from
/// the last configure's).
fn needs_configure(build_base: &Path, args: &[String]) -> bool {
    if !build_base.join("CMakeCache.txt").exists() {
        return true;
    }
    if !BUILD_FILES.iter().any(|f| build_base.join(f).exists()) {
        return true;
    }
    std::fs::read_to_string(build_base.join(LAST_ARGS)).ok() != Some(args.join("\n"))
}

impl AmentCmakeBuildTask {
    fn configure(&self, ctx: &BuildContext, args: &[String]) -> Result<(), TaskError> {
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let result = run_command("cmake", &arg_refs, &ctx.source_path, &cmake_env(&ctx.env));
        let last = ctx.build_base.join(LAST_ARGS);
        match &result {
            Ok(()) => {
                let _ = std::fs::write(&last, args.join("\n"));
                let _ = std::fs::write(
                    ctx.build_base.join(LAST_ENV),
                    super::dep_env_key(&cmake_env(&ctx.env)),
                );
            }
            Err(_) => {
                // Make the next build configure again, as colcon does.
                let _ = std::fs::remove_file(&last);
                for f in BUILD_FILES {
                    let _ = std::fs::remove_file(ctx.build_base.join(f));
                }
            }
        }
        result
    }

    fn cmake_build(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        // Run from the build directory, as colcon does: scripts that cmake
        // runs see it as their working directory.
        let mut args: Vec<String> = vec!["--build".into(), ".".into()];
        if let Some(jobs) = ctx.parallel_jobs {
            args.push("--parallel".into());
            args.push(jobs.to_string());
        } else if ctx.build_base.join("Makefile").exists() {
            args.extend(make_job_args(&ctx.env));
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        run_command("cmake", &arg_refs, &ctx.build_base, &cmake_env(&ctx.env))
    }

    fn cmake_install(&self, ctx: &BuildContext) -> Result<(), TaskError> {
        // From the build directory: ament's symlink install writes
        // `symlink_install_manifest.txt` to the working directory, which
        // must not be the source tree.
        run_command(
            "cmake",
            &["--install", "."],
            &ctx.build_base,
            &cmake_env(&ctx.env),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::Path;
    use tempfile::TempDir;

    #[test]
    fn cmake_env_adds_ament_prefixes_before_catkin_ones() {
        let tmp = TempDir::new().unwrap();
        let catkin = tmp.path().join("catkin");
        std::fs::create_dir_all(&catkin).unwrap();
        std::fs::write(catkin.join(".catkin"), "").unwrap();
        let catkin = catkin.display().to_string();
        let env = HashMap::from([
            (
                "AMENT_PREFIX_PATH".to_owned(),
                "/ws/a:/overlay:/opt/ros".to_owned(),
            ),
            ("CMAKE_PREFIX_PATH".to_owned(), format!("/ws/a:{catkin}")),
        ]);
        assert_eq!(
            cmake_env(&env)["CMAKE_PREFIX_PATH"],
            format!("/ws/a:/overlay:/opt/ros:{catkin}")
        );
        let env = HashMap::from([("AMENT_PREFIX_PATH".to_owned(), "/overlay".to_owned())]);
        assert_eq!(cmake_env(&env)["CMAKE_PREFIX_PATH"], "/overlay");
    }

    fn make_minimal_cmake_package(dir: &Path) {
        crate::test_helpers::copy_fixture_dir("task/test_pkg", dir);
    }

    fn make_context(source: &Path, build: &Path, install: &Path) -> BuildContext {
        // The environment of the installed distro, as rosup builds it.
        let mut base: crate::ros_env::Env = crate::ros_env::process_env();
        let distro = Path::new("/opt/ros/humble");
        if distro.exists() {
            crate::ros_env::apply_prefix(&mut base, distro, &mut Vec::new()).unwrap();
        }
        let env: HashMap<String, String> = base.into_iter().collect();
        BuildContext {
            pkg_name: "test_pkg".into(),
            source_path: source.to_owned(),
            build_base: build.to_owned(),
            install_base: install.to_owned(),
            symlink_install: true,
            cmake_args: vec![],
            cargo_args: vec![],
            workspace_root: None,
            parallel_jobs: Some(4),
            dep_install_paths: vec![],
            env,
            python_version: None,
            runtime_deps: vec![],
        }
    }

    /// Integration test: build a minimal ament_cmake package.
    /// Requires a fully sourced ROS 2 environment.
    /// Run with: `cargo test --lib -- --ignored build_minimal`
    #[test]
    #[ignore]
    fn build_minimal_ament_cmake_package() {
        if !Path::new("/opt/ros/humble/share/ament_cmake").exists() {
            eprintln!("skipping: ament_cmake not installed");
            return;
        }

        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("src");
        let build = tmp.path().join("build");
        let install = tmp.path().join("install");
        std::fs::create_dir_all(&source).unwrap();

        make_minimal_cmake_package(&source);
        let ctx = make_context(&source, &build, &install);

        let task = AmentCmakeBuildTask;
        task.build(&ctx).unwrap();

        // Verify install layout
        assert!(
            install
                .join("share/ament_index/resource_index/packages/test_pkg")
                .exists(),
            "ament index marker"
        );
        assert!(
            install.join("share/test_pkg/package.xml").exists(),
            "package.xml installed"
        );
        assert!(
            install.join("share/test_pkg/local_setup.bash").exists(),
            "local_setup.bash"
        );
        assert!(
            install
                .join("share/test_pkg/environment/ament_prefix_path.dsv")
                .exists(),
            "ament_prefix_path.dsv"
        );
        assert!(
            install.join("share/colcon-core/packages/test_pkg").exists(),
            "colcon runtime deps"
        );
    }

    /// Verify incremental build skips configure when CMakeCache.txt exists.
    /// Requires a fully sourced ROS 2 environment.
    #[test]
    #[ignore]
    fn incremental_build_skips_configure() {
        if !Path::new("/opt/ros/humble/share/ament_cmake").exists() {
            eprintln!("skipping: ament_cmake not installed");
            return;
        }

        let tmp = TempDir::new().unwrap();
        let source = tmp.path().join("src");
        let build = tmp.path().join("build");
        let install = tmp.path().join("install");
        std::fs::create_dir_all(&source).unwrap();

        make_minimal_cmake_package(&source);
        let ctx = make_context(&source, &build, &install);

        let task = AmentCmakeBuildTask;
        // First build: configures + builds
        task.build(&ctx).unwrap();
        let cache_mtime_1 = std::fs::metadata(build.join("CMakeCache.txt"))
            .unwrap()
            .modified()
            .unwrap();

        // Second build: should skip configure
        std::thread::sleep(std::time::Duration::from_millis(100));
        task.build(&ctx).unwrap();
        let cache_mtime_2 = std::fs::metadata(build.join("CMakeCache.txt"))
            .unwrap()
            .modified()
            .unwrap();

        // CMakeCache.txt should not be rewritten
        assert_eq!(cache_mtime_1, cache_mtime_2, "configure should be skipped");

        // Different arguments configure again.
        let mut ctx = ctx;
        ctx.cmake_args.push("-DFOO=1".into());
        assert!(needs_configure(&build, &configure_args(&ctx)));
        task.build(&ctx).unwrap();
        assert!(!needs_configure(&build, &configure_args(&ctx)));
    }

    #[test]
    fn changed_dependency_environment_is_detected() {
        let tmp = TempDir::new().unwrap();
        let build = tmp.path();
        let overlay = HashMap::from([("AMENT_PREFIX_PATH".to_owned(), "/opt/aw".to_owned())]);
        let sources = HashMap::from([("AMENT_PREFIX_PATH".to_owned(), "/c/aw".to_owned())]);
        let key = crate::build::task::dep_env_key(&overlay);
        // Nothing configured yet: nothing stale.
        assert!(!dep_env_changed(build, &key));
        // A cache from a rosup that did not record the environment.
        std::fs::write(build.join("CMakeCache.txt"), "").unwrap();
        assert!(dep_env_changed(build, &key));
        std::fs::write(build.join(LAST_ENV), &key).unwrap();
        assert!(!dep_env_changed(build, &key));
        // The overlay replaced by source dependencies (#6).
        assert!(dep_env_changed(
            build,
            &crate::build::task::dep_env_key(&sources)
        ));
    }

    #[test]
    fn make_job_args_follow_colcon_unless_makeflags_set_them() {
        let jobs = std::thread::available_parallelism().unwrap();
        let load = online_cpus().unwrap_or(jobs.get()).max(jobs.get());
        assert_eq!(
            make_job_args(&HashMap::new()),
            ["--".to_owned(), format!("-j{jobs}"), format!("-l{load}")]
        );
        for flags in ["-j4", "j", "--jobs=2", "-l8", "--load-average 3", "-k -j"] {
            let env = HashMap::from([("MAKEFLAGS".to_owned(), flags.to_owned())]);
            assert!(make_job_args(&env).is_empty(), "{flags}");
        }
        let env = HashMap::from([("MAKEFLAGS".to_owned(), "-k --silent".to_owned())]);
        assert_eq!(make_job_args(&env).len(), 3);
    }

    #[test]
    fn the_load_limit_counts_the_hosts_online_cpus() {
        assert_eq!(parse_cpu_list("0-79"), Some(80));
        assert_eq!(parse_cpu_list("0-3,8-11"), Some(8));
        assert_eq!(parse_cpu_list("0"), Some(1));
        assert_eq!(parse_cpu_list("x"), None);
    }

    #[test]
    fn missing_build_file_or_changed_args_configure_again() {
        let tmp = TempDir::new().unwrap();
        let build = tmp.path();
        let args = vec!["src".to_owned(), "-DA=1".to_owned()];
        assert!(needs_configure(build, &args));
        std::fs::write(build.join("CMakeCache.txt"), "").unwrap();
        std::fs::write(build.join(LAST_ARGS), args.join("\n")).unwrap();
        // A failed configure leaves the cache but no build file.
        assert!(needs_configure(build, &args));
        std::fs::write(build.join("Makefile"), "").unwrap();
        assert!(!needs_configure(build, &args));
        assert!(needs_configure(build, &["src".to_owned()]));
    }
}
