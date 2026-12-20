pub mod ament;
pub mod fallback;
pub mod repos_file;
pub mod rosdep;
pub mod rosdep_sources;
pub mod rosdistro;
pub mod store;

use std::collections::HashMap;
use std::path::Path;

use thiserror::Error;
use tracing::{debug, info, warn};

use crate::config::{DepOverride, ResolveConfig, SourcePreference, SourceRef};
use crate::git::sparse::{self, SparseError};
use rosdep::RosdepError;
use rosdistro::DistroCache;
use store::{GlobalStore, ProjectStore};

// ── public types ──────────────────────────────────────────────────────────────

/// How a dependency was (or will be) resolved.
#[derive(Debug, Clone)]
pub enum ResolutionMethod {
    /// Another package in the same workspace — built from source by colcon.
    WorkspaceMember,
    /// Already present in the ament environment.
    Ament,
    /// Installed as a binary package via rosdep.
    Binary {
        installer: String,
        packages: Vec<String>,
    },
    /// Cloned from a .repos source file registered in `[[resolve.sources]]`.
    ReposSource {
        /// Name of the source (from rosup.toml).
        source_name: String,
        url: String,
        version: String,
    },
    /// Cloned from a source repository found in rosdistro.
    ///
    /// `repo` is the rosdistro repository name, which may differ from the
    /// package name for multi-package repos (e.g. `common_interfaces` contains
    /// `sensor_msgs`, `std_msgs`, etc.).
    Source {
        repo: String,
        url: String,
        branch: String,
    },
    /// Checked out from the bloom release repository at the release tag the
    /// distro ships (`release/<distro>/<package>/<version>`). Each tag holds
    /// exactly one package at its root.
    Release {
        /// rosdistro repository name.
        repo: String,
        /// Release repository URL.
        url: String,
        /// Release tag.
        tag: String,
        /// Released version, e.g. `16.0.18-1`.
        version: String,
    },
    /// Cloned using a user-supplied override from `[resolve.overrides]` in `rosup.toml`.
    Override {
        url: String,
        branch: Option<String>,
        rev: Option<String>,
    },
}

impl std::fmt::Display for ResolutionMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ResolutionMethod::WorkspaceMember => write!(f, "workspace member"),
            ResolutionMethod::Ament => write!(f, "ament (already installed)"),
            ResolutionMethod::Binary { packages, .. } => {
                write!(f, "binary ({})", packages.join(", "))
            }
            ResolutionMethod::ReposSource {
                source_name,
                url,
                version,
            } => {
                write!(f, "repos ({source_name}: {url} @ {version})")
            }
            ResolutionMethod::Source { repo, url, branch } => {
                write!(f, "source ({repo}: {url} @ {branch})")
            }
            ResolutionMethod::Release {
                repo, version, url, ..
            } => {
                write!(f, "release ({repo} {version}: {url})")
            }
            ResolutionMethod::Override { url, branch, rev } => {
                let loc = rev.as_deref().or(branch.as_deref()).unwrap_or("HEAD");
                write!(f, "override ({url} @ {loc})")
            }
        }
    }
}

/// A resolved (or unresolvable) dependency.
#[derive(Debug, Clone)]
pub struct ResolvedDep {
    pub name: String,
    pub method: ResolutionMethod,
    /// Version known when planning: installed ament version, rosdistro
    /// release version (release and ROS binary packages). Source checkouts
    /// are only known after fetching — see [`Resolver::provided_version`].
    pub version: Option<String>,
    /// Commit pinned by `rosup.lock` for a source dep.
    pub locked_commit: Option<String>,
}

/// The full resolution plan for a set of dependencies.
#[derive(Debug, Default)]
pub struct ResolutionPlan {
    pub resolved: Vec<ResolvedDep>,
    pub unresolved: Vec<String>,
}

impl ResolutionPlan {
    pub fn is_ok(&self) -> bool {
        self.unresolved.is_empty()
    }

    /// Names of deps that are built from source in the dep layer
    /// (rosdistro source, `.repos` source, or override).
    pub fn source_dep_names(&self) -> Vec<String> {
        self.resolved
            .iter()
            .filter(|d| d.method.is_source())
            .map(|d| d.name.clone())
            .collect()
    }
}

impl ResolutionMethod {
    /// Whether this dep is fetched as source and built in the dep layer.
    pub fn is_source(&self) -> bool {
        matches!(
            self,
            ResolutionMethod::Source { .. }
                | ResolutionMethod::Release { .. }
                | ResolutionMethod::ReposSource { .. }
                | ResolutionMethod::Override { .. }
        )
    }
}

/// How [`Resolver::execute`] may act on missing dependencies.
#[derive(Debug, Clone, Default)]
pub struct ExecuteOptions {
    /// Pass `-y` to the system installer instead of letting it prompt.
    pub yes: bool,
    /// Use `--depth=1` for initial bare clones (CI optimisation).
    pub shallow: bool,
    /// Never run a system installer; missing binary deps are an error.
    pub no_install: bool,
    /// Never touch the network: no clone, no fetch, no install.
    pub offline: bool,
}

