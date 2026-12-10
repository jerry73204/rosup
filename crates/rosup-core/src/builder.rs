//! Build, test, and clean orchestration.
//!
//! Wraps `colcon` with the correct environment and arguments derived from
//! `rosup.toml` configuration. All colcon output streams directly to the
//! terminal; exit codes are propagated.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;
use tracing::{debug, info, warn};

use crate::config::TestConfig;
use crate::overlay;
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

/// Build the `AMENT_PREFIX_PATH` for a colcon subprocess that needs to see the
/// dep layer installed into `<project>/.rosup/install/`.
///
/// Prepends the dep layer prefix only if `.rosup/install/` exists.
pub fn ament_prefix_with_deps(project_store: &ProjectStore, base: &str) -> String {
    let dep_install = &project_store.install;
    if dep_install.exists() {
        let prefix = dep_install.display().to_string();
        if base.is_empty() {
            prefix
        } else {
            format!("{prefix}:{base}")
        }
    } else {
        base.to_owned()
    }
}

// ── dep layer build ───────────────────────────────────────────────────────────

/// Build source-pulled worktrees in `<project>/.rosup/src/` into
/// `<project>/.rosup/install/`.
///
/// Only builds `dep_packages` and their transitive deps (via
/// `--packages-up-to`). This avoids building unneeded packages from
/// multi-package repos.
///
/// Skipped when `.rosup/src/` is empty, or — unless `rebuild` is `true` —
/// when every package in `dep_packages` is already installed in
/// `.rosup/install/`. A newly added source dep therefore triggers a build.
/// With an empty `dep_packages` (no plan available), any existing install
/// counts as up to date.
pub fn build_dep_layer(
    project_root: &Path,
    project_store: &ProjectStore,
    rebuild: bool,
    overlay_env: &HashMap<String, String>,
    dep_packages: &[String],
    deps_profile: Option<&ResolvedProfile>,
) -> Result<(), BuildError> {
    let src = &project_store.src;

    if !src.exists() {
        debug!("no .rosup/src/ — dep layer build skipped");
        return Ok(());
    }

    let has_worktrees = std::fs::read_dir(src)
        .map(|mut d| d.next().is_some())
        .unwrap_or(false);
    if !has_worktrees {
        debug!(".rosup/src/ is empty — dep layer build skipped");
        return Ok(());
    }

    if !rebuild && dep_layer_up_to_date(project_store, dep_packages) {
        debug!("dep layer already built — skipping (use --rebuild-deps to force)");
        return Ok(());
    }

    info!("building dep layer");
    let ament_prefix =
        ament_prefix_with_deps(project_store, &overlay::ament_prefix_path(overlay_env));
    // `.rosup/src/` holds links into the shared cache; give colcon the link
    // targets so discovery does not depend on following symlinks.
    let mut base_paths: Vec<PathBuf> = std::fs::read_dir(src)?
        .flatten()
        .map(|e| std::fs::canonicalize(e.path()).unwrap_or_else(|_| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    base_paths.sort();
    let mut cmd = Command::new("colcon");
    cmd.arg("build")
        .arg("--base-paths")
        .args(&base_paths)
        .arg("--build-base")
        .arg(&project_store.build)
        .arg("--install-base")
        .arg(&project_store.install)
        .current_dir(project_root);
    // Only build the packages we actually need + their transitive deps.
    // Without this, colcon builds everything in .rosup/src/ — including
    // packages with unresolved deps that our workspace doesn't need.
    if !dep_packages.is_empty() {
        cmd.arg("--packages-up-to").args(dep_packages);
    }
    cmd.envs(overlay_env);
    cmd.env("AMENT_PREFIX_PATH", ament_prefix);
    // External deps build with the `deps` profile, never the user's.
    if let Some(profile) = deps_profile {
        cmd.envs(profile.base.final_env());
        let args = profile.base.final_cmake_args(&profile.mixins);
        if !args.is_empty() {
            cmd.arg("--cmake-args").args(args);
        }
    }
    run_colcon(&mut cmd)?;
    Ok(())
}

/// Whether the dep layer install already contains everything needed.
fn dep_layer_up_to_date(project_store: &ProjectStore, dep_packages: &[String]) -> bool {
    let install = &project_store.install;
    if dep_packages.is_empty() {
        return std::fs::read_dir(install)
            .map(|mut d| d.next().is_some())
            .unwrap_or(false);
    }
    let index = install.join("share/ament_index/resource_index/packages");
    let missing: Vec<&String> = dep_packages
        .iter()
        .filter(|pkg| !index.join(pkg).exists())
        .collect();
    if !missing.is_empty() {
        debug!("dep layer missing {missing:?} — building");
    }
    missing.is_empty()
}

/// Remove packages from the dep layer install that are now workspace members.
///
/// When a user clones a dependency into the workspace source tree to work on
/// it, the stale build in `.rosup/install/` would shadow the local source.
/// This function detects the overlap and removes stale packages.
pub fn clean_stale_deps(
    project_store: &ProjectStore,
    workspace_member_names: &[String],
) -> Result<(), BuildError> {
    let ament_index = project_store
        .install
        .join("share/ament_index/resource_index/packages");
    if !ament_index.exists() {
        return Ok(());
    }

    for name in workspace_member_names {
        if ament_index.join(name).exists() {
            info!("removing stale dep `{name}` from .rosup/install/ (now a workspace member)");
            // Remove the package's share/, lib/, include/ entries.
            let share = project_store.install.join("share").join(name);
            let lib = project_store.install.join("lib").join(name);
            let include = project_store.install.join("include").join(name);
            let ament_entry = ament_index.join(name);
            for dir in [&share, &lib, &include] {
                if dir.exists() {
                    std::fs::remove_dir_all(dir).map_err(|e| BuildError::Remove {
                        path: dir.clone(),
                        source: e,
                    })?;
                }
            }
            if ament_entry.exists() {
                std::fs::remove_file(&ament_entry).map_err(|e| BuildError::Remove {
                    path: ament_entry,
                    source: e,
                })?;
            }
            // Also clean build artifacts.
            let build_dir = project_store.build.join(name);
            if build_dir.exists() {
                std::fs::remove_dir_all(&build_dir).map_err(|e| BuildError::Remove {
                    path: build_dir,
                    source: e,
                })?;
            }
        }
    }
    Ok(())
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
        run_colcon(&mut cmd)?;
    }

    for pkg in special {
        let mut cmd = colcon_build_cmd(
            project_root,
            project_store,
            profile,
            &profile.packages[pkg],
            overlay_env,
        );
        if opts.merge_install {
            cmd.arg("--merge-install");
        }
        cmd.arg("--packages-select").arg(pkg);
        run_colcon(&mut cmd)?;
    }

    write_profile_forwarders(project_root, profile)
}

fn colcon_build_cmd(
    project_root: &Path,
    project_store: &ProjectStore,
    profile: &ResolvedProfile,
    settings: &Settings,
    overlay_env: &HashMap<String, String>,
) -> Command {
    let ament_prefix =
        ament_prefix_with_deps(project_store, &overlay::ament_prefix_path(overlay_env));
    let mut cmd = Command::new("colcon");
    cmd.arg("build").current_dir(project_root);
    cmd.envs(overlay_env);
    cmd.env("AMENT_PREFIX_PATH", ament_prefix);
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
    let ament_prefix =
        ament_prefix_with_deps(project_store, &overlay::ament_prefix_path(overlay_env));
    let mut cmd = Command::new("colcon");
    cmd.arg("test").current_dir(project_root);
    cmd.envs(overlay_env);
    cmd.env("AMENT_PREFIX_PATH", ament_prefix);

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
    cmd
}

// ── clean ─────────────────────────────────────────────────────────────────────

/// Options for `rosup clean`.
pub struct CleanOptions<'a> {
    /// Also remove `install/` (user workspace).
    pub all: bool,
    /// Remove `.rosup/build/` and `.rosup/install/` (dep layer artifacts).
    pub deps: bool,
    /// Also remove `.rosup/src/` worktrees (implies `deps`).
    pub src: bool,
    /// Clean only the named packages from `build/` and `install/`.
    pub packages: &'a [String],
}

