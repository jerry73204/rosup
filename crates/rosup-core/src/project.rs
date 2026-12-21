use std::path::{Path, PathBuf};
use thiserror::Error;

use crate::config::{RosupConfig, WorkspaceConfig};
use crate::init::{self, InitError};
use crate::package_xml::{self, PackageManifest};

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("no rosup.toml found in {0} or any parent directory — run `rosup init`")]
    NotFound(PathBuf),
    #[error("failed to read rosup.toml at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse rosup.toml at {path}: {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: toml::de::Error,
    },
    #[error(transparent)]
    Config(#[from] eyre::Error),
    #[error(transparent)]
    PackageXml(#[from] package_xml::PackageXmlError),
    #[error("glob error: {0}")]
    Glob(#[from] glob::PatternError),
    #[error(transparent)]
    Init(#[from] InitError),
    #[error("duplicate package names in the workspace:\n{}\n\
             hint: leave copies out with `rosup exclude <path>`, or limit discovery \
             with [workspace] base-paths = [\"src\"] in rosup.toml",
            .0.iter().map(|(name, paths)| format!("  {name}: {}", paths.join(", ")))
              .collect::<Vec<_>>().join("\n"))]
    DuplicatePackages(Vec<(String, Vec<String>)>),
}

/// Warn if any exclude entry is redundant (covered by a broader entry).
fn warn_overlapping_excludes(exclude: &[String]) {
    for (i, a) in exclude.iter().enumerate() {
        for b in &exclude[i + 1..] {
            if b.starts_with(&format!("{a}/")) {
                tracing::warn!(
                    "exclude entry `{b}` is redundant — already covered by `{a}`. \
                     Run `rosup exclude` or `rosup include` to clean up."
                );
            } else if a.starts_with(&format!("{b}/")) {
                tracing::warn!(
                    "exclude entry `{a}` is redundant — already covered by `{b}`. \
                     Run `rosup exclude` or `rosup include` to clean up."
                );
            }
        }
    }
}

/// A fully loaded rosup project rooted at a specific directory.
#[derive(Debug)]
pub struct Project {
    /// Directory containing rosup.toml.
    pub root: PathBuf,
    pub config: RosupConfig,
}

impl Project {
    /// Load a project by walking up from `start` until a rosup.toml is found.
    pub fn load_from(start: &Path) -> Result<Self, ProjectError> {
        let root = find_root(start).ok_or_else(|| ProjectError::NotFound(start.to_owned()))?;
        Self::load_at(&root)
    }

    /// Load a project from an explicit manifest path, or fall back to the
    /// upward directory search from `$CWD`.
    pub fn load(manifest_path: Option<&Path>) -> Result<Self, ProjectError> {
        match manifest_path {
            Some(path) => {
                let root = path
                    .parent()
                    .ok_or_else(|| ProjectError::NotFound(path.to_owned()))?;
                Self::load_at(root)
            }
            None => {
                let cwd = std::env::current_dir().map_err(|e| ProjectError::Io {
                    path: PathBuf::from("."),
                    source: e,
                })?;
                Self::load_from(&cwd)
            }
        }
    }

    /// Load a project from an explicit root directory.
    pub fn load_at(root: &Path) -> Result<Self, ProjectError> {
        let toml_path = root.join("rosup.toml");
        let content = std::fs::read_to_string(&toml_path).map_err(|e| ProjectError::Io {
            path: toml_path.clone(),
            source: e,
        })?;
        let config: RosupConfig = toml::from_str(&content).map_err(|e| ProjectError::Parse {
            path: toml_path,
            source: e,
        })?;

        config.resolve.validate()?;
        if let Some(distro) = &config.resolve.ros_distro {
            crate::condition::set_ros_distro(distro);
        }
        if let Some(ws) = &config.workspace {
            warn_overlapping_excludes(&ws.exclude);
        }

        Ok(Self {
            root: root.to_owned(),
            config,
        })
    }

    /// Package directories, relative to the root, that auto-discovery finds
    /// under `[workspace] base-paths`; `apply_exclude` leaves out the
    /// `[workspace] exclude` entries.
    pub fn scan(&self, apply_exclude: bool) -> Result<Vec<String>, InitError> {
        let (base_paths, exclude): (&[String], &[String]) = match &self.config.workspace {
            Some(ws) if apply_exclude => (&ws.base_paths, &ws.exclude),
            Some(ws) => (&ws.base_paths, &[]),
            None => (&[], &[]),
        };
        init::colcon_scan_in(&self.root, base_paths, exclude)
    }

    /// Discover member packages for a workspace project.
    pub fn members(&self) -> Result<Vec<PackageManifest>, ProjectError> {
        Ok(self.member_dirs()?.into_iter().map(|(_, m)| m).collect())
    }

    /// Workspace members with their absolute source directories.
    pub fn member_dirs(&self) -> Result<Vec<(PathBuf, PackageManifest)>, ProjectError> {
        let ws = match &self.config.workspace {
            Some(ws) => ws,
            None => return Ok(Vec::new()),
        };
        discover_members(&self.root, ws)
    }

    /// The project's own packages with their source directories: workspace
    /// members, or the single package at the root.
    pub fn package_dirs(&self) -> Result<Vec<(PathBuf, PackageManifest)>, ProjectError> {
        if self.config.workspace.is_some() {
            return self.member_dirs();
        }
        let pkg_xml = self.root.join("package.xml");
        if pkg_xml.exists() {
            Ok(vec![(
                self.root.clone(),
                package_xml::parse_file(&pkg_xml)?,
            )])
        } else {
            Ok(vec![])
        }
    }

    /// The workspace member whose source directory contains `dir` (the
    /// innermost one), for implicit `-p` scoping. `None` in package mode,
    /// at the workspace root, or outside every member.
    pub fn member_at(&self, dir: &Path) -> Result<Option<String>, ProjectError> {
        if self.config.workspace.is_none() {
            return Ok(None);
        }
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_owned());
        let dir = canon(dir);
        Ok(self
            .member_dirs()?
            .into_iter()
            .map(|(member_dir, m)| (canon(&member_dir), m.name))
            .filter(|(member_dir, _)| dir.starts_with(member_dir))
            .max_by_key(|(member_dir, _)| member_dir.components().count())
            .map(|(_, name)| name))
    }

    /// Collect all unique external dependency names.
    ///
    /// In workspace mode, deps whose names match workspace member package
    /// names are excluded — colcon builds those from source.
    /// In single-package mode, all deps are returned.
    ///
    /// Returns `(dep_names, member_names)`.
    pub fn external_deps(
        &self,
    ) -> Result<(Vec<String>, std::collections::HashSet<String>), ProjectError> {
        self.external_deps_of(None)
    }

    /// [`external_deps`](Self::external_deps) of `packages` and of the
    /// workspace packages they depend on, directly or not (`None`: every
    /// package). Names that are not workspace packages are ignored.
    pub fn external_deps_of(
        &self,
        packages: Option<&[String]>,
    ) -> Result<(Vec<String>, std::collections::HashSet<String>), ProjectError> {
        let manifests = self.manifests()?;

        let member_names: std::collections::HashSet<String> =
            manifests.iter().map(|m| m.name.clone()).collect();
        let selected: Option<std::collections::HashSet<&str>> = packages.map(|packages| {
            let by_name: std::collections::HashMap<&str, &PackageManifest> =
                manifests.iter().map(|m| (m.name.as_str(), m)).collect();
            let mut selected = std::collections::HashSet::new();
            let mut stack: Vec<&str> = packages.iter().map(String::as_str).collect();
            while let Some(name) = stack.pop() {
                if let Some((name, m)) = by_name.get_key_value(name)
                    && selected.insert(*name)
                {
                    stack.extend(m.deps.all().into_iter().filter(|d| by_name.contains_key(d)));
                }
            }
            selected
        });

        let ignore_deps = &self.config.resolve.ignore_deps;

        let mut dep_names: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for pkg in &manifests {
            if selected
                .as_ref()
                .is_some_and(|s| !s.contains(pkg.name.as_str()))
            {
                continue;
            }
            for dep in pkg.deps.all() {
                if member_names.contains(dep) {
                    continue;
                }
                if ignore_deps.iter().any(|i| i == dep) {
                    continue;
                }
                if seen.insert(dep.to_owned()) {
                    dep_names.push(dep.to_owned());
                }
            }
        }
        Ok((dep_names, member_names))
    }

    /// The project's own package manifests: workspace members, or the single
    /// package.
    pub fn manifests(&self) -> Result<Vec<PackageManifest>, ProjectError> {
        if self.config.workspace.is_some() {
            self.members()
        } else {
            let pkg_xml = self.root.join("package.xml");
            if pkg_xml.exists() {
                Ok(vec![package_xml::parse_file(&pkg_xml)?])
            } else {
                Ok(vec![])
            }
        }
    }

    /// Every dependency edge with a REP-140 version constraint (`ignore-deps`
    /// excluded), plus the versions of the project's own packages, which
    /// provide the version for edges between members.
    pub fn version_constraints(
        &self,
    ) -> Result<
        (
            Vec<crate::version::ConstrainedDep>,
            std::collections::HashMap<String, String>,
        ),
        ProjectError,
    > {
        let manifests = self.manifests()?;
        let ignore_deps = &self.config.resolve.ignore_deps;
        let mut edges = Vec::new();
        for pkg in &manifests {
            let d = &pkg.deps;
            for dep in d
                .depend
                .iter()
                .chain(&d.build_depend)
                .chain(&d.build_export_depend)
                .chain(&d.buildtool_depend)
                .chain(&d.exec_depend)
                .chain(&d.test_depend)
                .chain(&d.doc_depend)
            {
                if dep.version.is_empty() || ignore_deps.contains(&dep.name) {
                    continue;
                }
                let edge = crate::version::ConstrainedDep {
                    package: pkg.name.clone(),
                    dep: dep.name.clone(),
                    constraint: dep.version.clone(),
                };
                if !edges.contains(&edge) {
                    edges.push(edge);
                }
            }
        }
        let member_versions = manifests.into_iter().map(|m| (m.name, m.version)).collect();
        Ok((edges, member_versions))
    }

    /// Resolve the `[workspace] exclude` directory paths to package names.
    ///
    /// Scans each excluded directory for `package.xml` files and returns
    /// the `<name>` from each. These names can be passed to colcon's
    /// `--packages-skip` flag.
    pub fn excluded_package_names(&self) -> Result<Vec<String>, ProjectError> {
        let ws = match &self.config.workspace {
            Some(ws) => ws,
            None => return Ok(Vec::new()),
        };
        if ws.exclude.is_empty() {
            return Ok(Vec::new());
        }

        // Scan the workspace WITHOUT excludes to find all packages, then
        // filter to those that ARE excluded.
        let all = self.scan(false)?;
        let mut excluded_names = Vec::new();
        for rel in &all {
            if init::is_excluded(rel, &ws.exclude) {
                let pkg_xml = self.root.join(rel).join("package.xml");
                if let Ok(manifest) = package_xml::parse_file(&pkg_xml) {
                    excluded_names.push(manifest.name);
                }
            }
        }
        Ok(excluded_names)
    }

    /// Collect all dependency names (including workspace members).
    ///
    /// Unlike `external_deps`, this does NOT filter out workspace members.
    /// Used by `rosup tree` to show the complete dependency picture.
    pub fn all_dep_names(&self) -> Result<Vec<String>, ProjectError> {
        let manifests = if self.config.workspace.is_some() {
            self.members()?
        } else {
            let pkg_xml = self.root.join("package.xml");
            if pkg_xml.exists() {
                vec![package_xml::parse_file(&pkg_xml)?]
            } else {
                vec![]
            }
        };

        let mut dep_names: Vec<String> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for pkg in &manifests {
            for dep in pkg.deps.all() {
                if seen.insert(dep.to_owned()) {
                    dep_names.push(dep.to_owned());
                }
            }
        }
        Ok(dep_names)
    }
}

/// Walk parent directories looking for a rosup.toml file.
///
/// Stops at:
/// - The filesystem root (no more parents).
/// - The user's home directory (safety bound — avoids picking up stale
///   manifests from unrelated parent projects).
/// - A filesystem boundary (different device ID on Unix).
fn find_root(start: &Path) -> Option<PathBuf> {
    let mut current = if start.is_absolute() {
        start.to_owned()
    } else {
        std::env::current_dir().ok()?.join(start)
    };

    let home = dirs::home_dir();
    let start_dev = device_id(&current);

    loop {
        if current.join("rosup.toml").exists() {
            return Some(current);
        }

        // Stop at home directory — don't search above it.
        if let Some(ref h) = home
            && current == *h
        {
            return None;
        }

        let parent = current.parent()?.to_owned();

        // Stop at filesystem boundary (different mount point).
        if let Some(start_dev) = start_dev
            && device_id(&parent) != Some(start_dev)
        {
            return None;
        }

        if !current.pop() {
            return None;
        }
    }
}

/// Get the device ID for a path (Unix only). Returns `None` on non-Unix
/// platforms or on error.
#[cfg(unix)]
fn device_id(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.dev())
}