#[derive(Debug, Error)]
pub enum ResolverError {
    #[error("store error: {0}")]
    Store(#[from] store::StoreError),
    #[error("rosdistro error: {0}")]
    Rosdistro(#[from] rosdistro::RosdistroError),
    #[error("rosdep error: {0}")]
    Rosdep(#[from] rosdep::RosdepError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("repos file error: {0}")]
    ReposFile(#[from] repos_file::ReposFileError),
    #[error("git error running `{cmd}`: {detail}")]
    Git { cmd: String, detail: String },
    #[error("sparse checkout error: {0}")]
    Sparse(#[from] SparseError),
    #[error("unresolved dependencies: {0:?}")]
    Unresolved(Vec<String>),
    #[error("no ROS distro configured — add ros-distro to [resolve] in rosup.toml")]
    NoDistro,
    #[error("{} system package(s) must be installed:\n{}", .count, .commands.join("\n"))]
    InstallRequired { count: usize, commands: Vec<String> },
    #[error("--offline: source dependencies are not fetched yet: {}", .0.join(", "))]
    OfflineFetchRequired(Vec<String>),
    #[error(
        "cannot reproduce rosup.lock: {} must be built from source (they depend on a package \
         rosup.lock pins to an older version) but have no release in rosdistro",
        .0.join(", ")
    )]
    MixedVersions(Vec<String>),
    #[error(
        "release tag {tag} of {url} now points to {fetched}, but {source_name} records {expected}\n\
         hint: a moved tag can mean changed code; pass --allow-moved-tag to accept it"
    )]
    MovedTag {
        tag: String,
        url: String,
        fetched: String,
        expected: String,
        source_name: String,
    },
}

// ── Resolver ──────────────────────────────────────────────────────────────────

pub struct Resolver {
    distro: String,
    config: ResolveConfig,
    global: GlobalStore,
    project: ProjectStore,
    project_root: std::path::PathBuf,
    offline: bool,
    rosdep_ready: std::cell::OnceCell<()>,
    /// Registry metadata overlay (tag records, source mirror).
    registry: Option<crate::registry::Registry>,
    /// Accept a release tag whose commit differs from the lock or the
    /// overlay's record.
    allow_moved_tag: bool,
}

impl Resolver {
    pub fn new(config: ResolveConfig, project_root: &Path) -> Result<Self, ResolverError> {
        // Prefer explicit config; fall back to the sourced ROS environment.
        let distro = config
            .ros_distro
            .clone()
            .or_else(|| std::env::var("ROS_DISTRO").ok())
            .ok_or(ResolverError::NoDistro)?;

        let global = GlobalStore::open()?;
        global.ensure()?;
        global.register_project(project_root);

        let project = ProjectStore::open(project_root);
        // Project dirs are created on demand in execute(), not here.

        Ok(Self {
            distro,
            config,
            global,
            project,
            project_root: project_root.to_owned(),
            offline: false,
            rosdep_ready: std::cell::OnceCell::new(),
            registry: None,
            allow_moved_tag: false,
        })
    }

    /// Use a registry metadata overlay.
    pub fn with_registry(mut self, registry: Option<crate::registry::Registry>) -> Self {
        self.registry = registry;
        self
    }

    /// The registry metadata overlay, if any.
    pub fn registry(&self) -> Option<&crate::registry::Registry> {
        self.registry.as_ref()
    }

    /// Compare the commit a fetched release tag points to with the commit
    /// `rosup.lock` pins and the one the registry overlay recorded when the
    /// tag first appeared (`registry-overlay.md`, "Tag check").
    fn check_release_tag(&self, repo: &SourceRepo, bare_name: &str) -> Result<(), ResolverError> {
        let bare = self.global.bare_clone(&repo.url, bare_name);
        let Some(fetched) = git_commit(&bare, &repo.branch) else {
            return Ok(());
        };
        let rosdistro_repo = bare_name.strip_suffix("-release").unwrap_or(bare_name);
        let recorded = self
            .registry
            .as_ref()
            .and_then(|r| r.tag_record(&self.distro, rosdistro_repo))
            .and_then(|rec| rec.tags.get(&repo.branch).map(|t| t.commit.clone()));
        let expected = [
            (repo.commit.clone(), "rosup.lock"),
            (recorded, "the registry overlay"),
        ];
        for (commit, source_name) in expected {
            let Some(commit) = commit else { continue };
            if commit == fetched {
                continue;
            }
            if self.allow_moved_tag {
                tracing::warn!(
                    "release tag {} of {} moved from {commit} ({source_name}) to {fetched}",
                    repo.branch,
                    repo.url
                );
                continue;
            }
            return Err(ResolverError::MovedTag {
                tag: repo.branch.clone(),
                url: repo.url.clone(),
                fetched,
                expected: commit,
                source_name: source_name.to_owned(),
            });
        }
        Ok(())
    }

    /// `--locked`: ROS binary deps whose locked version is no longer the one
    /// rosdistro (and so packages.ros.org) ships are built from their
    /// release tag instead, and so is every ROS package between a planned
    /// binary dep and such a package, since apt's builds of those were
    /// compiled against the newer version (`registry-overlay.md`, "Mixed
    /// versions"). Returns `(package, version, reason)` per switched
    /// package.
    pub fn pin_locked_binaries(
        &self,
        plan: &mut ResolutionPlan,
        lock: &crate::lockfile::Lockfile,
    ) -> Result<Vec<(String, String, String)>, ResolverError> {
        let locked_version = |name: &str| {
            lock.dependencies
                .iter()
                .find(|d| d.name == name && d.source == crate::lockfile::LockedSource::System)
                .and_then(|d| d.version.clone())
        };
        let is_binary = |d: &ResolvedDep| matches!(d.method, ResolutionMethod::Binary { .. });
        // Direct drift.
        let mut old: HashMap<String, String> = HashMap::new();
        for dep in plan.resolved.iter().filter(|d| is_binary(d)) {
            if let (Some(locked), Some(current)) = (locked_version(&dep.name), &dep.version)
                && crate::version::Version::parse(&locked)
                    != crate::version::Version::parse(current)
            {
                old.insert(dep.name.clone(), locked);
            }
        }
        if old.is_empty() {
            return Ok(Vec::new());
        }
        let cache = self.load_cache(false)?;

        // Every ROS package reachable from a planned binary dep that depends
        // (transitively) on an old one needs a source build.
        fn needs_source(
            pkg: &str,
            cache: &DistroCache,
            old: &HashMap<String, String>,
            memo: &mut HashMap<String, bool>,
        ) -> bool {
            if let Some(v) = memo.get(pkg) {
                return *v;
            }
            memo.insert(pkg.to_owned(), false); // cycle guard
            let result = old.contains_key(pkg)
                || cache
                    .release_deps(pkg)
                    .is_some_and(|deps| deps.iter().any(|d| needs_source(d, cache, old, memo)));
            memo.insert(pkg.to_owned(), result);
            result
        }
        let mut memo = HashMap::new();
        let roots: Vec<String> = plan
            .resolved
            .iter()
            .filter(|d| is_binary(d))
            .map(|d| d.name.clone())
            .collect();
        for root in &roots {
            needs_source(root, &cache, &old, &mut memo);
        }
        let mut rebuild: Vec<String> = memo
            .into_iter()
            .filter_map(|(p, v)| v.then_some(p))
            .collect();
        rebuild.sort();

        let mut switched = Vec::new();
        let mut missing = Vec::new();
        for name in rebuild {
            let Some(src) = cache.lookup(&name) else {
                missing.push(name);
                continue;
            };
            let Some(release) = &src.release else {
                missing.push(name);
                continue;
            };
            let version = old
                .get(&name)
                .cloned()
                .or_else(|| locked_version(&name))
                .unwrap_or_else(|| release.version.clone());
            let Some(tag) = release.tag_for_version(&name, &version) else {
                missing.push(name);
                continue;
            };
            let reason = if old.contains_key(&name) {
                format!(
                    "rosup.lock pins {version}, rosdistro ships {}",
                    release.version
                )
            } else {
                "it depends on a package built from an older release".to_owned()
            };
            let method = ResolutionMethod::Release {
                repo: src.repo.clone(),
                url: release.url.clone(),
                tag,
                version: version.clone(),
            };
            match plan.resolved.iter_mut().find(|d| d.name == name) {
                Some(dep) => {
                    dep.method = method;
                    dep.version = Some(version.clone());
                }
                None => plan.resolved.push(ResolvedDep {
                    name: name.clone(),
                    method,
                    version: Some(version.clone()),
                    locked_commit: None,
                }),
            }
            switched.push((name, version, reason));
        }
        if !missing.is_empty() {
            return Err(ResolverError::MixedVersions(missing));
        }
        Ok(switched)
    }

