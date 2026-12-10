pub mod ament;
pub mod repos_file;
pub mod rosdep;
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
}

// ── Resolver ──────────────────────────────────────────────────────────────────

pub struct Resolver {
    distro: String,
    config: ResolveConfig,
    global: GlobalStore,
    project: ProjectStore,
    project_root: std::path::PathBuf,
    offline: bool,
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

        let project = ProjectStore::open(project_root);
        // Project dirs are created on demand in execute(), not here.

        Ok(Self {
            distro,
            config,
            global,
            project,
            project_root: project_root.to_owned(),
            offline: false,
        })
    }

    /// Never fetch the rosdistro cache from the network; use what is on disk.
    pub fn offline(mut self, offline: bool) -> Self {
        self.offline = offline;
        self
    }

    fn load_cache(&self, force_refresh: bool) -> Result<DistroCache, ResolverError> {
        let index = rosdistro::configured_index(self.config.index.as_deref());
        Ok(DistroCache::load_with(
            &self.global.cache,
            &self.distro,
            index.as_deref(),
            force_refresh,
            self.offline,
        )?)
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
                    Some(&self.global.src),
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
                });
            } else {
                match self.resolve_one(dep, &cache, &repos_index, source_only) {
                    Some(method) => plan.resolved.push(ResolvedDep {
                        name: dep.clone(),
                        version: planned_version(dep, &method, &cache),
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
            ResolutionMethod::Release { url, tag, .. } => {
                self.project.worktree(&dep.name).exists()
                    && self.project.read_ref(&dep.name) == Some((url.clone(), tag.clone()))
            }
            ResolutionMethod::Source { repo, url, .. } => {
                let worktree = self.project.worktree(repo);
                if !worktree.exists() || !self.ref_url_matches(repo, url) {
                    return false;
                }
                // Multi-package repo with sparse checkout: the package's
                // directory must have been materialised.
                *repo == dep.name
                    || !sparse::is_sparse(&worktree)
                    || worktree.join(&dep.name).exists()
            }
            ResolutionMethod::ReposSource { url, .. } => {
                self.project.worktree(&dep.name).exists() && self.ref_url_matches(&dep.name, url)
            }
            ResolutionMethod::Override { url, rev, .. } => {
                let worktree = self.project.worktree(&dep.name);
                if !worktree.exists() || !self.ref_url_matches(&dep.name, url) {
                    return false;
                }
                match rev {
                    Some(rev) => {
                        git_head(&worktree).is_some_and(|head| head.starts_with(rev.as_str()))
                    }
                    None => true,
                }
            }
        }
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

    /// A worktree without a recorded ref (made by an older rosup) is
    /// accepted; one recorded from a different URL is not.
    fn ref_url_matches(&self, worktree_name: &str, url: &str) -> bool {
        self.project
            .read_ref(worktree_name)
            .is_none_or(|(recorded, _)| recorded == url)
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
            if entry.path().is_dir() && !expected.contains(&name) {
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
                    &repo.branch,
                    repo.rev.as_deref(),
                    &repo.sparse_paths,
                    opts.shallow,
                )?;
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
            rosdep::install_direct(&resolved, false, opts.yes)?;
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

/// Clone or update a source repository using a two-level bare clone + worktree model.
///
/// # Global level (`~/.rosup/src/<repo>.git`)
/// A bare git clone serves as the shared object store. Git objects are
/// downloaded once and reused across all projects that need the same repo.
///
/// # Project level (`<project>/.rosup/src/<repo>/`)
/// A git worktree checked out from the bare clone. Each project gets an
/// isolated working directory at the pinned branch or rev. Two projects can
/// use different branches of the same repo without conflicts.
///
/// # Sparse checkout
/// When `sparse_paths` is non-empty (multi-package repos), only the listed
/// subdirectories are checked out. This significantly reduces disk usage for
/// large repos like `common_interfaces`.
///
/// # Release checkouts
/// For rosdistro releases the bare clone is the release repository
/// (`~/.rosup/src/<repo>-release.git`) and each package gets its own
/// worktree (`.rosup/src/<pkg>/`) at its release tag, so `bare_name` and
/// `worktree_name` differ.
///
/// # Recorded refs
/// The URL and ref of every worktree are recorded in `.rosup/refs/<name>`.
/// A worktree recorded from a different URL is replaced.
///
/// # Shallow clone
/// When `shallow` is true, the initial bare clone uses `--depth=1`. Faster
/// for CI but cannot switch branches without re-fetching.
#[allow(clippy::too_many_arguments)]
pub fn source_pull(
    global: &GlobalStore,
    project: &ProjectStore,
    bare_name: &str,
    worktree_name: &str,
    url: &str,
    branch: &str,
    rev: Option<&str>,
    sparse_paths: &[String],
    shallow: bool,
) -> Result<(), ResolverError> {
    let bare = global.bare_clone(bare_name);
    let worktree = project.worktree(worktree_name);
    let target = rev.unwrap_or(branch);
    let use_sparse = !sparse_paths.is_empty();
    // Release worktrees (`<pkg>` from `<repo>-release.git`) and pinned revs
    // never move, so an existing object store that already has them needs no
    // fetch.
    let release = bare_name != worktree_name;
    let immutable = release || rev.is_some();

    // ── Step 1: ensure bare clone exists and has the target ─────────────────
    if bare.exists() {
        if !(immutable && git_has_commit(&bare, target)) {
            info!("fetching {bare_name}");
            // A bare clone has no fetch refspec: name it so branches and
            // tags are actually updated.
            git(
                &bare,
                &[
                    "fetch",
                    "--quiet",
                    "--tags",
                    "origin",
                    "+refs/heads/*:refs/heads/*",
                ],
            )?;
        }
    } else {
        info!("cloning {bare_name} from {url}");
        if shallow {
            sparse::shallow_bare_clone(url, &bare)?;
        } else {
            // Always use --filter=blob:none so git fetches blobs on demand.
            // Saves bandwidth and disk on initial clone with no functional
            // downside — objects are transparently fetched when checked out.
            sparse::partial_bare_clone(url, &bare)?;
        }
    }

    // ── Step 2: ensure per-project worktree is at the right commit ──────────
    // A worktree from a different URL (an override changed, or a
    // development-branch checkout now replaced by a release checkout) cannot
    // be reset to a ref of this repo: start over.
    if worktree.exists() {
        let stale = match project.read_ref(worktree_name) {
            Some((recorded_url, _)) => recorded_url != url,
            None => release,
        };
        if stale {
            info!("replacing checkout .rosup/src/{worktree_name} (source changed)");
            project.remove_worktree(worktree_name)?;
        }
    }

    if worktree.exists() {
        // Worktree already exists — reset to the target ref.
        git(&worktree, &["reset", "--quiet", "--hard", target])?;

        // If sparse checkout is active, add any new paths.
        if use_sparse && sparse::is_sparse(&worktree) {
            let path_refs: Vec<&str> = sparse_paths.iter().map(String::as_str).collect();
            sparse::sparse_add_paths(&worktree, &path_refs)?;
        }
    } else {
        // Forget worktrees whose directories were deleted, so the path can
        // be registered again.
        git(&bare, &["worktree", "prune"])?;
        if use_sparse {
            // Sparse checkout: add worktree with --no-checkout, configure
            // sparse, then materialise only the needed directories.
            sparse::sparse_worktree_add(&bare, &worktree, target)?;
            let path_refs: Vec<&str> = sparse_paths.iter().map(String::as_str).collect();
            sparse::sparse_init_and_checkout(&worktree, &path_refs)?;
        } else {
            // Full checkout: add a new detached worktree from the bare clone.
            let worktree_str = worktree.display().to_string();
            git(
                &bare,
                &[
                    "worktree",
                    "add",
                    "--quiet",
                    "--detach",
                    &worktree_str,
                    target,
                ],
            )?;
        }
    }

    project.write_ref(worktree_name, url, target)?;
    Ok(())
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

/// `git rev-parse HEAD` in `worktree`, or `None` if it fails.
fn git_head(worktree: &Path) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(worktree)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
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
