pub mod ament;
pub mod fallback;
pub mod repos_file;
pub mod repos_scan;
pub mod rosdep;
pub mod rosdep_sources;
pub mod rosdistro;
pub mod sources;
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
    /// From a repository of a `.repos` file (or a `git` source) registered
    /// in `[[resolve.sources]]`, at the commit its scan pinned.
    ReposSource {
        /// Name of the source (from rosup.toml).
        source_name: String,
        /// Checkout name of the repository (last segment of its path).
        repo: String,
        url: String,
        /// The entry's `version` as written.
        version: String,
        commit: String,
        /// Directory of the package in the repository (`""`: the root).
        path: String,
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
                ..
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
    /// The `[[resolve.sources]]` repository that supplies this dep; `None`
    /// for stock ROS, workspace members, and `git` overrides.
    pub repository: Option<String>,
}

/// A package a listed repository supplies although stock ROS has it too
/// (`repositories.md`, R4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shadow {
    pub package: String,
    pub repository: String,
    /// What stock ROS would have supplied, e.g. `humble 0.25.24`.
    pub stock: String,
}

/// The full resolution plan for a set of dependencies.
#[derive(Debug, Default)]
pub struct ResolutionPlan {
    pub resolved: Vec<ResolvedDep>,
    pub unresolved: Vec<String>,
    /// Packages supplied by a listed repository that stock ROS also has.
    pub shadows: Vec<Shadow>,
    /// ROS packages switched to a release-tag build because they depend on
    /// a shadowed package: `(package, reason)` (`repositories.md`, R5).
    pub rebuilt: Vec<(String, String)>,
    /// Problems the plan cannot fix, e.g. an installed package built
    /// against a package a repository now shadows.
    pub warnings: Vec<String>,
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