/// Remove build artifacts according to the requested scope.
pub fn clean(
    project_root: &Path,
    project_store: &ProjectStore,
    opts: &CleanOptions<'_>,
) -> Result<(), BuildError> {
    if opts.packages.is_empty() {
        remove_if_exists(&project_root.join("build"))?;
        remove_if_exists(&project_root.join("log"))?;
        if opts.all {
            remove_if_exists(&project_root.join("install"))?;
        }
        if opts.deps || opts.src {
            remove_if_exists(&project_store.build)?;
            remove_if_exists(&project_store.install)?;
        }
        if opts.src {
            remove_if_exists(&project_store.src)?;
        }
    } else {
        for pkg in opts.packages {
            for dir in ["build", "install"] {
                let top = project_root.join(dir);
                remove_if_exists(&top.join(pkg))?;
                // Profile directories: build/<profile>/<pkg>. A profile
                // directory is a colcon base of its own (marker files), not
                // a package directory.
                for sub in std::fs::read_dir(&top).into_iter().flatten().flatten() {
                    let base = sub.path();
                    let is_base = base.join("COLCON_IGNORE").exists()
                        || base.join(".colcon_install_layout").exists();
                    if is_base {
                        remove_if_exists(&base.join(pkg))?;
                    }
                }
            }
        }
    }
    Ok(())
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

fn remove_if_exists(path: &Path) -> Result<(), BuildError> {
    if !path.exists() {
        return Ok(());
    }
    info!("removing {}", path.display());
    std::fs::remove_dir_all(path).map_err(|e| BuildError::Remove {
        path: path.to_owned(),
        source: e,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with_installed(pkgs: &[&str]) -> (tempfile::TempDir, ProjectStore) {
        let tmp = tempfile::TempDir::new().unwrap();
        let store = ProjectStore::open(tmp.path());
        let index = store
            .install
            .join("share/ament_index/resource_index/packages");
        std::fs::create_dir_all(&index).unwrap();
        for pkg in pkgs {
            std::fs::write(index.join(pkg), "").unwrap();
        }
        (tmp, store)
    }

    #[test]
    fn dep_layer_up_to_date_when_all_installed() {
        let (_tmp, store) = store_with_installed(&["nav2_core", "nav2_util"]);
        let deps = vec!["nav2_core".to_owned(), "nav2_util".to_owned()];
        assert!(dep_layer_up_to_date(&store, &deps));
    }

    #[test]
    fn dep_layer_stale_when_new_dep_added() {
        let (_tmp, store) = store_with_installed(&["nav2_core"]);
        let deps = vec!["nav2_core".to_owned(), "nav2_util".to_owned()];
        assert!(!dep_layer_up_to_date(&store, &deps));
    }

    #[test]
    fn dep_layer_without_plan_uses_existing_install() {
        let (_tmp, store) = store_with_installed(&[]);
        assert!(dep_layer_up_to_date(&store, &[]));

        let empty = tempfile::TempDir::new().unwrap();
        let store = ProjectStore::open(empty.path());
        assert!(!dep_layer_up_to_date(&store, &[]));
    }
}
