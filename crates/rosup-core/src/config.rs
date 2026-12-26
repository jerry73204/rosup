use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};

/// Top-level rosup.toml structure. Either `package` or `workspace` must be set,
/// but not both.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RosupConfig {
    pub package: Option<PackageConfig>,
    pub workspace: Option<WorkspaceConfig>,
    #[serde(default)]
    pub resolve: ResolveConfig,
    #[serde(default)]
    pub build: BuildConfig,
    #[serde(default)]
    pub test: TestConfig,
    /// Named build profiles (`[profile.<name>]`, see `profile.rs`).
    #[serde(default)]
    pub profile: BTreeMap<String, ProfileConfig>,
}

impl RosupConfig {
    pub fn mode(&self) -> eyre::Result<ProjectMode> {
        match (&self.package, &self.workspace) {
            (Some(_), None) => Ok(ProjectMode::Package),
            (None, Some(_)) => Ok(ProjectMode::Workspace),
            (Some(_), Some(_)) => {
                eyre::bail!("`[package]` and `[workspace]` cannot both be set in rosup.toml");
            }
            (None, None) => {
                eyre::bail!("rosup.toml must contain either `[package]` or `[workspace]`");
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectMode {
    Package,
    Workspace,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageConfig {
    /// Must match `<name>` in package.xml.
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceConfig {
    /// Glob patterns for member package directories.
    ///
    /// When absent, rosup auto-discovers packages using Colcon's rules
    /// (respecting `COLCON_IGNORE`, `AMENT_IGNORE`, `CATKIN_IGNORE`).
    /// When present, each entry is a glob: `*` matches one path segment,
    /// `**` matches across directory boundaries.
    #[serde(default)]
    pub members: Option<Vec<String>>,
    /// Directories auto-discovery searches (colcon's `--base-paths`),
    /// relative to the project root. Default: the project root.
    #[serde(default, rename = "base-paths")]
    pub base_paths: Vec<String>,
    /// Glob patterns to exclude from member discovery (applied in both modes).
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Debug, Default, Deserialize, Clone)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ResolveConfig {
    /// ROS distribution (e.g. "jazzy"). Auto-detected from environment if absent.
    pub ros_distro: Option<String>,
    /// Install prefix of the base distro. Defaults to `/opt/ros/<ros-distro>`
    /// (`$ROSUP_DISTRO_ROOT/<ros-distro>` when that is set).
    pub distro_prefix: Option<std::path::PathBuf>,
    /// Ament install prefixes to activate, in underlay→overlay order.
    #[serde(default)]
    pub overlays: Vec<std::path::PathBuf>,
    /// Dependency resolution preference.
    #[serde(default)]
    pub source_preference: SourcePreference,
    /// Which ref of a rosdistro source dep to check out.
    #[serde(default)]
    pub source_ref: SourceRef,
    /// Custom rosdistro `index.yaml` (URL, `file://` URL, or path). Falls back
    /// to `ROSDISTRO_INDEX_URL`, then the public index.
    pub index: Option<String>,
    /// Per-dependency source overrides.
    #[serde(default)]
    pub overrides: HashMap<String, DepOverride>,
    /// Dependency names to ignore during resolution. Use this for deps that
    /// are erroneous in upstream package.xml files you cannot modify, or for
    /// deps only available on other platforms.
    #[serde(default)]
    pub ignore_deps: Vec<String>,
    /// Patch files applied to source dependencies before they are built:
    /// package name to patch paths (relative to the project root, applied
    /// with `git apply -p1` in the package's directory).
    #[serde(default)]
    pub patches: std::collections::BTreeMap<String, Vec<String>>,
    /// Extra rosdep rule files (URLs or paths, relative to the project root)
    /// for private rosdep keys. Applied through a rosup-managed sources
    /// directory; `/etc/ros/rosdep` is left untouched.
    #[serde(default)]
    pub rosdep_sources: Vec<String>,
    /// Additional source registries (.repos files, git repos) to check during
    /// resolution. Checked right after `overrides`, before ament, rosdep, and
    /// rosdistro (see docs/dev/design/dependency-model.md).
    #[serde(default)]
    pub sources: Vec<SourceRepo>,
    /// Registry metadata overlay (yanks, advisories, keywords, release tag
    /// records, source mirror): a git URL or a local path, or `false`.
    /// Falls back to `ROSUP_REGISTRY_OVERLAY`, then the public overlay
    /// (`registry::fetch::DEFAULT_LOCATION`).
    pub registry_overlay: Option<crate::registry::fetch::OverlaySetting>,
}

/// A named repository of packages: a `.repos` file, a rosdistro index, or a
/// direct git repo (`docs/dev/design/repositories.md`).
///
/// Exactly one of `repos`, `index`, or `git` must be set. Repositories are
/// tried in the order they are listed; the first that provides a package
/// supplies it.
///
/// ```toml
/// # .repos file (multiple repos), path or URL
/// [[resolve.sources]]
/// name = "autoware"
/// repos = "autoware.repos"
///
/// # rosdistro index
/// [[resolve.sources]]
/// name = "acme"
/// index = "https://git.acme.example/rosdistro/raw/main/index-v4.yaml"
///
/// # Direct git repo (Cargo-style)
/// [[resolve.sources]]
/// name = "my-fork"
/// git = "https://github.com/myfork/navigation2.git"
/// branch = "humble"       # or tag = "1.5.0" or rev = "abc123"
/// packages = ["nav2_*"]   # optional scope
/// ```
#[derive(Debug, Deserialize, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct SourceRepo {
    /// Name of this repository, used in pins, output, and `rosup.lock`.
    pub name: String,
    /// A .repos file: a path relative to the project root, a `file://`
    /// URL, or an `http(s)://` URL.
    pub repos: Option<String>,
    /// A rosdistro index (`index-v4.yaml`): path or URL.
    pub index: Option<String>,
    /// Distribution of `index` to use (default: the project's distro).
    pub distro: Option<String>,
    /// Git clone URL (direct repo source).
    pub git: Option<String>,
    /// Branch to checkout (only with `git`).
    pub branch: Option<String>,
    /// Tag to checkout (only with `git`).
    pub tag: Option<String>,
    /// Exact commit to checkout (only with `git`).
    pub rev: Option<String>,
    /// Package name patterns (`*` matches any run of characters) this
    /// repository may supply. Empty means every package it holds.
    #[serde(default)]
    pub packages: Vec<String>,
}

/// Name of the implicit last repository: stock ROS (ament environment,
/// rosdep, rosdistro).
pub const STOCK_REPOSITORY: &str = "ros";

impl SourceRepo {
    /// Whether this repository may supply `pkg` (its `packages` scope).
    pub fn in_scope(&self, pkg: &str) -> bool {
        self.packages.is_empty() || self.packages.iter().any(|p| glob_match(p, pkg))
    }
}

/// Match `name` against `pattern`, where `*` matches any run of characters.
pub fn glob_match(pattern: &str, name: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !name.starts_with(first) || name.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    if !name.ends_with(last) {
        return false;
    }
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(i) => rest = &rest[i + part.len()..],
            None => return false,
        }
    }
    true
}

impl ResolveConfig {
    /// Check the `[[resolve.sources]]` and `[resolve.overrides]` entries
    /// that serde cannot check on its own.
    pub fn validate(&self) -> eyre::Result<()> {
        let mut names = std::collections::HashSet::new();
        for src in &self.sources {
            if src.name == STOCK_REPOSITORY {
                eyre::bail!(
                    "[[resolve.sources]] name `{STOCK_REPOSITORY}` is reserved for stock ROS"
                );
            }
            if !names.insert(src.name.as_str()) {
                eyre::bail!("[[resolve.sources]] name `{}` is used twice", src.name);
            }
            let kinds = [&src.repos, &src.index, &src.git]
                .iter()
                .filter(|k| k.is_some())
                .count();
            if kinds != 1 {
                eyre::bail!(
                    "[[resolve.sources]] `{}` must set exactly one of `repos`, `index`, `git`",
                    src.name
                );
            }
            if src.git.is_none() && (src.branch.is_some() || src.tag.is_some() || src.rev.is_some())
            {
                eyre::bail!(
                    "[[resolve.sources]] `{}`: `branch`, `tag`, `rev` need `git`",
                    src.name
                );
            }
            if src.index.is_none() && src.distro.is_some() {
                eyre::bail!("[[resolve.sources]] `{}`: `distro` needs `index`", src.name);
            }
        }
        for (pkg, ov) in &self.overrides {
            match (&ov.git, &ov.source) {
                (Some(_), None) => {}
                (None, Some(source)) => {
                    if ov.branch.is_some() || ov.rev.is_some() {
                        eyre::bail!(
                            "[resolve.overrides.{pkg}]: `branch` and `rev` need `git`, not `source`"
                        );
                    }
                    if source != STOCK_REPOSITORY && !names.contains(source.as_str()) {
                        eyre::bail!(
                            "[resolve.overrides.{pkg}]: no [[resolve.sources]] named `{source}` \
                             (use `{STOCK_REPOSITORY}` for stock ROS)"
                        );
                    }
                }
                _ => {
                    eyre::bail!(
                        "[resolve.overrides.{pkg}] must set exactly one of `git`, `source`"
                    );
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Default, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourcePreference {
    /// Prefer rosdep binary packages; fall back to source.
    #[default]
    Auto,
    /// Always use rosdep binary packages.
    Binary,
    /// Always pull source.
    Source,
}

/// Which ref of a rosdistro source dependency to check out.
#[derive(Debug, Default, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SourceRef {
    /// The released version: the bloom release repository at its release
    /// tag (falls back to the development branch for unreleased repos).
    #[default]
    Release,
    /// The development branch (`source.url` @ `source.version`).
    Dev,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct DepOverride {
    /// Fork to build the package from.
    pub git: Option<String>,
    pub branch: Option<String>,
    pub rev: Option<String>,
    /// Take the package from this `[[resolve.sources]]` repository only;
    /// `"ros"` skips every listed repository.
    pub source: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default, rename_all = "kebab-case")]
pub struct BuildConfig {
    #[serde(default)]
    pub cmake_args: Vec<String>,
    /// Arguments for cargo in Rust packages (`ament_cargo`).
    pub cargo_args: Vec<String>,
    /// Packages built concurrently.
    pub parallel_jobs: Option<usize>,
    pub symlink_install: bool,
    /// `CMAKE_BUILD_TYPE` for every profile (profiles may override it).
    pub build_type: Option<String>,
    /// Extra environment variables for the build.
    pub env: BTreeMap<String, String>,
    /// colcon mixin names (`~/.colcon/mixin`).
    pub mixins: Vec<String>,
    /// Compiler jobs within one package (`CMAKE_BUILD_PARALLEL_LEVEL`).
    pub compile_jobs: Option<usize>,
    /// Per-profile output directories `build/<profile>`, `install/<profile>`.
    pub profile_dirs: Option<bool>,
    /// Build engine: `native` (default) or `colcon`.
    pub engine: Option<BuildEngine>,
    /// Per-package build overrides. Deprecated: use
    /// `[profile.<name>.package.<pkg>]`.
    #[serde(default)]
    pub overrides: HashMap<String, BuildOverride>,
}

impl Default for BuildConfig {
    fn default() -> Self {
        Self {
            cmake_args: Vec::new(),
            cargo_args: Vec::new(),
            parallel_jobs: None,
            symlink_install: true,
            build_type: None,
            env: BTreeMap::new(),
            mixins: Vec::new(),
            compile_jobs: None,
            profile_dirs: None,
            engine: None,
            overrides: HashMap::new(),
        }
    }
}

/// Which engine `rosup build` / `rosup test` use.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BuildEngine {
    /// Delegate to `colcon`.
    Colcon,
    /// rosup's own build engine (`build/`); build types it has no task
    /// for fall back to colcon per package.
    #[default]
    Native,
}

/// `[profile.<name>]`.
#[derive(Debug, Default, Deserialize, Clone)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct ProfileConfig {
    /// Profile whose settings this one starts from.
    pub inherits: Option<String>,
    pub build_type: Option<String>,
    #[serde(default)]
    pub cmake_args: Vec<String>,
    #[serde(default)]
    pub cargo_args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub mixins: Vec<String>,
    pub compile_jobs: Option<usize>,
    pub parallel_jobs: Option<usize>,
    pub symlink_install: Option<bool>,
    /// `[profile.<name>.package.<pkg>]`.
    #[serde(default)]
    pub package: BTreeMap<String, PackageProfile>,
}

/// `[profile.<name>.package.<pkg>]`: settings valid for one package.
#[derive(Debug, Default, Deserialize, Clone)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct PackageProfile {
    pub build_type: Option<String>,
    #[serde(default)]
    pub cmake_args: Vec<String>,
    #[serde(default)]
    pub cargo_args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub mixins: Vec<String>,
    pub compile_jobs: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct BuildOverride {
    #[serde(default)]
    pub cmake_args: Vec<String>,
    pub parallel_jobs: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct TestConfig {
    pub parallel_jobs: Option<usize>,
    pub retest_until_pass: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> RosupConfig {
        toml::from_str(s).expect("parse failed")
    }

    #[test]
    fn resolve_source_ref_and_index() {
        let cfg = parse("[package]\nname = \"p\"\n");
        assert_eq!(cfg.resolve.source_ref, SourceRef::Release);
        assert_eq!(cfg.resolve.index, None);

        let cfg = parse(
            r#"[package]
name = "p"

[resolve]
source-ref = "dev"
index = "https://example.com/rosdistro/index.yaml"
"#,
        );
        assert_eq!(cfg.resolve.source_ref, SourceRef::Dev);
        assert_eq!(
            cfg.resolve.index.as_deref(),
            Some("https://example.com/rosdistro/index.yaml")
        );
    }

    #[test]
    fn package_mode() {
        let cfg = parse(
            r#"[package]
name = "my_pkg"
"#,
        );
        assert_eq!(cfg.mode().unwrap(), ProjectMode::Package);
        assert_eq!(cfg.package.unwrap().name, "my_pkg");
    }

    #[test]
    fn workspace_mode_with_members() {
        let cfg = parse(
            r#"[workspace]
members = ["src/*"]
"#,
        );
        assert_eq!(cfg.mode().unwrap(), ProjectMode::Workspace);
        assert_eq!(
            cfg.workspace.unwrap().members,
            Some(vec!["src/*".to_owned()])
        );
    }

    #[test]
    fn workspace_mode_auto_discovery() {
        let cfg = parse("[workspace]\n");
        assert_eq!(cfg.mode().unwrap(), ProjectMode::Workspace);
        let ws = cfg.workspace.unwrap();
        assert!(ws.members.is_none());
        assert!(ws.exclude.is_empty());
    }

    #[test]
    fn both_sections_rejected() {
        let cfg = parse(
            r#"[package]
name = "x"
[workspace]
members = []
"#,
        );
        assert!(cfg.mode().is_err());
    }

    #[test]
    fn neither_section_rejected() {
        let cfg = parse("");
        assert!(cfg.mode().is_err());
    }

    #[test]
    fn resolve_override() {
        let cfg = parse(
            r#"[package]
name = "my_pkg"

[resolve.overrides.nav2_core]
git = "https://github.com/fork/nav2.git"
branch = "my-fix"
"#,
        );
        let ov = &cfg.resolve.overrides["nav2_core"];
        assert_eq!(ov.git.as_deref(), Some("https://github.com/fork/nav2.git"));
        assert_eq!(ov.branch.as_deref(), Some("my-fix"));
    }

    fn validate(s: &str) -> eyre::Result<()> {
        parse(&format!("[package]\nname = \"p\"\n{s}"))
            .resolve
            .validate()
    }

    #[test]
    fn repositories_and_pins_are_validated() {
        let ok = r#"
[[resolve.sources]]
name = "ports"
repos = "https://example.com/ports.repos"
packages = ["tf2*", "angles"]

[[resolve.sources]]
name = "acme"
index = "index-v4.yaml"
distro = "humble"

[resolve.overrides]
tf2_ros = { source = "ros" }
angles = { source = "ports" }
"#;
        validate(ok).unwrap();
        let cfg = parse(&format!("[package]\nname = \"p\"\n{ok}"));
        assert!(cfg.resolve.sources[0].in_scope("tf2_eigen"));
        assert!(!cfg.resolve.sources[0].in_scope("rclcpp"));
        assert!(cfg.resolve.sources[1].in_scope("anything"));

        for bad in [
            "[[resolve.sources]]\nname = \"ros\"\nrepos = \"a.repos\"\n",
            "[[resolve.sources]]\nname = \"a\"\nrepos = \"a.repos\"\ngit = \"u\"\n",
            "[[resolve.sources]]\nname = \"a\"\n",
            "[[resolve.sources]]\nname = \"a\"\nrepos = \"a.repos\"\nbranch = \"x\"\n",
            "[[resolve.sources]]\nname = \"a\"\nrepos = \"a.repos\"\ndistro = \"humble\"\n",
            "[[resolve.sources]]\nname = \"a\"\nrepos = \"a.repos\"\n\
             [[resolve.sources]]\nname = \"a\"\nrepos = \"b.repos\"\n",
            "[resolve.overrides]\nx = { source = \"nope\" }\n",
            "[resolve.overrides]\nx = { source = \"ros\", git = \"u\" }\n",
            "[resolve.overrides]\nx = { branch = \"b\" }\n",
        ] {
            assert!(validate(bad).is_err(), "accepted: {bad}");
        }
    }

    #[test]
    fn glob_patterns() {
        assert!(glob_match("tf2", "tf2"));
        assert!(!glob_match("tf2", "tf2_ros"));
        assert!(glob_match("tf2_*", "tf2_ros"));
        assert!(!glob_match("tf2_*", "tf2"));
        assert!(glob_match("*_msgs", "geometry_msgs"));
        assert!(glob_match("a*b*c", "aXbYc"));
        assert!(!glob_match("a*b*c", "aXcYb"));
        assert!(glob_match("*", "x"));
        assert!(!glob_match("ab*ba", "aba"));
    }

    #[test]
    fn symlink_install_defaults_true() {
        let cfg = parse("[package]\nname = \"x\"\n");
        assert!(cfg.build.symlink_install);
    }
}
