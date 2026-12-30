//! Build profiles (Phase 3.6, design `docs/dev/design/build-profiles.md`).
//!
//! A profile is resolved from, lowest to highest precedence:
//!
//! 1. `[build]`
//! 2. the `inherits` chain of the profile (root first; built-in values of
//!    `dev`, `release`, `deps` below each declared profile)
//! 3. `[profile.<name>]`
//! 4. `[profile.<name>.package.<pkg>]` (and the deprecated
//!    `[build.overrides.<pkg>]`, applied to every profile)
//! 5. command-line flags
//!
//! Scalars replace; `cmake-args` and `mixins` append; `env` merges by key.
//! `build-type` becomes `-DCMAKE_BUILD_TYPE=<value>` placed before the
//! mixin and configured `cmake-args`, so an explicit `-DCMAKE_BUILD_TYPE`
//! in `cmake-args` still wins.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::config::{BuildConfig, PackageProfile, ProfileConfig, RosupConfig};

/// Profiles that exist without being declared, with their build type.
const BUILT_IN: [(&str, &str); 3] = [
    ("dev", "Debug"),
    ("release", "Release"),
    ("deps", "Release"),
];

/// The profile used when a project uses profiles and none is selected.
pub const DEFAULT_PROFILE: &str = "dev";

/// Profile used for external dependencies.
pub const DEPS_PROFILE: &str = "deps";

/// Environment variables that set build parallelism only (`--compile-jobs`),
/// left out of build hashes and fingerprints: they do not change the result.
pub fn is_parallelism_var(name: &str) -> bool {
    matches!(name, "CMAKE_BUILD_PARALLEL_LEVEL")
}

/// File in `install/` naming the profile the forwarding setup scripts
/// point to (the last one built).
pub const CURRENT_PROFILE_FILE: &str = ".rosup_profile";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProfileError {
    #[error("unknown profile `{0}` (declare it as [profile.{0}] in rosup.toml)")]
    Unknown(String),
    #[error("profile inheritance cycle: {0}")]
    Cycle(String),
}

/// Per-package-capable build settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Settings {
    pub build_type: Option<String>,
    pub cmake_args: Vec<String>,
    pub cargo_args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub mixins: Vec<String>,
    pub compile_jobs: Option<usize>,
    /// Command-line `--cmake-args`, kept last.
    pub cli_cmake_args: Vec<String>,
}

impl Settings {
    fn merge(&mut self, other: &PackageProfile) {
        if other.build_type.is_some() {
            self.build_type.clone_from(&other.build_type);
        }
        self.cmake_args.extend(other.cmake_args.iter().cloned());
        self.cargo_args.extend(other.cargo_args.iter().cloned());
        self.env.extend(other.env.clone());
        self.mixins.extend(other.mixins.iter().cloned());
        if other.compile_jobs.is_some() {
            self.compile_jobs = other.compile_jobs;
        }
    }

    /// The CMake arguments to pass: build type, mixin args, configured
    /// args, then command-line args.
    pub fn final_cmake_args(&self, mixins: &Mixins) -> Vec<String> {
        let mut args = Vec::new();
        if let Some(t) = &self.build_type {
            args.push(format!("-DCMAKE_BUILD_TYPE={t}"));
        }
        for name in &self.mixins {
            args.extend(mixins.cmake_args(name).iter().cloned());
        }
        args.extend(self.cmake_args.iter().cloned());
        args.extend(self.cli_cmake_args.iter().cloned());
        args
    }

    /// The cargo arguments of a Rust package: the configured ones, after
    /// `--release` when the build type is an optimised one and they do not
    /// choose a cargo profile themselves.
    pub fn final_cargo_args(&self) -> Vec<String> {
        let chosen = self.cargo_args.iter().any(|a| {
            matches!(a.as_str(), "--release" | "-r" | "--profile") || a.starts_with("--profile=")
        });
        let optimised = matches!(
            self.build_type.as_deref(),
            Some("Release" | "RelWithDebInfo" | "MinSizeRel")
        );
        let mut args = Vec::new();
        if optimised && !chosen {
            args.push("--release".to_owned());
        }
        args.extend(self.cargo_args.iter().cloned());
        args
    }