    /// Accept moved release tags (`--allow-moved-tag`).
    pub fn allow_moved_tag(mut self, allow: bool) -> Self {
        self.allow_moved_tag = allow;
        self
    }

    /// The ROS distro this resolver resolves against.
    pub fn distro(&self) -> &str {
        &self.distro
    }

    /// The commit a source dep's link points at (from `.rosup/refs/`).
    pub fn checkout_commit(&self, dep: &ResolvedDep) -> Option<String> {
        self.project.read_commit(&worktree_name(dep)?)
    }

    /// Never fetch the rosdistro cache from the network; use what is on disk.
    pub fn offline(mut self, offline: bool) -> Self {
        self.offline = offline;
        self
    }

    fn load_cache(&self, force_refresh: bool) -> Result<DistroCache, ResolverError> {
        let index = rosdistro::configured_index(self.config.index.as_deref());
        let dir = rosdistro::index_cache_dir(&self.global.cache, index.as_deref());
        let fetching = !self.offline
            && (force_refresh
                || !dir.join(format!("{}-cache.yaml", self.distro)).exists()
                || rosdistro::is_stale(&dir.join(format!("{}-cache.timestamp", self.distro))));
        let cache = DistroCache::load_with(
            &self.global.cache,
            &self.distro,
            index.as_deref(),
            force_refresh,
            self.offline,
        )?;
        self.prepare_rosdep(force_refresh)?;
        if fetching {
            // Refresh the index (distro status) along with the distribution
            // cache, so end-of-life warnings need no network call of their own.
            let _ = crate::distro::load_index(&self.global.cache, index.as_deref(), true, false);
        }
        Ok(cache)
    }

    /// Point every rosdep call at the private sources of `[resolve]
    /// rosdep-sources`, once per resolver.
    fn prepare_rosdep(&self, force_refresh: bool) -> Result<(), ResolverError> {
        if self.rosdep_ready.get().is_some() {
            return Ok(());
        }
        let env = rosdep_sources::prepare(
            &self.global.root,
            &self.config.rosdep_sources,
            &self.project_root,
            force_refresh,
            self.offline,
        )?;
        rosdep::set_env(env.map(|e| e.vars()).unwrap_or_default());
        let _ = self.rosdep_ready.set(());
        Ok(())
    }

    /// Load sources from [[resolve.sources]] and build a package → entry index.
    ///
    /// Handles both `.repos` files and direct `git` repo sources.
    /// Returns a map of package_name → (source_name, RepoEntry).
    fn load_repos_index(
        &self,
        cache: &DistroCache,
    ) -> Result<HashMap<String, (String, repos_file::RepoEntry)>, ResolverError> {
        let mut combined_index = HashMap::new();

        // Build rosdistro URL index once (shared across all sources).
        let rosdistro_urls: HashMap<String, String> = cache
            .all_packages()
            .into_iter()
            .filter_map(|pkg| cache.lookup(&pkg).map(|src| (pkg, src.url.clone())))
            .collect();

        for source in &self.config.sources {
            if let Some(repos_path_str) = &source.repos {
                // .repos file source
                let repos_path = self.project_root.join(repos_path_str);
                if !repos_path.exists() {
                    warn!(
                        "repos file not found: {} (source: {})",
                        repos_path.display(),
                        source.name
                    );
                    continue;
                }

                let repos = repos_file::ReposFile::parse(&repos_path, &source.name)?;
                let file_index = repos_file::build_package_index(
                    &repos,
                    &rosdistro_urls,
                    Some(&self.global.git),
                );
                for (pkg_name, entry) in file_index {
                    combined_index
                        .entry(pkg_name)
                        .or_insert_with(|| (source.name.clone(), entry.clone()));
                }
            } else if let Some(git_url) = &source.git {
                // Direct git repo source — resolve version from branch/tag/rev.
                let version = source
                    .rev
                    .as_deref()
                    .or(source.tag.as_deref())
                    .or(source.branch.as_deref())
                    .unwrap_or("HEAD")
                    .to_owned();

                let entry = repos_file::RepoEntry {
                    path: source.name.clone(),
                    url: git_url.clone(),
                    version,
                };

                // For a direct git repo, use the source name as the package
                // name (single-package repo heuristic). Also check rosdistro
                // for multi-package repos with matching URL.
                let mut matched = false;
                let normalized = git_url.trim_end_matches(".git");
                for (pkg_name, src_url) in &rosdistro_urls {
                    if src_url.trim_end_matches(".git") == normalized {
                        combined_index
                            .entry(pkg_name.clone())
                            .or_insert_with(|| (source.name.clone(), entry.clone()));
                        matched = true;
                    }
                }
                if !matched {
                    // Fallback: use source name as package name
                    combined_index
                        .entry(source.name.clone())
                        .or_insert_with(|| (source.name.clone(), entry));
                }
            }
            // else: neither repos nor git — skip (config validation should catch this)
        }

        Ok(combined_index)
    }

