//! Build, test, and clean orchestration.
//!
//! Wraps `colcon` with the correct environment and arguments derived from
//! `rosup.toml` configuration. All colcon output streams directly to the
//! terminal; exit codes are propagated.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;
use tracing::{info, warn};

use crate::config::TestConfig;
use crate::profile::{ResolvedProfile, Settings};
use crate::resolver::store::ProjectStore;

// ── errors ────────────────────────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum BuildError {
    #[error("colcon exited with status {0}")]
    Colcon(i32),
    #[error("failed to run colcon: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to remove {path}: {source}")]
    Remove {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

// ── environment helpers ───────────────────────────────────────────────────────

/// Warn if the base ROS environment does not appear to be sourced.
///
/// Returns `true` if `ament_prefix` is non-empty, `false` (with a warning)
/// if it is not.
pub fn check_ros_env(distro: Option<&str>, ament_prefix: &str) -> bool {
    if !ament_prefix.is_empty() {
        return true;
    }
    let hint = distro
        .map(|d| format!("/opt/ros/{d}/setup.bash"))
        .unwrap_or_else(|| "/opt/ros/<distro>/setup.bash".to_owned());
    warn!(
        "AMENT_PREFIX_PATH is not set — base ROS environment may not be sourced.\n\
         Run: source {hint}"
    );
    false
}

// ── workspace build ───────────────────────────────────────────────────────────

/// Options for `rosup build`.
pub struct BuildOptions<'a> {
    pub packages: &'a [String],
    /// `--packages-up-to` instead of `--packages-select`.
    pub include_deps: bool,
    /// The resolved build profile (`profile.rs`).
    pub profile: &'a ResolvedProfile,
    /// Workspace member packages to skip (from `[workspace] exclude`).
    /// Mapped to `colcon build --packages-skip`.
    pub exclude_packages: &'a [String],
    /// `[workspace] base-paths`, passed as `--base-paths`.
    pub base_paths: &'a [String],
    /// The workspace has Rust packages. colcon knows `--cargo-args` only
    /// with a cargo extension installed, so they are not passed otherwise.
    pub rust: bool,
    /// `colcon build --merge-install`.
    pub merge_install: bool,
    /// `colcon build --continue-on-error`.
    pub continue_on_error: bool,
}

/// Point `install/setup.*` at the profile's install tree (profile
/// directories only).
pub fn write_profile_forwarders(
    project_root: &Path,
    profile: &ResolvedProfile,
) -> Result<(), BuildError> {
    let (Some(name), true) = (&profile.name, profile.profile_dirs) else {
        return Ok(());
    };
    if crate::profile::write_forwarders(project_root, name)? {
        info!("install/setup.* now point to install/{name}/");
    } else {
        warn!(
            "install/ holds a flat colcon install; its setup scripts were not \
             replaced with forwarders to install/{name}/"
        );
    }
    Ok(())
}

/// Build the user's workspace packages via colcon.
///
/// Packages with their own profile settings
/// (`[profile.<p>.package.<pkg>]`) are rebuilt afterwards in a separate
/// `--packages-select` call with those settings: colcon has no per-package
/// CMake arguments.
pub fn build_workspace(
    project_root: &Path,
    project_store: &ProjectStore,
    opts: &BuildOptions<'_>,
    overlay_env: &HashMap<String, String>,
) -> Result<(), BuildError> {
    drop_stale_cmake_caches(&opts.profile.build_base(project_root), overlay_env);
    let result = run_colcon_builds(project_root, project_store, opts, overlay_env);
    // Also after a partial build, so what did build is usable.
    let forwarders = write_profile_forwarders(project_root, opts.profile);
    result.and(forwarders)
}

/// The dependency environment of the last colcon build, in `build/`.
const LAST_DEP_ENV: &str = ".rosup-dep-env";

/// colcon reuses each package's `CMakeCache.txt`, whose `<pkg>_DIR` entries
/// keep pointing at the prefixes of the first configure. When the
/// dependency environment changed since the last build (an overlay replaced
/// by source dependencies, say), remove the caches so every package
/// configures against the new prefixes (#6).
fn drop_stale_cmake_caches(build_base: &Path, env: &HashMap<String, String>) {
    let key = crate::build::task::dep_env_key(env);
    let record = build_base.join(LAST_DEP_ENV);
    let caches: Vec<std::path::PathBuf> = std::fs::read_dir(build_base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().join("CMakeCache.txt"))
        .filter(|p| p.is_file())
        .collect();
    let previous = std::fs::read_to_string(&record).ok();
    if !caches.is_empty() && previous.as_deref() != Some(key.as_str()) {
        info!(
            "dependency environment changed since the last build; \
             {} package(s) configure from scratch",
            caches.len()
        );
        for cache in &caches {
            let _ = std::fs::remove_file(cache);
        }
    }
    if previous.as_deref() != Some(key.as_str()) {
        let _ = std::fs::create_dir_all(build_base).and_then(|()| std::fs::write(&record, &key));
    }
}