    /// Environment for the build, including `CMAKE_BUILD_PARALLEL_LEVEL`.
    pub fn final_env(&self) -> BTreeMap<String, String> {
        let mut env = self.env.clone();
        if let Some(j) = self.compile_jobs {
            env.insert("CMAKE_BUILD_PARALLEL_LEVEL".to_owned(), j.to_string());
        }
        env
    }
}

/// Command-line selection.
#[derive(Debug, Clone, Default)]
pub struct Selection {
    /// `--profile`, `--release` (= release), `--debug` (= dev).
    pub profile: Option<String>,
    pub cmake_args: Vec<String>,
    pub cargo_args: Vec<String>,
    /// `-j`: packages built concurrently.
    pub jobs: Option<usize>,
    pub compile_jobs: Option<usize>,
}

/// A fully merged profile.
#[derive(Debug, Clone, Default)]
pub struct ResolvedProfile {
    /// `None` for a project that does not use profiles and selected none.
    pub name: Option<String>,
    pub base: Settings,
    /// Packages whose settings differ from `base` (fully merged).
    pub packages: BTreeMap<String, Settings>,
    pub parallel_jobs: Option<usize>,
    pub symlink_install: bool,
    /// Output under `build/<name>` and `install/<name>`.
    pub profile_dirs: bool,
    pub mixins: Mixins,
    /// Deprecation and mixin warnings to show the user.
    pub warnings: Vec<String>,
}

impl ResolvedProfile {
    /// Settings for one package.
    pub fn for_package(&self, pkg: &str) -> &Settings {
        self.packages.get(pkg).unwrap_or(&self.base)
    }

    /// `build/` or `build/<profile>/`.
    pub fn build_base(&self, project_root: &Path) -> PathBuf {
        self.subdir(project_root, "build")
    }

    /// `install/` or `install/<profile>/`.
    pub fn install_base(&self, project_root: &Path) -> PathBuf {
        self.subdir(project_root, "install")
    }

    fn subdir(&self, root: &Path, dir: &str) -> PathBuf {
        match (&self.name, self.profile_dirs) {
            (Some(name), true) => root.join(dir).join(name),
            _ => root.join(dir),
        }
    }
}