    /// Classify all dependencies into the full 6-category model.
    ///
    /// This is the single source of truth for dependency classification.
    /// Workspace member names are checked first (Category 1), then the
    /// external resolver handles categories 2–6.
    pub fn classify_all(
        &self,
        deps: &[String],
        workspace_members: &std::collections::HashSet<&str>,
        source_only: bool,
        force_refresh: bool,
    ) -> Result<ResolutionPlan, ResolverError> {
        let cache = self.load_cache(force_refresh)?;
        let repos_index = self.load_repos_index(&cache)?;
        let mut plan = ResolutionPlan::default();

        for dep in deps {
            if workspace_members.contains(dep.as_str()) {
                plan.resolved.push(ResolvedDep {
                    name: dep.clone(),
                    method: ResolutionMethod::WorkspaceMember,
                    version: None,
                    locked_commit: None,
                });
            } else {
                match self.resolve_one(dep, &cache, &repos_index, source_only) {
                    Some(method) => plan.resolved.push(ResolvedDep {
                        name: dep.clone(),
                        version: planned_version(dep, &method, &cache),
                        locked_commit: None,
                        method,
                    }),
                    None => plan.unresolved.push(dep.clone()),
                }
            }
        }

        Ok(plan)
    }

    /// Build a resolution plan without executing anything.
    pub fn plan(
        &self,
        deps: &[String],
        source_only: bool,
        force_refresh: bool,
    ) -> Result<ResolutionPlan, ResolverError> {
        let cache = self.load_cache(force_refresh)?;
        let repos_index = self.load_repos_index(&cache)?;
        let mut plan = ResolutionPlan::default();

        for dep in deps {
            match self.resolve_one(dep, &cache, &repos_index, source_only) {
                Some(method) => plan.resolved.push(ResolvedDep {
                    name: dep.clone(),
                    version: planned_version(dep, &method, &cache),
                    locked_commit: None,
                    method,
                }),
                None => plan.unresolved.push(dep.clone()),
            }
        }

        Ok(plan)
    }

    /// Plan, then install and fetch whatever is missing on this machine.
    ///
    /// Returns the full plan. Errors if any dep is unresolvable. Deps that
    /// are already satisfied (see [`Resolver::missing`]) are left alone, so
    /// repeated calls do no work. With `force_refresh`, existing source
    /// checkouts are fetched and reset as well.
    pub fn resolve(
        &self,
        deps: &[String],
        source_only: bool,
        force_refresh: bool,
        opts: &ExecuteOptions,
    ) -> Result<ResolutionPlan, ResolverError> {
        let plan = self.plan(deps, source_only, force_refresh)?;

        if !plan.unresolved.is_empty() {
            return Err(ResolverError::Unresolved(plan.unresolved.clone()));
        }

        if !opts.offline {
            self.prune(&plan)?;
        }
        let mut todo = self.missing(&plan);
        if force_refresh {
            // Re-pull every source dep, not only the missing ones.
            for dep in &plan.resolved {
                if dep.method.is_source() && !todo.resolved.iter().any(|d| d.name == dep.name) {
                    todo.resolved.push(dep.clone());
                }
            }
        }
        self.execute(&todo, opts)?;
        Ok(plan)
    }

    /// The part of `plan` that is not yet satisfied on this machine.
    ///
    /// - Ament and workspace deps are always satisfied.
    /// - Binary deps are satisfied when every system package is installed.
    ///   Packages whose state cannot be queried count as missing.
    /// - Source deps are satisfied when their worktree exists (and, for
    ///   sparse multi-package checkouts, contains the package directory; for
    ///   overrides pinned to a `rev`, is at that commit). Branch heads are
    ///   not re-fetched — use `rosup resolve --refresh` for that.
    pub fn missing(&self, plan: &ResolutionPlan) -> ResolutionPlan {
        let resolved = plan
            .resolved
            .iter()
            .filter(|dep| !self.is_satisfied(dep))
            .cloned()
            .collect();
        ResolutionPlan {
            resolved,
            unresolved: plan.unresolved.clone(),
        }
    }

    fn is_satisfied(&self, dep: &ResolvedDep) -> bool {
        match &dep.method {
            ResolutionMethod::WorkspaceMember | ResolutionMethod::Ament => true,
            ResolutionMethod::Binary {
                installer,
                packages,
            } => packages
                .iter()
                .all(|pkg| rosdep::is_system_package_installed(installer, pkg).unwrap_or(false)),
            ResolutionMethod::Source { repo, .. } => {
                if !self.checkout_matches(dep) {
                    return false;
                }
                // Multi-package repo with sparse checkout: the package's
                // directory must have been materialised.
                let worktree = self.project.worktree(repo);
                *repo == dep.name
                    || !sparse::is_sparse(&worktree)
                    || worktree.join(&dep.name).exists()
            }
            _ => self.checkout_matches(dep),
        }
    }

    /// A source dep is checked out when `.rosup/src/<name>` links to a shared
    /// checkout and was resolved from the same URL and ref.
    fn checkout_matches(&self, dep: &ResolvedDep) -> bool {
        let (Some(name), Some((url, target))) = (worktree_name(dep), source_target(&dep.method))
        else {
            return false;
        };
        self.project.is_linked(&name)
            && self.project.read_ref(&name) == Some((url, target))
            && dep
                .locked_commit
                .as_ref()
                .is_none_or(|c| self.project.read_commit(&name).as_ref() == Some(c))
    }

    /// The version `dep` provides on this machine: read from the checked-out
    /// `package.xml` for source deps (after [`Resolver::execute`]), else the
    /// plan-time version. Binary deps prefer the installed ament version.
    pub fn provided_version(&self, dep: &ResolvedDep) -> Option<String> {
        match &dep.method {
            ResolutionMethod::Source { repo, .. } => self.checkout_version(repo, &dep.name),
            ResolutionMethod::Release { .. }
            | ResolutionMethod::ReposSource { .. }
            | ResolutionMethod::Override { .. } => self
                .checkout_version(&dep.name, &dep.name)
                .or_else(|| dep.version.clone()),
            ResolutionMethod::Binary { .. } => {
                ament::installed_version(&dep.name).or_else(|| dep.version.clone())
            }
            _ => dep.version.clone(),
        }
    }

