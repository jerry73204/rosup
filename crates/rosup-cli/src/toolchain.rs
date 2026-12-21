//! `rosup distro`, `rosup publish`, `rosup package`: the toolchain and
//! release commands (Phase 6). Logic lives in `rosup_core::distro` and
//! `rosup_core::release`; this module parses arguments and prints.

use std::io::IsTerminal;

use color_eyre::eyre::{Result, WrapErr, bail, eyre};
use rosup_core::{
    build::{engine::node_for, topo::BuildGraph},
    distro::{self, InstallState},
    project::Project,
    release,
    resolver::{rosdep_sources, rosdistro, rosdistro::DistroCache, store::GlobalStore},
};

#[derive(clap::Subcommand)]
pub enum DistroAction {
    /// List ROS distros with their support status and whether each is
    /// installed
    List {
        /// Download the distro list again
        #[arg(long)]
        refresh: bool,
        /// Use the distro list downloaded last time; no network
        #[arg(long)]
        offline: bool,
    },
    /// Install a distro with apt (ros-<distro>-ros-base) or from the official
    /// binary release
    Install {
        /// Distro to install, such as jazzy
        distro: String,
        /// Unpack the official binary release into rosup's data directory
        /// instead of using apt (no root needed)
        #[arg(long)]
        archive: bool,
        /// Run apt-get without asking first
        #[arg(short = 'y', long)]
        yes: bool,
    },
    /// Show or set the distro `rosup new` and `rosup init` use when none is
    /// given
    Default {
        /// Distro to make the default; omit to print the current default
        distro: Option<String>,
    },
    /// Remove a distro installed with `rosup distro install --archive`
    Remove {
        /// Distro to remove
        distro: String,
    },
}

#[derive(clap::Args)]
pub struct PublishArgs {
    /// Run the checks only; publish nothing
    #[arg(long)]
    dry_run: bool,
    /// Distro to release into [default: ros-distro in rosup.toml]
    #[arg(long)]
    distro: Option<String>,
    /// Release repository name in the ROS index [default: the repository
    /// the packages were released from before]
    #[arg(long)]
    repo: Option<String>,
    /// Set up a new release track (the repository's first release)
    #[arg(long)]
    new_track: bool,
    /// Packages to release [default: every workspace package]
    #[arg(short = 'p', long = "package")]
    packages: Vec<String>,
}

#[derive(clap::Args)]
pub struct PackageArgs {
    /// Packages to build [default: every workspace package, in dependency
    /// order]
    #[arg(short = 'p', long = "package")]
    packages: Vec<String>,
    /// Distro to package for [default: ros-distro in rosup.toml]
    #[arg(long)]
    distro: Option<String>,
    /// Directory for the .deb files [default: target/deb]
    #[arg(long)]
    out: Option<std::path::PathBuf>,
}

fn index_of(project: Option<&Project>) -> Option<String> {
    rosdistro::configured_index(project.and_then(|p| p.config.resolve.index.as_deref()))
}

fn cache_dir() -> Result<std::path::PathBuf> {
    Ok(GlobalStore::root_dir()
        .map_err(|e| eyre!("{e}"))?
        .join("index"))
}

fn current_project() -> Option<Project> {
    Project::load_from(&std::env::current_dir().ok()?).ok()
}

/// Warn once when the project's distro is end-of-life in the cached index.
pub fn warn_if_eol(project: &Project) {
    let Some(distro) = project.config.resolve.ros_distro.as_deref() else {
        return;
    };
    let Ok(cache) = cache_dir() else { return };
    if let Some(info) = distro::cached_info(&cache, index_of(Some(project)).as_deref(), distro)
        && info.is_eol()
    {
        eprintln!(
            "warning: ROS 2 {distro} is end-of-life; it gets no more updates. \
             See `rosup distro list` for supported distros."
        );
    }
}