/// Every selectable profile name: the built-ins (`dev`, `release`,
/// `deps`) and the project's `[profile.<name>]` tables, sorted.
pub fn names(config: Option<&RosupConfig>) -> Vec<String> {
    let mut names: Vec<String> = BUILT_IN
        .iter()
        .map(|(n, _)| (*n).to_owned())
        .chain(config.into_iter().flat_map(|c| c.profile.keys().cloned()))
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Whether the project uses profiles: any `[profile.*]` or
/// `profile-dirs = true`. Others keep the pre-profile behaviour.
pub fn uses_profiles(config: &RosupConfig) -> bool {
    !config.profile.is_empty() || config.build.profile_dirs == Some(true)
}

/// The profile a command selects: the explicit one, else `dev` for a
/// project that uses profiles, else none.
pub fn selected_name(config: &RosupConfig, explicit: Option<&str>) -> Option<String> {
    explicit
        .map(str::to_owned)
        .or_else(|| uses_profiles(config).then(|| DEFAULT_PROFILE.to_owned()))
}

/// Resolve the selected profile.
pub fn resolve(config: &RosupConfig, sel: &Selection) -> Result<ResolvedProfile, ProfileError> {
    let name = selected_name(config, sel.profile.as_deref());
    resolve_named(config, name.as_deref(), sel, Mixins::load_default())
}

/// [`resolve`] with explicit name and mixins (for tests and the deps
/// profile).
pub fn resolve_named(
    config: &RosupConfig,
    name: Option<&str>,
    sel: &Selection,
    mixins: Mixins,
) -> Result<ResolvedProfile, ProfileError> {
    let build: &BuildConfig = &config.build;
    let mut out = ResolvedProfile {
        name: name.map(str::to_owned),
        base: Settings {
            build_type: build.build_type.clone(),
            cmake_args: build.cmake_args.clone(),
            cargo_args: build.cargo_args.clone(),
            env: build.env.clone(),
            mixins: build.mixins.clone(),
            compile_jobs: build.compile_jobs,
            cli_cmake_args: Vec::new(),
        },
        parallel_jobs: build.parallel_jobs,
        symlink_install: build.symlink_install,
        profile_dirs: build.profile_dirs.unwrap_or(false),
        ..ResolvedProfile::default()
    };

    let chain = match name {
        Some(name) => chain(config, name)?,
        None => Vec::new(),
    };
    for layer in &chain {
        out.base.merge(&as_package_profile(layer));
        if layer.parallel_jobs.is_some() {
            out.parallel_jobs = layer.parallel_jobs;
        }
        if let Some(s) = layer.symlink_install {
            out.symlink_install = s;
        }
    }

    // Per-package settings: deprecated overrides first, then the chain.
    let mut overrides: Vec<_> = build.overrides.iter().collect();
    overrides.sort_by_key(|(k, _)| *k);
    for (pkg, o) in overrides {
        out.warnings.push(format!(
            "[build.overrides.{pkg}] is deprecated; use [profile.<name>.package.{pkg}]"
        ));
        if o.parallel_jobs.is_some() {
            out.warnings.push(format!(
                "[build.overrides.{pkg}] parallel-jobs ignored: it counts packages, \
                 so it cannot apply to one; use compile-jobs"
            ));
        }
        let entry = out
            .packages
            .entry(pkg.clone())
            .or_insert_with(|| out.base.clone());
        entry.cmake_args.extend(o.cmake_args.iter().cloned());
    }
    for layer in &chain {
        for (pkg, p) in &layer.package {
            out.packages
                .entry(pkg.clone())
                .or_insert_with(|| out.base.clone())
                .merge(p);
        }
    }

    // Command line.
    if sel.jobs.is_some() {
        out.parallel_jobs = sel.jobs;
    }
    for s in std::iter::once(&mut out.base).chain(out.packages.values_mut()) {
        s.cli_cmake_args.clone_from(&sel.cmake_args);
        s.cargo_args.extend(sel.cargo_args.iter().cloned());
        if sel.compile_jobs.is_some() {
            s.compile_jobs = sel.compile_jobs;
        }
    }

    // Profile-level mixin keys.
    let names: Vec<String> = out.base.mixins.clone();
    for m in &names {
        match mixins.get(m) {
            Some(mixin) => {
                if let Some(s) = mixin.symlink_install {
                    out.symlink_install = s;
                }
                if mixin.parallel_workers.is_some() && sel.jobs.is_none() {
                    out.parallel_jobs = mixin.parallel_workers;
                }
            }
            None => out.warnings.push(format!(
                "unknown colcon mixin `{m}` (run `colcon mixin update`?)"
            )),
        }
    }
    out.warnings.extend(mixins.warnings.iter().cloned());
    out.mixins = mixins;
    Ok(out)
}

fn as_package_profile(p: &ProfileConfig) -> PackageProfile {
    PackageProfile {
        build_type: p.build_type.clone(),
        cmake_args: p.cmake_args.clone(),
        cargo_args: p.cargo_args.clone(),
        env: p.env.clone(),
        mixins: p.mixins.clone(),
        compile_jobs: p.compile_jobs,
    }
}

fn built_in(name: &str) -> Option<ProfileConfig> {
    BUILT_IN
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, build_type)| ProfileConfig {
            build_type: Some((*build_type).to_owned()),
            ..ProfileConfig::default()
        })
}

/// The layers of profile `name`, root first. Each profile contributes its
/// built-in values (if any) and then its declaration.
fn chain(config: &RosupConfig, name: &str) -> Result<Vec<ProfileConfig>, ProfileError> {
    let mut names: Vec<String> = Vec::new();
    let mut current = Some(name.to_owned());
    while let Some(n) = current {
        if names.contains(&n) {
            names.push(n);
            return Err(ProfileError::Cycle(names.join(" → ")));
        }
        let declared = config.profile.get(&n);
        if declared.is_none() && built_in(&n).is_none() {
            return Err(ProfileError::Unknown(n));
        }
        current = declared.and_then(|p| p.inherits.clone());
        names.push(n);
    }
    let mut layers = Vec::new();
    for n in names.iter().rev() {
        layers.extend(built_in(n));
        if let Some(p) = config.profile.get(n) {
            layers.push(p.clone());
        }
    }
    Ok(layers)
}

// ── colcon mixins ───────────────────────────────────────────────────────────