    fn checkout_version(&self, worktree_name: &str, pkg: &str) -> Option<String> {
        let xml = find_package_xml(&self.project.worktree(worktree_name), pkg)?;
        crate::package_xml::parse_file(&xml).ok().map(|m| m.version)
    }

    /// Remove checkouts in `.rosup/src/` that `plan` no longer uses, e.g. a
    /// dependency removed from `package.xml`, or a development-branch
    /// checkout replaced by per-package release checkouts. Leaving them would
    /// make the dep layer build packages nobody needs, or the same package
    /// twice. Returns the removed directory names.
    pub fn prune(&self, plan: &ResolutionPlan) -> Result<Vec<String>, ResolverError> {
        let Ok(entries) = std::fs::read_dir(&self.project.src) else {
            return Ok(Vec::new());
        };
        let expected: std::collections::HashSet<String> =
            plan.resolved.iter().filter_map(worktree_name).collect();
        let mut removed = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !expected.contains(&name) {
                info!("removing unused dependency checkout .rosup/src/{name}");
                self.project.remove_worktree(&name)?;
                removed.push(name);
            }
        }
        removed.sort();
        Ok(removed)
    }

    fn resolve_one(
        &self,
        dep: &str,
        cache: &DistroCache,
        repos_index: &HashMap<String, (String, repos_file::RepoEntry)>,
        source_only: bool,
    ) -> Option<ResolutionMethod> {
        // 1. User override from rosup.toml — explicit user intent wins over
        //    auto-detection. This covers cases where the user wants a patched
        //    fork even though the package is installed in ament.
        if let Some(ov) = self.config.overrides.get(dep) {
            debug!("{dep}: using rosup.toml override");
            return Some(override_method(ov));
        }

        // 2. .repos / git sources (from [[resolve.sources]]).
        // Higher priority than ament — like Cargo's [patch], the user
        // explicitly registered these sources to use specific versions,
        // even if the package is already installed in an overlay.
        if let Some((source_name, entry)) = repos_index.get(dep) {
            debug!(
                "{dep}: found in .repos source '{source_name}' ({} @ {})",
                entry.url, entry.version
            );
            return Some(ResolutionMethod::ReposSource {
                source_name: source_name.to_string(),
                url: entry.url.clone(),
                version: entry.version.clone(),
            });
        }

        // 3. Ament environment (already installed in a sourced overlay).
        if ament::is_installed(dep) {
            debug!("{dep}: found in ament environment");
            return Some(ResolutionMethod::Ament);
        }

        let prefer_source =
            source_only || self.config.source_preference == SourcePreference::Source;
        let allow_binary =
            !source_only && self.config.source_preference != SourcePreference::Source;
        let allow_source = self.config.source_preference != SourcePreference::Binary;

        // 4. rosdep binary (unless source-only).
        if allow_binary {
            match rosdep::resolve(dep, &self.distro) {
                Ok(r) => {
                    debug!("{dep}: rosdep → {:?}", r.packages);
                    return Some(ResolutionMethod::Binary {
                        installer: r.installer,
                        packages: r.packages,
                    });
                }
                Err(RosdepError::Other(_)) => {
                    debug!("{dep}: not in rosdep");
                }
                Err(e) => {
                    warn!("{dep}: rosdep error: {e}");
                }
            }
        }

        // 5. rosdistro source pull.
        if (allow_source || prefer_source)
            && let Some(src) = cache.lookup(dep)
        {
            if self.config.source_ref == SourceRef::Release {
                if let Some((url, tag, version)) = src
                    .release
                    .as_ref()
                    .and_then(|r| Some((r.url.clone(), r.tag_for(dep)?, r.version.clone())))
                {
                    debug!("{dep}: rosdistro release {version} ({url} @ {tag})");
                    return Some(ResolutionMethod::Release {
                        repo: src.repo.clone(),
                        url,
                        tag,
                        version,
                    });
                }
                warn!(
                    "{dep} has no release in {}; using development branch {}",
                    self.distro, src.branch
                );
            }
            debug!("{dep}: found in rosdistro ({} @ {})", src.url, src.branch);
            return Some(ResolutionMethod::Source {
                repo: src.repo.clone(),
                url: src.url.clone(),
                branch: src.branch.clone(),
            });
        }

        None
    }