pub fn cmd_distro(action: DistroAction) -> Result<()> {
    match action {
        DistroAction::List { refresh, offline } => distro_list(refresh, offline),
        DistroAction::Install {
            distro,
            archive,
            yes,
        } => distro_install(&distro, archive, yes),
        DistroAction::Default { distro: Some(d) } => {
            distro::set_default_distro(&d)?;
            println!("Default distro set to {d}.");
            if distro::install_state(&d) == InstallState::NotInstalled {
                eprintln!("note: {d} is not installed; run `rosup distro install {d}`");
            }
            Ok(())
        }
        DistroAction::Default { distro: None } => {
            match distro::default_distro() {
                Some(d) => println!("{d}"),
                None => println!("No default distro set."),
            }
            Ok(())
        }
        DistroAction::Remove { distro: d } => match distro::install_state(&d) {
            InstallState::System(path) => {
                bail!(
                    "{d} at {} was not installed by rosup; remove it with \
                 `sudo apt remove ros-{d}-*`",
                    path.display()
                );
            }
            _ => {
                let prefix = distro::remove(&d)?;
                println!("Removed {d} ({}).", prefix.display());
                Ok(())
            }
        },
    }
}

fn distro_list(refresh: bool, offline: bool) -> Result<()> {
    let project = current_project();
    let index = index_of(project.as_ref());
    let distros = distro::load_index(&cache_dir()?, index.as_deref(), refresh, offline)
        .wrap_err("failed to load the rosdistro index")?;
    let default = distro::default_distro();
    let width = distros.iter().map(|d| d.name.len()).max().unwrap_or(8);
    for d in distros.iter().filter(|d| d.kind != "ros1") {
        let state = match distro::install_state(&d.name) {
            InstallState::System(p) => format!("installed ({})", p.display()),
            InstallState::Managed(p) => format!("installed by rosup ({})", p.display()),
            InstallState::NotInstalled => String::new(),
        };
        let mark = if default.as_deref() == Some(d.name.as_str()) {
            "*"
        } else {
            " "
        };
        println!("{mark} {:width$}  {:12}  {state}", d.name, d.status);
    }
    Ok(())
}

fn distro_install(d: &str, archive: bool, yes: bool) -> Result<()> {
    // The index tells unknown names apart from typos; skip the check when it
    // cannot be read (offline, custom index without the distro list).
    let project = current_project();
    if let Ok(list) = distro::load_index(
        &cache_dir()?,
        index_of(project.as_ref()).as_deref(),
        false,
        false,
    ) {
        match list.iter().find(|x| x.name == d) {
            None => {
                bail!("{}", distro::DistroError::Unknown(d.to_owned()));
            }
            Some(info) if info.is_eol() => {
                eprintln!("warning: {d} is end-of-life");
            }
            _ => {}
        }
    }
    if let InstallState::System(p) | InstallState::Managed(p) = distro::install_state(d) {
        println!("{d} is already installed at {}.", p.display());
        return Ok(());
    }
    if archive {
        let platform = distro::host_platform();
        let asset = distro::find_archive(d, &platform)?;
        println!("Downloading {} ...", asset.name);
        let prefix = distro::install_archive(d, &asset)?;
        println!("Installed {d} at {}.", prefix.display());
        println!(
            "The archive does not include its system dependencies. Install them with:\n  \
             rosdep install --rosdistro {d} --from-paths {}/share --ignore-src -y \
             --skip-keys \"cyclonedds fastcdr fastrtps rti-connext-dds-6.0.1 urdfdom_headers\"",
            prefix.display()
        );
    } else {
        if !yes && !std::io::stdin().is_terminal() {
            bail!(
                "installing {} needs sudo; rerun with --yes (no TTY to prompt on)",
                distro::apt_package(d)
            );
        }
        distro::install_apt(d, yes)?;
        println!("Installed {d}.");
    }
    if distro::default_distro().is_none() {
        distro::set_default_distro(d)?;
        println!("Default distro set to {d}.");
    }
    Ok(())
}

fn require_project() -> Result<Project> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    Project::load_from(&cwd).map_err(|e| eyre!("{e}"))
}

fn project_distro(project: &Project, flag: Option<String>) -> Result<String> {
    flag.or_else(|| project.config.resolve.ros_distro.clone())
        .or_else(|| std::env::var("ROS_DISTRO").ok().filter(|d| !d.is_empty()))
        .ok_or_else(|| eyre!("no ROS distro: pass --distro or set ros-distro in rosup.toml"))
}

/// Members, optionally restricted to `names` (error for unknown names).
fn selected_members(
    project: &Project,
    names: &[String],
) -> Result<Vec<(std::path::PathBuf, rosup_core::package_xml::PackageManifest)>> {
    let members = project.package_dirs().map_err(|e| eyre!("{e}"))?;
    for name in names {
        if !members.iter().any(|(_, m)| &m.name == name) {
            bail!("package `{name}` is not a workspace member");
        }
    }
    Ok(members
        .into_iter()
        .filter(|(_, m)| names.is_empty() || names.contains(&m.name))
        .collect())
}