    /// Names of deps the plan provides some other way (a binary, an
    /// installed package, a workspace member). The dep layer must not build
    /// them from a checkout even when a source dep's `package.xml` names
    /// them.
    pub fn non_source_dep_names(&self) -> Vec<String> {
        self.resolved
            .iter()
            .filter(|d| !d.method.is_source())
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
    #[error("{0}")]
    Rosdep(#[from] rosdep::RosdepError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("repos file error: {0}")]
    ReposFile(#[from] repos_file::ReposFileError),
    #[error("git error running `{cmd}`: {detail}")]
    Git { cmd: String, detail: String },
    #[error("sparse checkout error: {0}")]
    Sparse(#[from] SparseError),
    #[error("cannot read repository {url}: {detail}")]
    RemoteSource { url: String, detail: String },
    #[error("cannot fetch the .repos file of source \"{source_name}\" from {url}: {detail}")]
    ReposFetch {
        source_name: String,
        url: String,
        detail: String,
    },
    #[error(
        "{} must be built from source (they depend on a package a [[resolve.sources]] \
         repository shadows) but have no release in rosdistro\n\
         hint: pin them to a repository with [resolve.overrides] or add them to the workspace",
        .0.join(", ")
    )]
    ShadowedDependents(Vec<String>),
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
    /// rosdep resolutions fetched in one batch before classification
    /// (`None`: rosdep has no rule for the key).
    rosdep_memo: std::cell::RefCell<HashMap<String, Option<rosdep::RosdepResolution>>>,
    /// Registry metadata overlay (tag records, source mirror).
    registry: Option<crate::registry::Registry>,
    /// Accept a release tag whose commit differs from the lock or the
    /// overlay's record.
    allow_moved_tag: bool,
    /// Workspace members: never planned as dependencies of source deps.
    members: std::collections::HashSet<String>,
    /// Commits pinned by `rosup.lock` for `.repos` repositories, by (URL,
    /// version as written).
    pins: HashMap<(String, String), String>,
    /// (name, location, sha256) of the `.repos` files the last plan read.
    source_digests: std::cell::RefCell<Vec<(String, String, String)>>,
    /// `.repos` repositories that follow a branch with no commit pinned by
    /// the lock: (source, repository, branch, commit).
    branch_repos: std::cell::RefCell<Vec<(String, String, String, String)>>,
    /// Whether `ros-<distro>-*` binaries fit the base distro (see
    /// [`Resolver::ros_binaries_fit`]).
    ros_binaries: std::cell::OnceCell<bool>,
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
            rosdep_memo: std::cell::RefCell::new(HashMap::new()),
            registry: None,
            allow_moved_tag: false,
            members: Default::default(),
            pins: HashMap::new(),
            source_digests: Default::default(),
            branch_repos: Default::default(),
            ros_binaries: std::cell::OnceCell::new(),
        })
    }

    /// The workspace members, which dependencies of source deps resolve to
    /// instead of being planned.
    pub fn with_members<I: IntoIterator<Item = String>>(mut self, members: I) -> Self {
        self.members = members.into_iter().collect();
        self
    }

    /// Commits `rosup.lock` pins for `.repos` repositories, by (URL, version
    /// as written): discovery, dependencies and checkout use them while the
    /// entry is unchanged.
    pub fn with_pins(mut self, pins: HashMap<(String, String), String>) -> Self {
        self.pins = pins;
        self
    }

    /// (name, location, sha256) of every `.repos` file the last plan read.
    pub fn source_digests(&self) -> Vec<(String, String, String)> {
        self.source_digests.borrow().clone()
    }

    /// The repositories of planned `.repos` packages that follow a branch
    /// and are not pinned by the lock yet: (source, repository, branch,
    /// commit), once each.
    pub fn branch_repos(&self, plan: &ResolutionPlan) -> Vec<(String, String, String, String)> {
        let branch = self.branch_repos.borrow();
        let mut out: Vec<(String, String, String, String)> = Vec::new();
        for d in &plan.resolved {
            let ResolutionMethod::ReposSource {
                source_name, repo, ..
            } = &d.method
            else {
                continue;
            };
            if let Some(b) = branch.iter().find(|b| &b.0 == source_name && &b.1 == repo)
                && !out.contains(b)
            {
                out.push(b.clone());
            }
        }
        out.sort();
        out
    }

    /// `ros-<distro>-*` binaries (from apt or dnf) install into the system
    /// root `/opt/ros/<distro>`, so they only fit a base distro there. A
    /// base built from source, unpacked from the archive or given by
    /// `distro-prefix` gets its ROS dependencies built from their release
    /// tags instead: mixing would put a second copy of the core packages
    /// under `/opt/ros` (and on hosts without ROS binaries, such as a new
    /// Ubuntu release, the packages do not exist).
    fn ros_binaries_fit(&self) -> bool {
        *self.ros_binaries.get_or_init(|| {
            matches!(
                crate::distro::find_install(&self.distro, self.config.distro_prefix.as_deref()),
                crate::distro::InstallState::System(_) | crate::distro::InstallState::NotInstalled
            )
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
        // The overlay records stock rosdistro only; a release from another
        // repository's index is checked against rosup.lock alone.
        let recorded = self
            .registry
            .as_ref()
            .filter(|_| repo.stock)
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
        let roots: Vec<String> = plan
            .resolved
            .iter()
            .filter(|d| is_binary(d))
            .map(|d| d.name.clone())
            .collect();
        let changed: std::collections::HashSet<String> = old.keys().cloned().collect();
        let rebuild = depending_on(&cache, &roots, &changed);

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
                    repository: None,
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
        self.cover_eol_distro(index.as_deref());
        Ok(cache)
    }

    /// A plain `rosdep update` leaves out end-of-life distros, so their ROS
    /// package keys would not resolve and every ROS dependency would fall
    /// back to a source build. When the project's distro is end-of-life and
    /// the user's rosdep database lacks it, update it with
    /// `--include-eol-distros` (once; the database is per user, no root).
    /// Private `[resolve] rosdep-sources` keep their own database.
    fn cover_eol_distro(&self, index: Option<&str>) {
        if self.offline
            || !self.config.rosdep_sources.is_empty()
            || !crate::distro::rosdep_updated()
            || crate::distro::rosdep_covers(&self.distro)
        {
            return;
        }
        let eol = crate::distro::cached_info(&self.global.cache, index, &self.distro)
            .is_some_and(|info| info.is_eol());
        if !eol {
            return;
        }
        eprintln!(
            "rosdep has no rules for {} (end-of-life); running `rosdep update --include-eol-distros` ...",
            self.distro
        );
        if let Err(e) = crate::distro::rosdep_update(true) {
            warn!("{e}");
        }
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

    /// Load the `[[resolve.sources]]` repositories, in priority order.
    fn load_sources(
        &self,
        cache: &DistroCache,
        force_refresh: bool,
    ) -> Result<Vec<sources::LoadedSource>, ResolverError> {
        let _ = cache;
        if self.config.sources.is_empty() {
            return Ok(Vec::new());
        }
        let loaded = sources::load_all(
            &self.config.sources,
            &sources::LoadContext {
                project_root: &self.project_root,
                cache_root: &self.global.cache,
                git_cache: &self.global.git,
                distro: &self.distro,
                force_refresh,
                offline: self.offline,
                scan_dir: self.global.root.join("repos-scan"),
                pins: &self.pins,
            },
        )?;
        let mut branch = Vec::new();
        for s in &loaded {
            let sources::Contents::Repos { packages, .. } = &s.contents else {
                continue;
            };
            for p in packages.values().filter(|p| p.follows_branch) {
                let entry = (
                    s.name().to_owned(),
                    p.repo.clone(),
                    p.version.clone(),
                    p.commit.clone(),
                );
                if !branch.contains(&entry) {
                    branch.push(entry);
                }
            }
        }
        *self.branch_repos.borrow_mut() = branch;
        *self.source_digests.borrow_mut() = loaded
            .iter()
            .filter_map(|s| {
                Some((
                    s.name().to_owned(),
                    s.config.repos.clone()?,
                    s.digest()?.to_owned(),
                ))
            })
            .collect();
        Ok(loaded)
    }

    /// Record shadowed packages and handle their dependents
    /// (`repositories.md`, R4 and R5).
    fn finish_plan(
        &self,
        plan: &mut ResolutionPlan,
        cache: &DistroCache,
    ) -> Result<(), ResolverError> {
        let mut shadowed = std::collections::HashSet::new();
        for dep in &plan.resolved {
            let Some(repository) = &dep.repository else {
                continue;
            };
            let stock = match cache.lookup(&dep.name) {
                Some(src) => Some(match &src.release {
                    Some(r) => format!("{} {}", self.distro, r.version),
                    None => format!("{} {}", self.distro, src.branch),
                }),
                None => ament::installed_version(&dep.name).map(|v| format!("installed {v}")),
            };
            if let Some(stock) = stock {
                plan.shadows.push(Shadow {
                    package: dep.name.clone(),
                    repository: repository.clone(),
                    stock,
                });
                shadowed.insert(dep.name.clone());
            }
        }
        if shadowed.is_empty() {
            return Ok(());
        }
        let source_of = |pkg: &str, plan: &ResolutionPlan| {
            plan.resolved
                .iter()
                .find(|d| d.name == pkg)
                .and_then(|d| d.repository.clone())
                .unwrap_or_default()
        };
        // The shadowed packages a stock package depends on, for messages.
        let via = |pkg: &str, plan: &ResolutionPlan| {
            let reached = depending_on(cache, &[pkg.to_owned()], &shadowed);
            let names: Vec<String> = reached
                .iter()
                .filter(|p| shadowed.contains(*p))
                .map(|p| format!("{p} (now from {})", source_of(p, plan)))
                .collect();
            names.join(", ")
        };

        // Installed packages cannot be rebuilt: warn.
        let installed: Vec<String> = plan
            .resolved
            .iter()
            .filter(|d| matches!(d.method, ResolutionMethod::Ament))
            .map(|d| d.name.clone())
            .collect();
        for pkg in &installed {
            if depending_on(cache, std::slice::from_ref(pkg), &shadowed).contains(pkg) {
                let line = format!(
                    "{pkg} is installed from {} and was built against stock {}",
                    crate::config::STOCK_REPOSITORY,
                    via(pkg, plan)
                );
                plan.warnings.push(line);
            }
        }

        // Binary deps and the ROS packages between them and a shadowed
        // package are built from their release tags instead.
        let roots: Vec<String> = plan
            .resolved
            .iter()
            .filter(|d| matches!(d.method, ResolutionMethod::Binary { .. }))
            .map(|d| d.name.clone())
            .collect();
        let mut missing = Vec::new();
        for name in depending_on(cache, &roots, &shadowed) {
            if shadowed.contains(&name) {
                continue;
            }
            let current = plan.resolved.iter().position(|d| d.name == name);
            if let Some(i) = current
                && !matches!(plan.resolved[i].method, ResolutionMethod::Binary { .. })
            {
                // Already a source build, or installed (warned above).
                continue;
            }
            let release = cache.lookup(&name).and_then(|src| {
                let r = src.release.as_ref()?;
                Some((
                    src.repo.clone(),
                    r.url.clone(),
                    r.tag_for(&name)?,
                    r.version.clone(),
                ))
            });
            let Some((repo, url, tag, version)) = release else {
                missing.push(name);
                continue;
            };
            let reason = format!("it depends on {}", via(&name, plan));
            let method = ResolutionMethod::Release {
                repo,
                url,
                tag,
                version: version.clone(),
            };
            match current {
                Some(i) => {
                    plan.resolved[i].method = method;
                    plan.resolved[i].version = Some(version);
                }
                None => plan.resolved.push(ResolvedDep {
                    name: name.clone(),
                    method,
                    version: Some(version),
                    locked_commit: None,
                    repository: None,
                }),
            }
            plan.rebuilt.push((name, reason));
        }
        if !missing.is_empty() {
            return Err(ResolverError::ShadowedDependents(missing));
        }
        Ok(())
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
        let sources = self.load_sources(&cache, force_refresh)?;
        let mut plan = ResolutionPlan::default();
        let external: Vec<&str> = deps
            .iter()
            .map(String::as_str)
            .filter(|d| !workspace_members.contains(d))
            .collect();
        self.prefetch_rosdep(&external, &sources, source_only)?;

        for dep in deps {
            if workspace_members.contains(dep.as_str()) {
                plan.resolved.push(ResolvedDep {
                    name: dep.clone(),
                    method: ResolutionMethod::WorkspaceMember,
                    version: None,
                    locked_commit: None,
                    repository: None,
                });
            } else {
                match self.resolve_one(dep, &cache, &sources, source_only) {
                    Some((method, repository)) => plan.resolved.push(ResolvedDep {
                        name: dep.clone(),
                        version: planned_version(dep, &method, &cache),
                        locked_commit: None,
                        method,
                        repository,
                    }),
                    None => plan.unresolved.push(dep.clone()),
                }
            }
        }
        self.finish_plan(&mut plan, &cache)?;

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
        let sources = self.load_sources(&cache, force_refresh)?;
        let mut plan = ResolutionPlan::default();
        // Deps built from a release tag bring their own dependencies (from
        // the package.xml the distribution cache carries): plan those too,
        // round by round, until nothing new turns up.
        let mut seen: std::collections::HashSet<String> = deps.iter().cloned().collect();
        let mut round: Vec<String> = deps.to_vec();
        while !round.is_empty() {
            let external: Vec<&str> = round.iter().map(String::as_str).collect();
            self.prefetch_rosdep(&external, &sources, source_only)?;
            let mut next = Vec::new();
            for dep in &round {
                match self.resolve_one(dep, &cache, &sources, source_only) {
                    Some((method, repository)) => {
                        let brought = match &method {
                            ResolutionMethod::Release { .. } => cache.release_deps(dep),
                            ResolutionMethod::ReposSource { source_name, .. } => sources
                                .iter()
                                .find(|s| s.name() == source_name)
                                .and_then(|s| s.repo_package(dep))
                                .and_then(|p| rosdistro::package_deps(&p.xml)),
                            _ => None,
                        };
                        {
                            for d in brought.unwrap_or_default() {
                                if !self.members.contains(&d)
                                    && !self.config.ignore_deps.contains(&d)
                                    && seen.insert(d.clone())
                                {
                                    next.push(d);
                                }
                            }
                        }
                        let version = planned_version(dep, &method, &cache).or_else(|| {
                            let ResolutionMethod::ReposSource { source_name, .. } = &method else {
                                return None;
                            };
                            sources
                                .iter()
                                .find(|s| s.name() == source_name)
                                .and_then(|s| s.repo_package(dep))
                                .map(|p| p.package_version.clone())
                        });
                        plan.resolved.push(ResolvedDep {
                            name: dep.clone(),
                            version,
                            locked_commit: None,
                            method,
                            repository,
                        });
                    }
                    None => plan.unresolved.push(dep.clone()),
                }
            }
            round = next;
        }
        self.finish_plan(&mut plan, &cache)?;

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
            ..ResolutionPlan::default()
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
                    || (worktree.join(&dep.name).exists() && sparse::includes_root_files(&worktree))
            }
            ResolutionMethod::ReposSource { repo, path, .. } => {
                if !self.checkout_matches(dep) {
                    return false;
                }
                let worktree = self.project.worktree(repo);
                path.is_empty()
                    || !sparse::is_sparse(&worktree)
                    || (worktree.join(path).exists() && sparse::includes_root_files(&worktree))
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
            ResolutionMethod::Source { repo, .. } | ResolutionMethod::ReposSource { repo, .. } => {
                self.checkout_version(repo, &dep.name)
                    .or_else(|| dep.version.clone())
            }
            ResolutionMethod::Release { .. } | ResolutionMethod::Override { .. } => self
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

    /// How `dep` resolves, and the listed repository that supplies it.
    fn resolve_one(
        &self,
        dep: &str,
        cache: &DistroCache,
        sources: &[sources::LoadedSource],
        source_only: bool,
    ) -> Option<(ResolutionMethod, Option<String>)> {
        // 1. User override from rosup.toml — explicit user intent wins over
        //    auto-detection. A `git` override builds a fork even though the
        //    package is installed in ament; a `source` override pins the
        //    package to one repository (`repositories.md`, R2).
        let mut skip_sources = false;
        if let Some(ov) = self.config.overrides.get(dep) {
            match (&ov.git, &ov.source) {
                (Some(_), _) => {
                    debug!("{dep}: using rosup.toml override");
                    return Some((override_method(ov), None));
                }
                (None, Some(name)) if name == crate::config::STOCK_REPOSITORY => {
                    debug!("{dep}: pinned to stock ROS");
                    skip_sources = true;
                }
                (None, Some(name)) => {
                    let found = sources
                        .iter()
                        .find(|s| s.name() == name)
                        .filter(|s| s.provides(dep))
                        .and_then(|s| self.source_method(s, dep));
                    if found.is_none() {
                        warn!("{dep} is pinned to repository `{name}`, which does not provide it");
                    }
                    return found.map(|m| (m, Some(name.clone())));
                }
                (None, None) => {}
            }
        }

        // 2. [[resolve.sources]] repositories, in order; the first that
        //    provides the package supplies it (R1). Higher priority than
        //    ament — like Cargo's [patch], the user explicitly registered
        //    these sources to use specific versions, even if the package is
        //    already installed in an overlay.
        if !skip_sources {
            for src in sources.iter().filter(|s| s.provides(dep)) {
                if let Some(method) = self.source_method(src, dep) {
                    debug!("{dep}: from repository '{}': {method}", src.name());
                    return Some((method, Some(src.name().to_owned())));
                }
            }
        }

        // 3. Ament environment (already installed in a sourced overlay).
        if ament::is_installed(dep) {
            debug!("{dep}: found in ament environment");
            return Some((ResolutionMethod::Ament, None));
        }

        let prefer_source =
            source_only || self.config.source_preference == SourcePreference::Source;
        let allow_binary =
            !source_only && self.config.source_preference != SourcePreference::Source;
        let allow_source = self.config.source_preference != SourcePreference::Binary;

        // 4. rosdep binary (unless source-only).
        if allow_binary {
            let memo = self.rosdep_memo.borrow().get(dep).cloned();
            let looked_up = match memo {
                Some(Some(r)) => Ok(r),
                Some(None) => Err(RosdepError::Other(format!("no rosdep rule for '{dep}'"))),
                None => rosdep::resolve(dep, &self.distro),
            };
            let ros_prefix = format!("ros-{}-", self.distro);
            match looked_up {
                Ok(r)
                    if !r.packages.is_empty()
                        && r.packages.iter().all(|p| p.starts_with(&ros_prefix))
                        && !self.ros_binaries_fit() =>
                {
                    debug!(
                        "{dep}: base distro is not under /opt/ros, not using {:?}",
                        r.packages
                    );
                }
                Ok(r) => {
                    debug!("{dep}: rosdep → {:?}", r.packages);
                    return Some((
                        ResolutionMethod::Binary {
                            installer: r.installer,
                            packages: r.packages,
                        },
                        None,
                    ));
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
        if allow_source || prefer_source {
            return self.rosdistro_method(dep, cache).map(|m| (m, None));
        }

        None
    }

    /// Resolve with rosdep, in one batch, every key that classification
    /// may ask rosdep about: those no override or repository decides and
    /// that are not installed. Classification then reads the results
    /// instead of starting rosdep once per key.
    ///
    /// Fails when rosdep is missing or has no database: every key would
    /// then come out unresolved, which hides the actual problem.
    fn prefetch_rosdep(
        &self,
        deps: &[&str],
        sources: &[sources::LoadedSource],
        source_only: bool,
    ) -> Result<(), ResolverError> {
        if source_only || self.config.source_preference == SourcePreference::Source {
            return Ok(());
        }
        let keys: Vec<&str> = deps
            .iter()
            .copied()
            .filter(|d| !self.rosdep_memo.borrow().contains_key(*d))
            .filter(|d| {
                !self.config.overrides.contains_key(*d) && !sources.iter().any(|s| s.provides(d))
            })
            .filter(|d| !ament::is_installed(d))
            .collect();
        if keys.is_empty() {
            return Ok(());
        }
        let cache_dir = self.global.root.join("rosdep");
        match rosdep::resolve_many(&keys, &self.distro, Some(&cache_dir)) {
            Ok(map) => self.rosdep_memo.borrow_mut().extend(map),
            Err(e @ (RosdepError::NotFound | RosdepError::NotInitialised)) => return Err(e.into()),
            Err(e) => debug!("batched rosdep resolve failed, resolving per key: {e}"),
        }
        Ok(())
    }

    /// How a listed repository supplies `dep` (which it provides).
    fn source_method(&self, src: &sources::LoadedSource, dep: &str) -> Option<ResolutionMethod> {
        match &src.contents {
            sources::Contents::Repos { packages, .. } => {
                let p = packages.get(dep)?;
                Some(ResolutionMethod::ReposSource {
                    source_name: src.name().to_owned(),
                    repo: p.repo.clone(),
                    url: p.url.clone(),
                    version: p.version.clone(),
                    commit: p.commit.clone(),
                    path: p.path.clone(),
                })
            }
            sources::Contents::Index(cache) => self.rosdistro_method(dep, cache),
        }
    }

    /// A rosdistro distribution's source for `dep`: its release tag, or the
    /// development branch (`source-ref = "dev"`, or no release).
    fn rosdistro_method(&self, dep: &str, cache: &DistroCache) -> Option<ResolutionMethod> {
        let src = cache.lookup(dep)?;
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
        Some(ResolutionMethod::Source {
            repo: src.repo.clone(),
            url: src.url.clone(),
            branch: src.branch.clone(),
        })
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
                    repo,
                    url,
                    version,
                    commit,
                    path,
                    ..
                } => {
                    // One checkout per repository and commit, sparse to the
                    // package directories; a package at the root needs it
                    // whole.
                    let entry = source_repos
                        .entry(repo.clone())
                        .or_insert_with(|| SourceRepo {
                            url: url.clone(),
                            branch: version.clone(),
                            rev: None,
                            sparse_paths: Vec::new(),
                            full: false,
                            bare_name: None,
                            commit: Some(dep.locked_commit.clone().unwrap_or(commit.clone())),
                            stock: dep.repository.is_none(),
                        });
                    if path.is_empty() {
                        entry.full = true;
                    } else if !entry.sparse_paths.contains(path) {
                        entry.sparse_paths.push(path.clone());
                    }
                }
                ResolutionMethod::Source { repo, url, branch } => {
                    let entry = source_repos
                        .entry(repo.clone())
                        .or_insert_with(|| SourceRepo {
                            url: url.clone(),
                            branch: branch.clone(),
                            rev: None,
                            sparse_paths: Vec::new(),
                            full: false,
                            bare_name: None,
                            commit: dep.locked_commit.clone(),
                            stock: dep.repository.is_none(),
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
                            full: false,
                            bare_name: Some(format!("{repo}-release")),
                            commit: dep.locked_commit.clone(),
                            stock: dep.repository.is_none(),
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
                            full: false,
                            bare_name: None,
                            commit: dep.locked_commit.clone(),
                            stock: dep.repository.is_none(),
                        });
                }
            }
        }

        // Refuse before doing anything when the options forbid the work.
        // Without --offline, sources (which need no root) are still fetched
        // under --no-install; the missing binaries fail at the end.
        if !binary.is_empty() && opts.offline {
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
                    if repo.full { &[] } else { &repo.sparse_paths },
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

        if !binary.is_empty() && opts.no_install {
            return Err(install_required(&binary));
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
    /// From stock rosdistro (not a listed repository's index).
    stock: bool,
    /// Check out the whole repository even if `sparse_paths` is not empty
    /// (a `.repos` package at the repository root).
    full: bool,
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
/// ROS packages reachable from `roots` through rosdistro release
/// dependencies that depend (transitively) on a package in `changed`,
/// including the `changed` packages reached, sorted.
fn depending_on(
    cache: &DistroCache,
    roots: &[String],
    changed: &std::collections::HashSet<String>,
) -> Vec<String> {
    fn walk(
        pkg: &str,
        cache: &DistroCache,
        changed: &std::collections::HashSet<String>,
        memo: &mut HashMap<String, bool>,
    ) -> bool {
        if let Some(v) = memo.get(pkg) {
            return *v;
        }
        memo.insert(pkg.to_owned(), false); // cycle guard
        let result = changed.contains(pkg)
            || cache
                .release_deps(pkg)
                .is_some_and(|deps| deps.iter().any(|d| walk(d, cache, changed, memo)));
        memo.insert(pkg.to_owned(), result);
        result
    }
    let mut memo = HashMap::new();
    for root in roots {
        walk(root, cache, changed, &mut memo);
    }
    let mut out: Vec<String> = memo
        .into_iter()
        .filter_map(|(p, v)| v.then_some(p))
        .collect();
    out.sort();
    out
}

fn worktree_name(dep: &ResolvedDep) -> Option<String> {
    match &dep.method {
        ResolutionMethod::Source { repo, .. } | ResolutionMethod::ReposSource { repo, .. } => {
            Some(repo.clone())
        }
        ResolutionMethod::Release { .. } | ResolutionMethod::Override { .. } => {
            Some(dep.name.clone())
        }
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

/// The number of system packages in `plan` and the commands that install
/// them.
pub fn install_commands(plan: &ResolutionPlan) -> (usize, Vec<String>) {
    let binary: Vec<(&str, &str, &[String])> = plan
        .resolved
        .iter()
        .filter_map(|d| match &d.method {
            ResolutionMethod::Binary {
                installer,
                packages,
            } => Some((d.name.as_str(), installer.as_str(), packages.as_slice())),
            _ => None,
        })
        .collect();
    match install_required(&binary) {
        ResolverError::InstallRequired { count, commands } => (count, commands),
        _ => (0, Vec::new()),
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

/// The method of a `git` override (callers check `ov.git` is set).
fn override_method(ov: &DepOverride) -> ResolutionMethod {
    ResolutionMethod::Override {
        url: ov.git.clone().unwrap_or_default(),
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