    /// Install binary deps and fetch source deps listed in `plan`.
    ///
    /// Callers normally pass the output of [`Resolver::missing`]. Binary
    /// packages come straight from the plan — rosdep is not queried again.
    pub fn execute(
        &self,
        plan: &ResolutionPlan,
        opts: &ExecuteOptions,
    ) -> Result<(), ResolverError> {
        let mut binary: Vec<(&str, &str, &[String])> = Vec::new();

        // Collect source repos, grouping by repo name.
        // Multiple packages from the same repo (e.g. sensor_msgs + std_msgs from
        // common_interfaces) produce a single bare clone and a single worktree.
        let mut source_repos: HashMap<String, SourceRepo> = HashMap::new();

        for dep in &plan.resolved {
            match &dep.method {
                ResolutionMethod::WorkspaceMember => {
                    debug!("{}: workspace member, skipping", dep.name);
                }
                ResolutionMethod::Ament => {
                    debug!("{}: already installed, skipping", dep.name);
                }
                ResolutionMethod::Binary {
                    installer,
                    packages,
                } => {
                    binary.push((&dep.name, installer, packages));
                }
                ResolutionMethod::ReposSource {
                    source_name: _,
                    url,
                    version,
                } => {
                    // .repos source deps are cloned like rosdistro source deps.
                    // Use the dep name as the repo key.
                    source_repos
                        .entry(dep.name.clone())
                        .or_insert_with(|| SourceRepo {
                            url: url.clone(),
                            branch: version.clone(),
                            rev: None,
                            sparse_paths: Vec::new(),
                            bare_name: None,
                            commit: dep.locked_commit.clone(),
                        });
                }
                ResolutionMethod::Source { repo, url, branch } => {
                    let entry = source_repos
                        .entry(repo.clone())
                        .or_insert_with(|| SourceRepo {
                            url: url.clone(),
                            branch: branch.clone(),
                            rev: None,
                            sparse_paths: Vec::new(),
                            bare_name: None,
                            commit: dep.locked_commit.clone(),
                        });
                    // Multi-package repo: package lives in a subdirectory
                    // named after itself (standard ROS convention).
                    if *repo != dep.name {
                        entry.sparse_paths.push(dep.name.clone());
                    }
                }
                ResolutionMethod::Release { repo, url, tag, .. } => {
                    // One worktree per package (each release tag holds one
                    // package); all packages of a repo share one bare clone
                    // of the release repository.
                    source_repos
                        .entry(dep.name.clone())
                        .or_insert_with(|| SourceRepo {
                            url: url.clone(),
                            branch: tag.clone(),
                            rev: None,
                            sparse_paths: Vec::new(),
                            bare_name: Some(format!("{repo}-release")),
                            commit: dep.locked_commit.clone(),
                        });
                }
                ResolutionMethod::Override { url, branch, rev } => {
                    // Override deps each get their own repo keyed by dep name.
                    source_repos
                        .entry(dep.name.clone())
                        .or_insert_with(|| SourceRepo {
                            url: url.clone(),
                            branch: branch.clone().unwrap_or_else(|| "HEAD".to_owned()),
                            rev: rev.clone(),
                            sparse_paths: Vec::new(),
                            bare_name: None,
                            commit: dep.locked_commit.clone(),
                        });
                }
            }
        }

        // Refuse before doing anything when the options forbid the work.
        if !binary.is_empty() && (opts.no_install || opts.offline) {
            return Err(install_required(&binary));
        }
        if !source_repos.is_empty() && opts.offline {
            let mut names: Vec<String> = source_repos.keys().cloned().collect();
            names.sort();
            return Err(ResolverError::OfflineFetchRequired(names));
        }

        if !source_repos.is_empty() {
            // Create project dirs only when we actually need them.
            self.project.ensure()?;

            // Deterministic order for logs and tests.
            let mut source_repos: Vec<(String, SourceRepo)> = source_repos.into_iter().collect();
            source_repos.sort_by(|a, b| a.0.cmp(&b.0));

            for (repo_name, repo) in &source_repos {
                info!("pulling {repo_name} from {} @ {}", repo.url, repo.branch);
                source_pull(
                    &self.global,
                    &self.project,
                    repo.bare_name.as_deref().unwrap_or(repo_name),
                    repo_name,
                    &repo.url,
                    repo.commit
                        .as_deref()
                        .or(repo.rev.as_deref())
                        .unwrap_or(&repo.branch),
                    repo.rev.as_deref().unwrap_or(&repo.branch),
                    // Release tags, pinned revs, and locked commits never move.
                    repo.bare_name.is_some() || repo.rev.is_some() || repo.commit.is_some(),
                    &repo.sparse_paths,
                    opts.shallow,
                    &fallback::Fallback {
                        mirrors: self
                            .registry
                            .as_ref()
                            .and_then(|r| r.mirror_url(&repo.url))
                            .into_iter()
                            .collect(),
                        commit: repo.commit.clone(),
                    },
                )?;
                if let Some(bare_name) = &repo.bare_name {
                    self.check_release_tag(repo, bare_name)?;
                }
            }
        }

        // Install all binary deps with one installer call per installer.
        if !binary.is_empty() {
            let resolved = group_binary(&binary);
            for (installer, packages) in &resolved.by_installer {
                for pkg in packages {
                    info!(
                        "{} → {} ({})",
                        pkg.rosdep_key, pkg.system_package, installer
                    );
                }
            }
            rosdep::install_direct(&resolved, &self.distro, false, opts.yes)?;
        }

        Ok(())
    }
}

// ── source pull ───────────────────────────────────────────────────────────────

/// Grouping of resolved source deps for a single repository.
struct SourceRepo {
    url: String,
    branch: String,
    rev: Option<String>,
    /// Package subdirectories to sparse-checkout. Empty means full checkout
    /// (single-package repo or all packages needed).
    sparse_paths: Vec<String>,
    /// Bare clone name when it differs from the worktree name (release
    /// repositories: `<repo>-release`).
    bare_name: Option<String>,
    /// Commit pinned by `rosup.lock`.
    commit: Option<String>,
}

/// The version of `dep` known at plan time.
fn planned_version(dep: &str, method: &ResolutionMethod, cache: &DistroCache) -> Option<String> {
    match method {
        ResolutionMethod::Ament => ament::installed_version(dep),
        ResolutionMethod::Release { version, .. } => Some(version.clone()),
        // A ROS package installed from apt carries its rosdistro release
        // version; system libraries (not in rosdistro) have none.
        ResolutionMethod::Binary { .. } => cache
            .lookup(dep)
            .and_then(|src| src.release.as_ref())
            .map(|r| r.version.clone()),
        _ => None,
    }
}

/// `package.xml` of `pkg` inside a checkout: at the root, in `<pkg>/`, or
/// anywhere below (colcon discovery rules).
fn find_package_xml(worktree: &Path, pkg: &str) -> Option<std::path::PathBuf> {
    let named = |xml: &Path| {
        crate::package_xml::parse_file(xml)
            .ok()
            .is_some_and(|m| m.name == pkg)
    };
    for candidate in [
        worktree.join("package.xml"),
        worktree.join(pkg).join("package.xml"),
    ] {
        if candidate.exists() && named(&candidate) {
            return Some(candidate);
        }
    }
    crate::init::colcon_scan(worktree, &[])
        .ok()?
        .into_iter()
        .map(|rel| worktree.join(rel).join("package.xml"))
        .find(|xml| named(xml))
}

/// The URL and ref a source dep is checked out from (the ref as written in
/// the config or index: tag, branch, or rev).
fn source_target(method: &ResolutionMethod) -> Option<(String, String)> {
    match method {
        ResolutionMethod::Release { url, tag, .. } => Some((url.clone(), tag.clone())),
        ResolutionMethod::Source { url, branch, .. } => Some((url.clone(), branch.clone())),
        ResolutionMethod::ReposSource { url, version, .. } => Some((url.clone(), version.clone())),
        ResolutionMethod::Override { url, branch, rev } => Some((
            url.clone(),
            rev.clone()
                .or_else(|| branch.clone())
                .unwrap_or_else(|| "HEAD".to_owned()),
        )),
        _ => None,
    }
}