#[cfg(not(unix))]
fn device_id(_path: &Path) -> Option<u64> {
    None
}

/// Discover member packages for a workspace.
///
/// - `members = None`: Colcon auto-discovery via `colcon_scan`.
/// - `members = Some(patterns)`: expand each glob; warn when a pattern matches
///   nothing; apply `exclude` patterns.
fn discover_members(
    root: &Path,
    ws: &WorkspaceConfig,
) -> Result<Vec<(PathBuf, PackageManifest)>, ProjectError> {
    let rel_paths: Vec<String> = match &ws.members {
        // Auto-discovery: delegate to Colcon rules.
        None => init::colcon_scan_in(root, &ws.base_paths, &ws.exclude)?,

        // Explicit glob patterns.
        Some(patterns) => {
            let mut paths = Vec::new();
            for pattern in patterns {
                let abs_pattern = root.join(pattern).display().to_string();
                let mut matched = 0usize;
                for entry in glob::glob(&abs_pattern)? {
                    let entry = match entry {
                        Ok(p) => p,
                        Err(_) => continue,
                    };
                    // Only directories with a package.xml directly inside.
                    if !entry.is_dir() || !entry.join("package.xml").exists() {
                        continue;
                    }
                    let rel = entry.strip_prefix(root).unwrap_or(&entry);
                    let rel_str = rel.display().to_string();
                    if init::is_excluded(&rel_str, &ws.exclude) {
                        continue;
                    }
                    paths.push(rel_str);
                    matched += 1;
                }
                if matched == 0 {
                    tracing::warn!("workspace member pattern `{pattern}` matched no packages");
                }
            }
            paths
        }
    };

    let members: Vec<(PathBuf, PackageManifest)> = rel_paths
        .iter()
        .map(|rel| {
            let dir = root.join(rel);
            tracing::debug!("discovered member: {rel}");
            let manifest = package_xml::parse_file(&dir.join("package.xml"))?;
            Ok((dir, manifest))
        })
        .collect::<Result<_, ProjectError>>()?;
    check_duplicates(root, &members)?;
    Ok(members)
}