fn run_colcon_builds(
    project_root: &Path,
    project_store: &ProjectStore,
    opts: &BuildOptions<'_>,
    overlay_env: &HashMap<String, String>,
) -> Result<(), BuildError> {
    let profile = opts.profile;
    let special: Vec<&String> = profile
        .packages
        .keys()
        .filter(|k| opts.packages.is_empty() || opts.packages.contains(k))
        .collect();
    let base_packages: Vec<&String> = opts
        .packages
        .iter()
        .filter(|p| !profile.packages.contains_key(*p))
        .collect();

    // If packages were specified and all of them have own settings, skip the
    // base call.
    let skip_base = !opts.packages.is_empty() && base_packages.is_empty();
    if !skip_base {
        let mut cmd = colcon_build_cmd(
            project_root,
            project_store,
            profile,
            &profile.base,
            overlay_env,
            opts.rust,
        );
        if opts.merge_install {
            cmd.arg("--merge-install");
        }
        if opts.continue_on_error {
            cmd.arg("--continue-on-error");
        }
        if !opts.packages.is_empty() {
            if opts.include_deps {
                cmd.arg("--packages-up-to");
            } else {
                cmd.arg("--packages-select");
            }
            cmd.args(&base_packages);
        }
        if !opts.exclude_packages.is_empty() {
            cmd.arg("--packages-skip").args(opts.exclude_packages);
        }
        if !opts.base_paths.is_empty() {
            cmd.arg("--base-paths").args(opts.base_paths);
        }
        run_colcon(&mut cmd)?;
    }

    for pkg in special {
        let mut cmd = colcon_build_cmd(
            project_root,
            project_store,
            profile,
            &profile.packages[pkg],
            overlay_env,
            opts.rust,
        );
        if opts.merge_install {
            cmd.arg("--merge-install");
        }
        cmd.arg("--packages-select").arg(pkg);
        if !opts.base_paths.is_empty() {
            cmd.arg("--base-paths").args(opts.base_paths);
        }
        run_colcon(&mut cmd)?;
    }
    Ok(())
}

fn colcon_build_cmd(
    project_root: &Path,
    project_store: &ProjectStore,
    profile: &ResolvedProfile,
    settings: &Settings,
    overlay_env: &HashMap<String, String>,
    rust: bool,
) -> Command {
    let _ = project_store;
    let mut cmd = Command::new("colcon");
    cmd.arg("build").current_dir(project_root);
    cmd.envs(overlay_env);
    cmd.envs(settings.final_env());

    if profile.profile_dirs {
        cmd.arg("--build-base")
            .arg(profile.build_base(project_root))
            .arg("--install-base")
            .arg(profile.install_base(project_root));
    }
    if profile.symlink_install {
        cmd.arg("--symlink-install");
    }
    if let Some(jobs) = profile.parallel_jobs {
        cmd.arg("--parallel-workers").arg(jobs.to_string());
    }
    let cmake_args = settings.final_cmake_args(&profile.mixins);
    if !cmake_args.is_empty() {
        cmd.arg("--cmake-args").args(cmake_args);
    }
    let cargo_args = settings.final_cargo_args();
    if rust && !cargo_args.is_empty() {
        // The leading space keeps colcon from reading them as its options.
        cmd.arg("--cargo-args")
            .args(cargo_args.iter().map(|a| format!(" {a}")));
    }
    cmd
}

// ── test ──────────────────────────────────────────────────────────────────────

/// Options for `rosup test`.
pub struct TestOptions<'a> {
    pub packages: &'a [String],
    /// Selects `build/<profile>` and `install/<profile>` with profile dirs.
    pub profile: &'a ResolvedProfile,
    pub retest_until_pass: Option<usize>,
    /// Workspace member packages to skip (from `[workspace] exclude`).
    /// Mapped to `colcon test --packages-skip`.
    pub exclude_packages: &'a [String],
    /// `[workspace] base-paths`, passed as `--base-paths`.
    pub base_paths: &'a [String],
}