/// Name of the `.rosup/src/` worktree a source dep is checked out into.
fn worktree_name(dep: &ResolvedDep) -> Option<String> {
    match &dep.method {
        ResolutionMethod::Source { repo, .. } => Some(repo.clone()),
        ResolutionMethod::Release { .. }
        | ResolutionMethod::ReposSource { .. }
        | ResolutionMethod::Override { .. } => Some(dep.name.clone()),
        _ => None,
    }
}

/// Fetch a source dependency into the shared cache and link it into the
/// project.
///
/// # Object store (`<cache>/git/<url-hash>-<label>.git`)
/// A bare, partial (`--filter=blob:none`) clone per URL, shared by all
/// projects. Immutable targets (release tags, pinned revs) that are already
/// present are not fetched again; branches are fetched so they resolve to
/// their current head.
///
/// # Shared checkout (`<cache>/src/<name>/<commit-sha>/`)
/// The target is resolved to a commit and checked out as a detached
/// worktree keyed by that commit. A checkout never moves to another commit,
/// so any number of projects can use it. Multi-package repos use sparse
/// checkout; packages needed later are added to the same checkout.
///
/// # Project link (`<project>/.rosup/src/<name>`)
/// A symlink to the shared checkout, plus the URL, `record_ref` (the tag or
/// branch as configured), and the commit in `.rosup/refs/<name>`. `target`
/// is what gets checked out: the same ref, or a commit pinned by
/// `rosup.lock`.
///
/// Work on one bare clone is serialised with a lock file, so concurrent rosup
/// processes cannot corrupt it.
///
/// # Shallow clone
/// When `shallow` is true, the initial bare clone uses `--depth=1`. Faster
/// for CI but it only holds the default branch.
#[allow(clippy::too_many_arguments)]
pub fn source_pull(
    global: &GlobalStore,
    project: &ProjectStore,
    label: &str,
    name: &str,
    url: &str,
    target: &str,
    record_ref: &str,
    immutable: bool,
    sparse_paths: &[String],
    shallow: bool,
    fallback: &fallback::Fallback,
) -> Result<std::path::PathBuf, ResolverError> {
    global.ensure()?;
    let _lock = global.lock(url)?;
    let bare = global.bare_clone(url, label);

    // ── Step 1: object store has the target ─────────────────────────────────
    if !bare.exists() {
        info!("cloning {label} from {url}");
        let clone = |from: &str| {
            if shallow {
                sparse::shallow_bare_clone(from, &bare)
            } else {
                sparse::partial_bare_clone(from, &bare)
            }
        };
        if let Err(first) = clone(url) {
            let _ = std::fs::remove_dir_all(&bare);
            let mut cloned = false;
            for mirror in &fallback.mirrors {
                tracing::warn!("cannot clone {url}; trying the mirror {mirror}");
                if clone(mirror).is_ok() {
                    cloned = true;
                    break;
                }
                let _ = std::fs::remove_dir_all(&bare);
            }
            if !cloned {
                let Some(commit) = &fallback.commit else {
                    return Err(first.into());
                };
                tracing::warn!("cannot clone {url}; restoring {commit} from Software Heritage");
                let work = global.root.join("tmp").join(format!("swh-{commit}"));
                let swh = fallback::swh_bare_repo(commit, &work).map_err(|detail| {
                    ResolverError::Git {
                        cmd: format!("git clone {url}"),
                        detail,
                    }
                })?;
                let (from, to) = (swh.display().to_string(), bare.display().to_string());
                git(&global.root, &["clone", "--bare", "--quiet", &from, &to])?;
                let _ = std::fs::remove_dir_all(&work);
            }
            // Later fetches try the real upstream first again.
            git(&bare, &["remote", "set-url", "origin", url])?;
        }
    } else if !(immutable && git_has_commit(&bare, target)) {
        info!("fetching {label}");
        // A bare clone has no fetch refspec: name it so branches and tags
        // are actually updated.
        let fetch = |from: &str| {
            git(
                &bare,
                &[
                    "fetch",
                    "--quiet",
                    "--tags",
                    from,
                    "+refs/heads/*:refs/heads/*",
                ],
            )
        };
        if let Err(first) = fetch("origin") {
            let mut fetched = false;
            for mirror in &fallback.mirrors {
                tracing::warn!("cannot fetch {url}; trying the mirror {mirror}");
                if fetch(mirror).is_ok() {
                    fetched = true;
                    break;
                }
            }
            if !fetched {
                let Some(commit) = &fallback.commit else {
                    return Err(first);
                };
                tracing::warn!("cannot fetch {url}; restoring {commit} from Software Heritage");
                let work = global.root.join("tmp").join(format!("swh-{commit}"));
                let swh = fallback::swh_bare_repo(commit, &work).map_err(|detail| {
                    ResolverError::Git {
                        cmd: format!("git fetch {url}"),
                        detail,
                    }
                })?;
                git(
                    &bare,
                    // The restored commit is shallow: its parents are not
                    // in Software Heritage's answer.
                    &[
                        "fetch",
                        "--quiet",
                        "--update-shallow",
                        &swh.display().to_string(),
                        commit,
                    ],
                )?;
                let _ = std::fs::remove_dir_all(&work);
            }
        }
    }
    // Checkouts of a partial clone fetch file contents lazily from origin;
    // the mirrors back that up when origin is gone.
    add_mirror_promisors(&bare, &fallback.mirrors)?;
    let sha = git_commit(&bare, target).ok_or_else(|| ResolverError::Git {
        cmd: format!("git rev-parse {target}"),
        detail: format!("`{target}` not found in {url}"),
    })?;

    // ── Step 2: shared checkout at that commit ──────────────────────────────
    let checkout = global.checkout(name, &sha);
    let path_refs: Vec<&str> = sparse_paths.iter().map(String::as_str).collect();
    if checkout.exists() {
        if !path_refs.is_empty() && sparse::is_sparse(&checkout) {
            sparse::sparse_add_paths(&checkout, &path_refs)?;
        }
    } else {
        if let Some(parent) = checkout.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // Forget worktrees whose directories were deleted, so paths can be
        // registered again.
        git(&bare, &["worktree", "prune"])?;
        if path_refs.is_empty() {
            let checkout_str = checkout.display().to_string();
            git(
                &bare,
                &[
                    "worktree",
                    "add",
                    "--quiet",
                    "--detach",
                    &checkout_str,
                    &sha,
                ],
            )?;
        } else {
            sparse::sparse_worktree_add(&bare, &checkout, &sha)?;
            sparse::sparse_init_and_checkout(&checkout, &path_refs)?;
        }
    }

    // ── Step 3: project link ────────────────────────────────────────────────
    project.link(name, &checkout)?;
    project.write_ref(name, url, record_ref, &sha)?;
    Ok(checkout)
}