/// Two packages of one name would build into the same directory; colcon
/// refuses them as well.
fn check_duplicates(
    root: &Path,
    members: &[(PathBuf, PackageManifest)],
) -> Result<(), ProjectError> {
    let mut by_name: std::collections::BTreeMap<&str, Vec<String>> =
        std::collections::BTreeMap::new();
    for (dir, m) in members {
        let rel = dir.strip_prefix(root).unwrap_or(dir).display().to_string();
        let paths = by_name.entry(&m.name).or_default();
        // Overlapping `members` globs can list one directory twice.
        if !paths.contains(&rel) {
            paths.push(rel);
        }
    }
    let duplicates: Vec<(String, Vec<String>)> = by_name
        .into_iter()
        .filter(|(_, paths)| paths.len() > 1)
        .map(|(name, paths)| (name.to_owned(), paths))
        .collect();
    if duplicates.is_empty() {
        Ok(())
    } else {
        Err(ProjectError::DuplicatePackages(duplicates))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{copy_fixture, copy_fixture_dir};
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn find_root_walks_up() {
        let tmp = TempDir::new().unwrap();
        fs::write(tmp.path().join("rosup.toml"), "[package]\nname = \"x\"\n").unwrap();
        let nested = tmp.path().join("a/b/c");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(find_root(&nested).unwrap(), tmp.path());
    }

    #[test]
    fn member_at_finds_enclosing_member() {
        let tmp = TempDir::new().unwrap();
        copy_fixture_dir("workspaces/list_ws", tmp.path());
        let project = Project::load_at(tmp.path()).unwrap();
        let cpp = tmp.path().join("src/cpp_pkg");
        assert_eq!(project.member_at(&cpp).unwrap().as_deref(), Some("cpp_pkg"));
        assert_eq!(
            project
                .member_at(&cpp.join("launch/nested"))
                .unwrap()
                .as_deref(),
            Some("cpp_pkg")
        );
        assert_eq!(project.member_at(tmp.path()).unwrap(), None);
        assert_eq!(project.member_at(&tmp.path().join("src")).unwrap(), None);
    }

    #[test]
    fn find_root_none_when_missing() {
        let tmp = TempDir::new().unwrap();
        assert!(find_root(tmp.path()).is_none());
    }

    #[test]
    fn load_package_project() {
        let tmp = TempDir::new().unwrap();
        fs::write(
            tmp.path().join("rosup.toml"),
            "[package]\nname = \"my_pkg\"\n",
        )
        .unwrap();
        let project = Project::load_at(tmp.path()).unwrap();
        assert!(project.config.package.is_some());
    }

    #[test]
    fn discover_workspace_members() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        let pkg_a = src.join("pkg_a");
        let pkg_b = src.join("pkg_b");
        let pkg_ex = src.join("experimental_pkg");
        fs::create_dir_all(&pkg_a).unwrap();
        fs::create_dir_all(&pkg_b).unwrap();
        fs::create_dir_all(&pkg_ex).unwrap();

        copy_fixture("package_xml/pkg_a.xml", &pkg_a, "package.xml");
        copy_fixture("package_xml/pkg_b.xml", &pkg_b, "package.xml");
        copy_fixture("package_xml/experimental_pkg.xml", &pkg_ex, "package.xml");

        fs::write(
            tmp.path().join("rosup.toml"),
            "[workspace]\nmembers = [\"src/*\"]\nexclude = [\"src/experimental_pkg\"]\n",
        )
        .unwrap();

        let project = Project::load_at(tmp.path()).unwrap();
        let mut members = project.members().unwrap();
        members.sort_by(|a, b| a.name.cmp(&b.name));

        assert_eq!(members.len(), 2);
        assert_eq!(members[0].name, "pkg_a");
        assert_eq!(members[1].name, "pkg_b");
    }

    #[test]
    fn auto_discovery_finds_packages() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("pkg_a")).unwrap();
        fs::create_dir_all(src.join("pkg_b")).unwrap();
        copy_fixture("package_xml/pkg_a.xml", &src.join("pkg_a"), "package.xml");
        copy_fixture("package_xml/pkg_b.xml", &src.join("pkg_b"), "package.xml");

        fs::write(tmp.path().join("rosup.toml"), "[workspace]\n").unwrap();

        let project = Project::load_at(tmp.path()).unwrap();
        let mut members = project.members().unwrap();
        members.sort_by(|a, b| a.name.cmp(&b.name));

        assert_eq!(members.len(), 2);
        assert_eq!(members[0].name, "pkg_a");
        assert_eq!(members[1].name, "pkg_b");
    }

    #[test]
    fn auto_discovery_respects_exclude() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("pkg_a")).unwrap();
        fs::create_dir_all(src.join("experimental_pkg")).unwrap();
        copy_fixture("package_xml/pkg_a.xml", &src.join("pkg_a"), "package.xml");
        copy_fixture(
            "package_xml/experimental_pkg.xml",
            &src.join("experimental_pkg"),
            "package.xml",
        );

        fs::write(
            tmp.path().join("rosup.toml"),
            "[workspace]\nexclude = [\"src/experimental_pkg\"]\n",
        )
        .unwrap();

        let project = Project::load_at(tmp.path()).unwrap();
        let members = project.members().unwrap();

        assert_eq!(members.len(), 1);
        assert_eq!(members[0].name, "pkg_a");
    }

    #[test]
    fn glob_star_is_single_level() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        // pkg nested two levels deep — should NOT be found with `src/*`.
        let nested = src.join("sub").join("nested_pkg");
        fs::create_dir_all(src.join("pkg_a")).unwrap();
        fs::create_dir_all(&nested).unwrap();
        copy_fixture("package_xml/pkg_a.xml", &src.join("pkg_a"), "package.xml");
        copy_fixture("package_xml/nested_pkg.xml", &nested, "package.xml");

        fs::write(
            tmp.path().join("rosup.toml"),
            "[workspace]\nmembers = [\"src/*\"]\n",
        )
        .unwrap();

        let project = Project::load_at(tmp.path()).unwrap();
        let members = project.members().unwrap();

        assert_eq!(members.len(), 1);
        assert_eq!(members[0].name, "pkg_a");
    }

    #[test]
    fn glob_double_star_is_recursive() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        let nested = src.join("sub").join("nested_pkg");
        fs::create_dir_all(src.join("pkg_a")).unwrap();
        fs::create_dir_all(&nested).unwrap();
        copy_fixture("package_xml/pkg_a.xml", &src.join("pkg_a"), "package.xml");
        copy_fixture("package_xml/nested_pkg.xml", &nested, "package.xml");

        fs::write(
            tmp.path().join("rosup.toml"),
            "[workspace]\nmembers = [\"src/**\"]\n",
        )
        .unwrap();

        let project = Project::load_at(tmp.path()).unwrap();
        let mut members = project.members().unwrap();
        members.sort_by(|a, b| a.name.cmp(&b.name));

        assert_eq!(members.len(), 2);
        let names: Vec<&str> = members.iter().map(|m| m.name.as_str()).collect();
        assert!(names.contains(&"pkg_a"));
        assert!(names.contains(&"nested_pkg"));
    }

    #[test]
    fn deep_exclude_filters_nested_test_packages_auto_discovery() {
        let tmp = TempDir::new().unwrap();
        copy_fixture_dir("workspaces/deep_exclude", tmp.path());

        fs::write(
            tmp.path().join("rosup.toml"),
            "[workspace]\nexclude = [\"src/a/tests\", \"src/b/tests\"]\n",
        )
        .unwrap();

        let project = Project::load_at(tmp.path()).unwrap();
        let members = project.members().unwrap();

        assert_eq!(members.len(), 1);
        assert_eq!(members[0].name, "pkg_a");
    }

    #[test]
    fn deep_exclude_filters_nested_test_packages_glob_mode() {
        let tmp = TempDir::new().unwrap();
        copy_fixture_dir("workspaces/deep_exclude", tmp.path());

        fs::write(
            tmp.path().join("rosup.toml"),
            "[workspace]\nmembers = [\"src/**\"]\nexclude = [\"src/a/tests\", \"src/b/tests\"]\n",
        )
        .unwrap();

        let project = Project::load_at(tmp.path()).unwrap();
        let members = project.members().unwrap();

        assert_eq!(members.len(), 1);
        assert_eq!(members[0].name, "pkg_a");
    }
}