/// Run `colcon test` then print a result summary.
///
/// Retries the full test run up to `retest_until_pass` additional times on
/// failure.
pub fn test_workspace(
    project_root: &Path,
    project_store: &ProjectStore,
    test_cfg: &TestConfig,
    opts: &TestOptions<'_>,
    overlay_env: &HashMap<String, String>,
) -> Result<(), BuildError> {
    let max_attempts = 1 + opts.retest_until_pass.unwrap_or(0);
    let mut last_err: Option<BuildError> = None;

    for attempt in 1..=max_attempts {
        if attempt > 1 {
            info!("retrying failed tests (attempt {attempt}/{max_attempts})");
        }
        match run_colcon(&mut build_test_cmd(
            project_root,
            project_store,
            test_cfg,
            opts,
            overlay_env,
        )) {
            Ok(()) => {
                last_err = None;
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }

    // Print summary regardless of pass/fail.
    let mut summary = Command::new("colcon");
    summary
        .arg("test-result")
        .arg("--verbose")
        .current_dir(project_root);
    if opts.profile.profile_dirs {
        summary
            .arg("--test-result-base")
            .arg(opts.profile.build_base(project_root));
    }
    let _ = summary.status();

    match last_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

fn build_test_cmd(
    project_root: &Path,
    project_store: &ProjectStore,
    test_cfg: &TestConfig,
    opts: &TestOptions<'_>,
    overlay_env: &HashMap<String, String>,
) -> Command {
    let _ = project_store;
    let mut cmd = Command::new("colcon");
    // colcon test exits 0 when tests fail, unless asked.
    cmd.arg("test")
        .arg("--return-code-on-test-failure")
        .current_dir(project_root);
    cmd.envs(overlay_env);

    if opts.profile.profile_dirs {
        cmd.arg("--build-base")
            .arg(opts.profile.build_base(project_root))
            .arg("--install-base")
            .arg(opts.profile.install_base(project_root));
    }
    if let Some(jobs) = test_cfg.parallel_jobs {
        cmd.arg("--parallel-workers").arg(jobs.to_string());
    }
    if !opts.packages.is_empty() {
        cmd.arg("--packages-select").args(opts.packages);
    }
    if !opts.exclude_packages.is_empty() {
        cmd.arg("--packages-skip").args(opts.exclude_packages);
    }
    if !opts.base_paths.is_empty() {
        cmd.arg("--base-paths").args(opts.base_paths);
    }
    cmd
}

// ── clean ─────────────────────────────────────────────────────────────────────

/// Options for `rosup clean`.
pub struct CleanOptions<'a> {
    /// Also remove `install/` (user workspace).
    pub all: bool,
    /// Forget the project's dependency prefixes (`.rosup/dep-prefixes`; the
    /// shared cache is kept — see `rosup cache`) and remove the pre-cache
    /// `.rosup/build/`, `.rosup/install/`.
    pub deps: bool,
    /// Also remove the `.rosup/src/` links (implies `deps`).
    pub src: bool,
    /// Clean only the named packages from `build/` and `install/`.
    pub packages: &'a [String],
}

/// Remove build artifacts according to the requested scope. Returns
/// whether anything was removed.
pub fn clean(
    project_root: &Path,
    project_store: &ProjectStore,
    opts: &CleanOptions<'_>,
) -> Result<bool, BuildError> {
    let mut removed = false;
    if opts.packages.is_empty() {
        removed |= remove_if_exists(&project_root.join("build"))?;
        removed |= remove_if_exists(&project_root.join("log"))?;
        if opts.all {
            removed |= remove_if_exists(&project_root.join("install"))?;
        }
        if opts.deps || opts.src {
            removed |= crate::cache::DepLayer::remove(&project_store.root);
            removed |= remove_if_exists(&project_store.build)?;
            removed |= remove_if_exists(&project_store.install)?;
        }
        if opts.src {
            removed |= remove_if_exists(&project_store.src)?;
        }
    } else {
        for pkg in opts.packages {
            for dir in ["build", "install"] {
                let top = project_root.join(dir);
                removed |= remove_if_exists(&top.join(pkg))?;
                // Profile directories: build/<profile>/<pkg>. A profile
                // directory is a colcon base of its own (marker files), not
                // a package directory.
                for sub in std::fs::read_dir(&top).into_iter().flatten().flatten() {
                    let base = sub.path();
                    let is_base = base.join("COLCON_IGNORE").exists()
                        || base.join(".colcon_install_layout").exists();
                    if is_base {
                        removed |= remove_if_exists(&base.join(pkg))?;
                    }
                }
            }
        }
    }
    Ok(removed)
}

// ── helpers ───────────────────────────────────────────────────────────────────

fn run_colcon(cmd: &mut Command) -> Result<(), BuildError> {
    // Inherit stdio so colcon output streams directly to the terminal.
    let status = cmd.status()?;
    if !status.success() {
        return Err(BuildError::Colcon(status.code().unwrap_or(1)));
    }
    Ok(())
}

/// Remove a directory tree; `false` when it did not exist.
fn remove_if_exists(path: &Path) -> Result<bool, BuildError> {
    if !path.exists() {
        return Ok(false);
    }
    info!("removing {}", path.display());
    std::fs::remove_dir_all(path).map_err(|e| BuildError::Remove {
        path: path.to_owned(),
        source: e,
    })?;
    Ok(true)
}