/// The commit `target` (tag, branch, or SHA) resolves to in `repo`.
fn git_commit(repo: &Path, target: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{target}^{{commit}}"),
        ])
        .current_dir(repo)
        .output()
        .ok()?;
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    (out.status.success() && !sha.is_empty()).then_some(sha)
}

/// Whether `target` (tag, branch, or SHA) resolves to a commit in `repo`.
fn git_has_commit(repo: &Path, target: &str) -> bool {
    std::process::Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{target}^{{commit}}"),
        ])
        .current_dir(repo)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Register each mirror as an extra promisor remote of the partial bare
/// clone `bare`: git fetches missing objects from origin first and, when
/// that fails, from the next promisor remote. Without this, a clone made
/// before (or restored after) its upstream disappeared cannot check out
/// anything whose file contents were not fetched yet.
fn add_mirror_promisors(bare: &Path, mirrors: &[String]) -> Result<(), ResolverError> {
    for (i, mirror) in mirrors.iter().enumerate() {
        let name = format!("rosup-mirror-{i}");
        let known = std::process::Command::new("git")
            .args(["remote", "get-url", &name])
            .current_dir(bare)
            .output()
            .is_ok_and(|o| o.status.success());
        let verb = if known { "set-url" } else { "add" };
        git(bare, &["remote", verb, &name, mirror])?;
        git(
            bare,
            &["config", &format!("remote.{name}.promisor"), "true"],
        )?;
        git(
            bare,
            &[
                "config",
                &format!("remote.{name}.partialclonefilter"),
                "blob:none",
            ],
        )?;
    }
    Ok(())
}

fn git(cwd: &Path, args: &[&str]) -> Result<(), ResolverError> {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .status()
        .map_err(ResolverError::Io)?;

    if !status.success() {
        return Err(ResolverError::Git {
            cmd: format!("git {}", args.join(" ")),
            detail: format!("exited with {}", status),
        });
    }
    Ok(())
}

/// Group binary deps by installer, deduplicating system packages.
fn group_binary(binary: &[(&str, &str, &[String])]) -> rosdep::ResolveAllResult {
    let mut by_installer: HashMap<String, Vec<rosdep::InstalledPackage>> = HashMap::new();
    for (key, installer, packages) in binary {
        let entry = by_installer.entry((*installer).to_owned()).or_default();
        for pkg in *packages {
            if !entry.iter().any(|p| &p.system_package == pkg) {
                entry.push(rosdep::InstalledPackage {
                    rosdep_key: (*key).to_owned(),
                    system_package: pkg.clone(),
                });
            }
        }
    }
    rosdep::ResolveAllResult {
        by_installer,
        failures: Vec::new(),
    }
}

/// Error listing the commands that would install `binary`.
fn install_required(binary: &[(&str, &str, &[String])]) -> ResolverError {
    let grouped = group_binary(binary);
    let mut installers: Vec<&String> = grouped.by_installer.keys().collect();
    installers.sort();
    let mut count = 0;
    let commands = installers
        .into_iter()
        .map(|installer| {
            let pkgs: Vec<&str> = grouped.by_installer[installer]
                .iter()
                .map(|p| p.system_package.as_str())
                .collect();
            count += pkgs.len();
            format!("  {}", rosdep::install_command_hint(installer, &pkgs))
        })
        .collect();
    ResolverError::InstallRequired { count, commands }
}

fn override_method(ov: &DepOverride) -> ResolutionMethod {
    ResolutionMethod::Override {
        url: ov.git.clone(),
        branch: ov.branch.clone(),
        rev: ov.rev.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn run(cwd: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    #[test]
    fn checkout_after_upstream_loss_reads_contents_from_the_mirror() {
        let tmp = TempDir::new().unwrap();
        let (upstream, mirror, bare) = (
            tmp.path().join("upstream"),
            tmp.path().join("mirror.git"),
            tmp.path().join("cache.git"),
        );
        std::fs::create_dir_all(&upstream).unwrap();
        run(&upstream, &["init", "-q", "-b", "main"]);
        std::fs::write(upstream.join("package.xml"), "<package/>").unwrap();
        run(&upstream, &["add", "."]);
        run(&upstream, &["commit", "-q", "-m", "release"]);
        run(&upstream, &["config", "uploadpack.allowFilter", "true"]);
        let up = format!("file://{}", upstream.display());
        run(tmp.path(), &["clone", "-q", "--mirror", &up, "mirror.git"]);
        run(&mirror, &["config", "uploadpack.allowFilter", "true"]);

        // Blobless clone from upstream; then upstream disappears.
        crate::git::sparse::partial_bare_clone(&up, &bare).unwrap();
        let mirror_url = format!("file://{}", mirror.display());
        add_mirror_promisors(&bare, std::slice::from_ref(&mirror_url)).unwrap();
        add_mirror_promisors(&bare, &[mirror_url]).unwrap(); // idempotent
        std::fs::remove_dir_all(&upstream).unwrap();

        let wt = tmp.path().join("checkout");
        run(
            &bare,
            &[
                "worktree",
                "add",
                "-q",
                "--detach",
                &wt.display().to_string(),
                "main",
            ],
        );
        assert_eq!(
            std::fs::read_to_string(wt.join("package.xml")).unwrap(),
            "<package/>"
        );
    }
}