/// Arguments of one colcon mixin for the `build` verb that rosup maps.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Mixin {
    pub cmake_args: Vec<String>,
    pub symlink_install: Option<bool>,
    pub parallel_workers: Option<usize>,
}

/// The `build` mixins installed with `colcon mixin add/update`.
#[derive(Debug, Clone, Default)]
pub struct Mixins {
    by_name: HashMap<String, Mixin>,
    warnings: Vec<String>,
}

impl Mixins {
    /// Mixins from `$COLCON_HOME/mixin` (default `~/.colcon/mixin`).
    pub fn load_default() -> Self {
        let home = std::env::var_os("COLCON_HOME")
            .map(PathBuf::from)
            .or_else(|| dirs::home_dir().map(|h| h.join(".colcon")));
        match home {
            Some(h) => Self::load(&h.join("mixin")),
            None => Self::default(),
        }
    }

    /// Mixins from every `*.mixin` file under `dir` (one level of
    /// repository directories, as colcon-mixin stores them).
    pub fn load(dir: &Path) -> Self {
        let mut out = Self::default();
        let mut files = Vec::new();
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                for f in std::fs::read_dir(&path).into_iter().flatten().flatten() {
                    files.push(f.path());
                }
            } else {
                files.push(path);
            }
        }
        files.retain(|f| f.extension().is_some_and(|e| e == "mixin"));
        files.sort();
        for file in files {
            out.load_file(&file);
        }
        out
    }

    fn load_file(&mut self, file: &Path) {
        let Ok(text) = std::fs::read_to_string(file) else {
            return;
        };
        let Ok(doc) = serde_yaml::from_str::<serde_yaml::Value>(&text) else {
            self.warnings
                .push(format!("cannot parse colcon mixin file {}", file.display()));
            return;
        };
        let Some(build) = doc.get("build").and_then(|b| b.as_mapping()) else {
            return;
        };
        for (name, args) in build {
            let (Some(name), Some(args)) = (name.as_str(), args.as_mapping()) else {
                continue;
            };
            let mut mixin = Mixin::default();
            for (key, value) in args {
                match key.as_str() {
                    Some("cmake-args") => {
                        mixin.cmake_args = value
                            .as_sequence()
                            .into_iter()
                            .flatten()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect();
                    }
                    Some("symlink-install") => mixin.symlink_install = value.as_bool(),
                    Some("parallel-workers") => {
                        mixin.parallel_workers = value.as_u64().map(|n| n as usize);
                    }
                    Some(other) => self.warnings.push(format!(
                        "colcon mixin `{name}`: `{other}` is not supported by rosup, ignored"
                    )),
                    None => {}
                }
            }
            self.by_name.insert(name.to_owned(), mixin);
        }
    }

    pub fn get(&self, name: &str) -> Option<&Mixin> {
        self.by_name.get(name)
    }

    fn cmake_args(&self, name: &str) -> &[String] {
        self.get(name).map_or(&[], |m| &m.cmake_args)
    }

    /// Mixins from explicit entries (tests).
    pub fn from_entries(entries: impl IntoIterator<Item = (String, Mixin)>) -> Self {
        Self {
            by_name: entries.into_iter().collect(),
            warnings: Vec::new(),
        }
    }
}

// ── profile output directories ──────────────────────────────────────────────

/// Point `install/setup.*` and `install/local_setup.*` at
/// `install/<profile>/` and record the profile in
/// `install/.rosup_profile`.
///
/// Returns `false` (and writes nothing) when `install/` is a flat colcon
/// install, whose own `setup.*` must not be replaced.
pub fn write_forwarders(project_root: &Path, profile: &str) -> std::io::Result<bool> {
    let install = project_root.join("install");
    if install.join(".colcon_install_layout").exists() {
        return Ok(false);
    }
    std::fs::create_dir_all(&install)?;
    let target = install.join(profile);
    for script in ["setup", "local_setup"] {
        for ext in ["sh", "bash", "zsh"] {
            let file = format!("{script}.{ext}");
            // bash and zsh find the script's own directory, so a moved or
            // copied workspace still sources its own tree (as colcon's
            // scripts do); POSIX sh cannot, and uses the build-time path.
            let here = match ext {
                "bash" => {
                    Some("$(builtin cd \"$(dirname \"${BASH_SOURCE[0]}\")\" > /dev/null && pwd)")
                }
                "zsh" => Some("$(builtin cd -q \"$(dirname \"${(%):-%N}\")\" > /dev/null && pwd)"),
                _ => None,
            };
            let source = match here {
                Some(dir) => format!("{dir}/{profile}/{file}"),
                None => target.join(&file).display().to_string(),
            };
            std::fs::write(
                install.join(&file),
                format!(
                    "# Generated by rosup: forwards to the `{profile}` profile, the last one built.\n\
                     . \"{source}\"\n"
                ),
            )?;
        }
    }
    std::fs::write(install.join(CURRENT_PROFILE_FILE), format!("{profile}\n"))?;
    Ok(true)
}