pub fn cmd_publish(args: PublishArgs) -> Result<()> {
    let project = require_project()?;
    let distro = project_distro(&project, args.distro)?;
    let packages = selected_members(&project, &args.packages)?;
    if packages.is_empty() {
        bail!("no packages to publish");
    }
    let index = index_of(Some(&project));
    let store = GlobalStore::open().map_err(|e| eyre!("{e}"))?;
    let cache = DistroCache::load_with(&store.cache, &distro, index.as_deref(), false, false)
        .map_err(|e| eyre!("{e}"))
        .wrap_err("cannot compare against the released versions")?;

    let checks = release::preflight(&packages, Some(&cache));
    let mut failed = 0;
    for c in &checks {
        let mark = if c.ok { "ok  " } else { "FAIL" };
        println!("{mark} {:<24} {:<15} {}", c.package, c.name, c.detail);
        failed += usize::from(!c.ok);
    }
    if failed > 0 {
        bail!("{failed} preflight check(s) failed");
    }

    let released_repo = packages
        .iter()
        .find_map(|(_, m)| cache.lookup(&m.name).map(|s| s.repo.clone()));
    // Release repositories outside ros2-gbp can vanish with their owner
    // (registry-overlay.md, "Source availability"); only for the public
    // index, where ros2-gbp is the norm.
    if index.is_none()
        && let Some(url) = packages.iter().find_map(|(_, m)| {
            cache
                .lookup(&m.name)?
                .release
                .as_ref()
                .map(|r| r.url.clone())
        })
        && !rosup_core::registry::is_ros2_gbp(&url)
    {
        println!(
            "note: the release repository {url} is outside ros2-gbp; consider moving it \
             there (https://github.com/ros2-gbp) so the source stays available"
        );
    }
    let repo = match (args.repo, released_repo) {
        (Some(r), _) | (None, Some(r)) => r,
        (None, None) => {
            bail!(
                "the packages are not in the {distro} index yet; pass --repo <name> \
             --new-track for the first release"
            );
        }
    };
    let mut cmd = release::bloom_release_command(&repo, &distro, args.new_track, index.as_deref());
    if args.dry_run {
        println!("Preflight passed. Would run: {}", display_command(&cmd));
        return Ok(());
    }
    release::require_tool("bloom-release")?;
    println!("Running: {}", display_command(&cmd));
    let status = cmd.status().wrap_err("failed to run bloom-release")?;
    if !status.success() {
        bail!("bloom-release failed with {status}");
    }
    Ok(())
}

fn display_command(cmd: &std::process::Command) -> String {
    std::iter::once(cmd.get_program())
        .chain(cmd.get_args())
        .map(|a| a.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn cmd_package(args: PackageArgs) -> Result<()> {
    let project = require_project()?;
    let distro = project_distro(&project, args.distro)?;
    let selected = selected_members(&project, &args.packages)?;
    let nodes = selected
        .iter()
        .map(|(dir, m)| node_for(dir, m, false))
        .collect();
    let order = BuildGraph::new(nodes)
        .map_err(|e| eyre!("{e}"))?
        .drain_sequential();

    let store = GlobalStore::open().map_err(|e| eyre!("{e}"))?;
    let rosdep_env = rosdep_sources::prepare(
        &store.root,
        &project.config.resolve.rosdep_sources,
        &project.root,
        false,
        false,
    )
    .map_err(|e| eyre!("{e}"))?
    .map(|e| e.vars())
    .unwrap_or_default();

    let out = args
        .out
        .unwrap_or_else(|| project.root.join("target").join("deb"));
    let work = out.join("work");
    let mut built = Vec::new();
    for node in &order {
        println!("Packaging {} ...", node.name);
        let debs = release::build_deb(&node.path, &node.name, &distro, &work, &out, &rosdep_env)
            .wrap_err_with(|| format!("packaging {} failed", node.name))?;
        for deb in &debs {
            println!("  {}", deb.display());
        }
        built.extend(debs);
    }
    let _ = std::fs::remove_dir_all(&work);
    println!("Built {} package(s) into {}.", built.len(), out.display());
    if order.len() > 1 {
        println!(
            "note: a package that depends on another member builds only once the \
             other member's .deb is installed and has a rosdep key \
             ([resolve] rosdep-sources)."
        );
    }
    Ok(())
}