/// The profile `install/setup.*` currently forwards to.
pub fn current_profile(project_root: &Path) -> Option<String> {
    std::fs::read_to_string(project_root.join("install").join(CURRENT_PROFILE_FILE))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::fixture_path;

    fn config(toml: &str) -> RosupConfig {
        toml::from_str(&format!("[package]\nname = \"p\"\n{toml}")).unwrap()
    }

    fn resolve_with(cfg: &RosupConfig, sel: &Selection) -> ResolvedProfile {
        let name = selected_name(cfg, sel.profile.as_deref());
        resolve_named(cfg, name.as_deref(), sel, Mixins::default()).unwrap()
    }

    fn args(p: &ResolvedProfile, pkg: &str) -> Vec<String> {
        p.for_package(pkg).final_cmake_args(&p.mixins)
    }

    #[test]
    fn release_profiles_build_rust_packages_optimised() {
        let cfg = config(
            "[build]\ncargo-args = [\"--locked\"]\n[profile.fast]\ninherits = \"release\"\n\
             cargo-args = [\"--profile=bench\"]\n",
        );
        let args = |name: &str| {
            resolve_named(&cfg, Some(name), &Selection::default(), Mixins::default())
                .unwrap()
                .base
                .final_cargo_args()
        };
        assert_eq!(args("dev"), ["--locked"]);
        assert_eq!(args("release"), ["--release", "--locked"]);
        assert_eq!(args("fast"), ["--locked", "--profile=bench"]);
    }

    #[test]
    fn names_lists_builtins_and_declared() {
        assert_eq!(names(Some(&config(""))), ["deps", "dev", "release"]);
        let cfg = config("[profile.ci]\ninherits = \"release\"\n[profile.dev]\n");
        assert_eq!(names(Some(&cfg)), ["ci", "deps", "dev", "release"]);
    }

    #[test]
    fn legacy_project_has_no_profile_and_no_build_type() {
        let cfg = config("[build]\ncmake-args = [\"-DFOO=1\"]\n");
        let p = resolve_with(&cfg, &Selection::default());
        assert_eq!(p.name, None);
        assert_eq!(args(&p, "x"), ["-DFOO=1"]);
        assert_eq!(p.build_base(Path::new("/w")), Path::new("/w/build"));
    }

    #[test]
    fn release_flag_on_legacy_project_uses_builtin_release() {
        let cfg = config("[build]\ncmake-args = [\"-DFOO=1\"]\n");
        let sel = Selection {
            profile: Some("release".into()),
            ..Selection::default()
        };
        let p = resolve_with(&cfg, &sel);
        assert_eq!(args(&p, "x"), ["-DCMAKE_BUILD_TYPE=Release", "-DFOO=1"]);
        assert!(!p.profile_dirs, "flat layout kept");
    }

    #[test]
    fn profiles_default_to_dev_and_merge_in_order() {
        let cfg = config(
            r#"
[build]
cmake-args = ["-DA=1"]
env = { X = "build", Y = "build" }
parallel-jobs = 8

[profile.dev]
cmake-args = ["-DB=1"]

[profile.asan]
inherits = "dev"
cmake-args = ["-DC=1"]
env = { Y = "asan" }
compile-jobs = 2

[profile.asan.package.my_msgs]
build-type = "RelWithDebInfo"
cmake-args = ["-DD=1"]
"#,
        );
        let p = resolve_with(&cfg, &Selection::default());
        assert_eq!(p.name.as_deref(), Some("dev"));
        assert_eq!(
            args(&p, "x"),
            ["-DCMAKE_BUILD_TYPE=Debug", "-DA=1", "-DB=1"]
        );

        let sel = Selection {
            profile: Some("asan".into()),
            cmake_args: vec!["-DCLI=1".into()],
            jobs: Some(3),
            ..Selection::default()
        };
        let p = resolve_with(&cfg, &sel);
        assert_eq!(
            args(&p, "x"),
            [
                "-DCMAKE_BUILD_TYPE=Debug",
                "-DA=1",
                "-DB=1",
                "-DC=1",
                "-DCLI=1"
            ]
        );
        assert_eq!(
            args(&p, "my_msgs"),
            [
                "-DCMAKE_BUILD_TYPE=RelWithDebInfo",
                "-DA=1",
                "-DB=1",
                "-DC=1",
                "-DD=1",
                "-DCLI=1"
            ]
        );
        assert_eq!(p.parallel_jobs, Some(3));
        let env = p.base.final_env();
        assert_eq!(env["X"], "build");
        assert_eq!(env["Y"], "asan");
        assert_eq!(env["CMAKE_BUILD_PARALLEL_LEVEL"], "2");
    }

    #[test]
    fn unknown_profile_and_cycles_are_errors() {
        let cfg = config("[profile.a]\ninherits = \"b\"\n[profile.b]\ninherits = \"a\"\n");
        let err = resolve_named(&cfg, Some("a"), &Selection::default(), Mixins::default());
        assert_eq!(err.unwrap_err(), ProfileError::Cycle("a → b → a".into()));
        let err = resolve_named(&cfg, Some("nope"), &Selection::default(), Mixins::default());
        assert_eq!(err.unwrap_err(), ProfileError::Unknown("nope".into()));
    }

    #[test]
    fn deprecated_overrides_append_and_warn() {
        let cfg = config(
            "[build]\ncmake-args = [\"-DA=1\"]\n[build.overrides.my_msgs]\n\
             cmake-args = [\"-DO=1\"]\nparallel-jobs = 2\n",
        );
        let p = resolve_with(&cfg, &Selection::default());
        assert_eq!(args(&p, "my_msgs"), ["-DA=1", "-DO=1"]);
        assert_eq!(p.warnings.len(), 2);
    }

    #[test]
    fn profile_dirs_layout() {
        let cfg = config("[build]\nprofile-dirs = true\n");
        let p = resolve_with(&cfg, &Selection::default());
        assert_eq!(p.build_base(Path::new("/w")), Path::new("/w/build/dev"));
        assert_eq!(p.install_base(Path::new("/w")), Path::new("/w/install/dev"));
    }

    #[test]
    fn mixins_are_loaded_and_applied() {
        let mixins = Mixins::load(&fixture_path("colcon_mixin"));
        assert_eq!(
            mixins.get("ccache").unwrap().cmake_args,
            [
                "-DCMAKE_C_COMPILER_LAUNCHER=ccache",
                "-DCMAKE_CXX_COMPILER_LAUNCHER=ccache"
            ]
        );
        let cfg = config("[build]\nmixins = [\"ccache\", \"nolink\"]\ncmake-args = [\"-DA=1\"]\n");
        let p = resolve_named(&cfg, None, &Selection::default(), mixins).unwrap();
        assert_eq!(
            args(&p, "x"),
            [
                "-DCMAKE_C_COMPILER_LAUNCHER=ccache",
                "-DCMAKE_CXX_COMPILER_LAUNCHER=ccache",
                "-DA=1"
            ]
        );
        assert!(!p.symlink_install, "nolink mixin turns symlink-install off");
        assert!(p.warnings.iter().any(|w| w.contains("event-handlers")));
    }

    #[test]
    fn forwarders_point_to_profile() {
        let tmp = tempfile::TempDir::new().unwrap();
        assert!(write_forwarders(tmp.path(), "release").unwrap());
        let fwd = std::fs::read_to_string(tmp.path().join("install/setup.bash")).unwrap();
        // Relative to the script, so a moved workspace sources its own tree.
        assert!(fwd.contains("${BASH_SOURCE[0]}") && fwd.contains("/release/setup.bash"));
        let sh = std::fs::read_to_string(tmp.path().join("install/setup.sh")).unwrap();
        assert!(sh.contains("install/release/setup.sh"));
        assert_eq!(current_profile(tmp.path()).as_deref(), Some("release"));
    }
}
