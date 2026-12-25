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
        #[arg(long, conflicts_with = "source")]
        archive: bool,
        /// Build the distro from source into rosup's data directory, for
        /// hosts without ROS binaries (Debian, Fedora, other Ubuntu
        /// releases, ...)
        #[arg(long)]
        source: bool,
        /// With --source: the variant to build up to
        #[arg(long, requires = "source", default_value = rosup_core::distro_source::DEFAULT_VARIANT,
              value_parser = clap::builder::PossibleValuesParser::new(rosup_core::distro_source::VARIANTS))]
        variant: String,
        /// Run apt-get, and add the ROS apt repository when missing, without
        /// asking first
        #[arg(short = 'y', long)]
        yes: bool,
        /// Install only the distro: skip ros-dev-tools (colcon, rosdep,
        /// compilers) and rosdep init / update
        #[arg(long)]
        no_tools: bool,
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

/// Refuse a distro name the rosdistro index does not list (typos); warn on
/// an end-of-life one. Skipped when the index cannot be read (offline,
/// custom index without the distro list).
fn check_known_distro(d: &str, project: Option<&Project>) -> Result<()> {
    if let Ok(list) = distro::load_index(&cache_dir()?, index_of(project).as_deref(), false, false)
    {
        match list.iter().find(|x| x.name == d) {
            None => {
                bail!("{}", distro::DistroError::Unknown(d.to_owned()));
            }
            Some(info) if info.is_eol() => eprintln!("warning: {d} is end-of-life"),
            _ => {}
        }
    }
    Ok(())
}

/// The project's `[resolve] distro-prefix`, when the project builds on
/// `distro`.
fn configured_prefix(project: Option<&Project>, distro: &str) -> Option<std::path::PathBuf> {
    let project = project?;
    let resolve = &project.config.resolve;
    if resolve.ros_distro.as_deref() != Some(distro) {
        return None;
    }
    let prefix = resolve.distro_prefix.as_ref()?;
    Some(project.root.join(prefix))
}

/// Ask a yes/no question on the terminal; anything but y/yes is no.
fn confirm(question: &str) -> Result<bool> {
    use std::io::Write;
    eprint!("{question} [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

/// Whether rosup should run `rosdep update` for `d`, and whether `d` is
/// end-of-life: a plain update leaves those out, so their ROS package
/// keys need `--include-eol-distros`.
fn rosdep_needs_update(d: &str) -> (bool, bool) {
    let eol = cache_dir()
        .ok()
        .and_then(|c| distro::cached_info(&c, index_of(current_project().as_ref()).as_deref(), d))
        .is_some_and(|info| info.is_eol());
    let need = !distro::rosdep_updated() || (eol && !distro::rosdep_covers(d));
    (need, eol)
}

fn update_rosdep(include_eol: bool) -> Result<()> {
    if include_eol {
        println!("Updating rosdep's database (rosdep update --include-eol-distros) ...");
    } else {
        println!("Updating rosdep's database (rosdep update) ...");
    }
    distro::rosdep_update(include_eol)?;
    Ok(())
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
            source,
            variant,
            yes,
            no_tools,
        } => {
            if source {
                distro_install_source(&distro, &variant, yes)
            } else {
                distro_install(&distro, archive, yes, !no_tools)
            }
        }
        DistroAction::Default { distro: Some(d) } => {
            distro::set_default_distro(&d)?;
            println!("Default distro set to {d}.");
            let configured = configured_prefix(current_project().as_ref(), &d);
            if distro::find_install(&d, configured.as_deref()) == InstallState::NotInstalled {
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
        let configured = configured_prefix(project.as_ref(), &d.name);
        let state = match distro::find_install(&d.name, configured.as_deref()) {
            InstallState::System(p) => format!("installed ({})", p.display()),
            InstallState::Managed(p) => format!("installed by rosup ({})", p.display()),
            InstallState::External { path, via } => {
                format!("installed ({}, {via})", path.display())
            }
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

fn distro_install(d: &str, archive: bool, yes: bool, tools: bool) -> Result<()> {
    let project = current_project();
    check_known_distro(d, project.as_ref())?;
    let configured = configured_prefix(project.as_ref(), d);
    let state = distro::find_install(d, configured.as_deref());
    let platform = distro::host_platform();
    if archive {
        if let Some(p) = state.path() {
            println!("{d} is already installed at {}.", p.display());
            return Ok(());
        }
        if !platform.ubuntu {
            bail!("{}", distro::unsupported_host(d, &platform));
        }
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
    } else if platform.family == distro::Family::Rhel {
        install_with_dnf(d, &state, &platform, yes, tools)?;
    } else {
        install_with_apt(d, &state, &platform, yes, tools)?;
    }
    if distro::default_distro().is_none() {
        distro::set_default_distro(d)?;
        println!("Default distro set to {d}.");
    }
    Ok(())
}

/// `rosup distro install --source`: build the distro from source into the
/// managed prefix. Every step is skipped when done; a second run with the
/// same release and variant changes nothing.
fn distro_install_source(d: &str, variant: &str, yes: bool) -> Result<()> {
    use rosup_core::distro_source as src;
    let project = current_project();
    check_known_distro(d, project.as_ref())?;
    let configured = configured_prefix(project.as_ref(), d);
    match distro::find_install(d, configured.as_deref()) {
        InstallState::Managed(_) | InstallState::NotInstalled => {}
        found => {
            let p = found
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            println!("{d} is already installed at {p}; nothing to build.");
            return Ok(());
        }
    }
    let previous = src::built(d);
    if previous.is_none() && distro::install_state(d) != InstallState::NotInstalled {
        let p = distro::managed_prefix(d)?;
        println!(
            "{d} is already installed at {} (binary archive); remove it first with \
             `rosup distro remove {d}` to build from source.",
            p.display()
        );
        return Ok(());
    }

    let (git_ref, lookup_error) = src::source_ref(d);
    if let Some(e) = &lookup_error {
        if let Some(prev) = &previous
            && prev.variant == variant
        {
            eprintln!("warning: {e}");
            println!(
                "{d} is built from source ({}, {}); could not check for a newer release.",
                prev.git_ref, prev.variant
            );
            return Ok(());
        }
        eprintln!("warning: {e}; building the `{git_ref}` branch instead of a release");
    }
    if let Some(prev) = &previous
        && prev.git_ref == git_ref
        && prev.variant == variant
    {
        println!(
            "{d} is built from source and up to date ({git_ref}, {variant}, {} packages) at {}.",
            prev.packages,
            distro::managed_prefix(d)?.display()
        );
        return Ok(());
    }

    let platform = distro::host_platform();
    ensure_source_tools(d, &platform, yes)?;

    let work = src::work_dir(d)?;
    let src_dir = work.join("src");
    println!(
        "Fetching the sources of {d} ({git_ref}) into {} ...",
        src_dir.display()
    );
    let repos = src::with_variants(src::repos_file(&git_ref)?, d);
    let cloned = src::checkout(&repos, &src_dir)?;
    println!(
        "{} repositories ({} cloned, {} already checked out).",
        repos.repos.len(),
        cloned,
        repos.repos.len() - cloned
    );

    let packages = src::discover(&src_dir, d)?;
    if !packages.contains_key(variant) {
        bail!("the sources of {d} ({git_ref}) have no package `{variant}`");
    }
    let selected = src::closure(&packages, variant);
    let keys = src::system_keys(&packages, &selected);
    println!(
        "{} packages up to {variant}; resolving {} system dependencies with rosdep ...",
        selected.len(),
        keys.len()
    );
    if !yes && !std::io::stdin().is_terminal() {
        bail!("installing system dependencies needs sudo; rerun with --yes (no TTY to prompt on)");
    }
    let left = src::install_system_deps(&keys, d, yes)?;
    if !left.unresolved.is_empty() {
        eprintln!(
            "warning: rosdep has no rule on {platform} for: {}. The build may fail \
             if a package needs them; install them by hand if it does.",
            left.unresolved.join(", ")
        );
    }
    if !left.ros_packages.is_empty() {
        eprintln!(
            "warning: not in the sources, and only available as ROS binaries: {}. \
             The build may fail if a package needs them.",
            left.ros_packages.join(", ")
        );
    }

    println!(
        "Building {} packages with colcon; this takes a while ...",
        selected.len()
    );
    let prefix = src::build(d, &git_ref, variant, selected.len())?;
    println!(
        "Installed {d} ({variant}, {git_ref}) at {}.",
        prefix.display()
    );
    if distro::default_distro().is_none() {
        distro::set_default_distro(d)?;
        println!("Default distro set to {d}.");
    }
    Ok(())
}

/// What a source build needs on the host: git, a C++ compiler, cmake,
/// python3, colcon and an initialised rosdep. On Debian-like hosts missing
/// tools come from `ros-dev-tools` (the ROS apt repository has it for
/// Debian too); elsewhere the error lists what to install.
fn ensure_source_tools(d: &str, platform: &distro::Platform, yes: bool) -> Result<()> {
    let compiler = distro::on_path("c++") || distro::on_path("g++") || distro::on_path("clang++");
    let missing: Vec<&str> = [
        ("git", distro::on_path("git")),
        ("a C++ compiler", compiler),
        ("cmake", distro::on_path("cmake")),
        ("python3", distro::on_path("python3")),
        ("colcon", distro::on_path("colcon")),
        ("rosdep", distro::on_path("rosdep")),
    ]
    .into_iter()
    .filter_map(|(name, ok)| (!ok).then_some(name))
    .collect();
    if !missing.is_empty() {
        if platform.family != distro::Family::Debian {
            bail!(
                "building ROS from source needs {} on PATH. Install them with your \
                 package manager (colcon and rosdep also with \
                 `python3 -m pip install colcon-common-extensions rosdep vcstool`), \
                 then rerun",
                missing.join(", ")
            );
        }
        if !yes && !std::io::stdin().is_terminal() {
            bail!(
                "installing {} needs sudo; rerun with --yes (no TTY to prompt on)",
                distro::DEV_TOOLS_PACKAGE
            );
        }
        if distro::apt_candidate(distro::DEV_TOOLS_PACKAGE).is_none() {
            match distro::apt_repo() {
                distro::AptRepo::AptSource => distro::apt_update()?,
                distro::AptRepo::Legacy(file) => {
                    bail!("{}", distro::legacy_repo_help(&file));
                }
                distro::AptRepo::Missing => {
                    println!(
                        "Missing: {}. rosup will install the {} package for {} {} (it adds \
                         the ROS apt repository and its signing key), run `apt-get update` \
                         and install {}, all with sudo.",
                        missing.join(", "),
                        distro::APT_SOURCE_PACKAGE,
                        platform.os,
                        platform.codename,
                        distro::DEV_TOOLS_PACKAGE
                    );
                    if !yes && !confirm("Set up the ROS 2 apt repository?")? {
                        bail!("cancelled; nothing was changed");
                    }
                    distro::setup_apt_repo(platform)?;
                }
            }
        }
        distro::install_apt(&[distro::DEV_TOOLS_PACKAGE.to_owned()], yes)?;
        println!(
            "Installed {} (colcon, rosdep, compilers).",
            distro::DEV_TOOLS_PACKAGE
        );
    }
    if !distro::rosdep_initialised() {
        println!("Initialising rosdep (sudo rosdep init) ...");
        distro::rosdep_init()?;
    }
    let (need_update, eol) = rosdep_needs_update(d);
    if need_update {
        update_rosdep(eol)?;
    }
    Ok(())
}

/// `rosup distro install` on RHEL-like hosts and Fedora: the dnf
/// counterpart of [`install_with_apt`]. ROS publishes RPMs for x86_64 only.
fn install_with_dnf(
    d: &str,
    state: &InstallState,
    platform: &distro::Platform,
    yes: bool,
    tools: bool,
) -> Result<()> {
    let base = distro::apt_package(d);
    let need_base = state.path().is_none();
    let need_tools = tools && !distro::dev_tools_present();
    let need_init = tools && !distro::rosdep_initialised();
    let (need_update, eol) = rosdep_needs_update(d);
    let need_update = tools && need_update;
    let mut packages: Vec<String> = Vec::new();
    if need_base {
        packages.push(base.clone());
    }
    if need_tools {
        packages.push(distro::DEV_TOOLS_PACKAGE.to_owned());
    }
    if packages.is_empty() && !need_init && !need_update {
        let at = state
            .path()
            .map(|p| format!(" at {}", p.display()))
            .unwrap_or_default();
        if tools {
            println!("{d} is already installed{at}; colcon and rosdep are ready.");
        } else {
            println!("{d} is already installed{at}.");
        }
        return Ok(());
    }
    if let Some(p) = state.path() {
        println!("{d} is already installed at {}.", p.display());
    }
    if need_base && platform.arch != "amd64" {
        bail!(
            "ROS publishes RPMs for x86_64 only, and this host is {platform}. Build {d} \
             from source with `rosup distro install {d} --source`"
        );
    }
    if (!packages.is_empty() || need_init) && !yes && !std::io::stdin().is_terminal() {
        bail!(
            "installing {} needs sudo; rerun with --yes (no TTY to prompt on)",
            if packages.is_empty() {
                "rosdep's sources".to_owned()
            } else {
                packages.join(" ")
            }
        );
    }
    let repo_ready = distro::rpm_installed(distro::RPM_RELEASE_PACKAGE)
        || packages.iter().all(|p| distro::dnf_available(p));
    if !packages.is_empty() && !repo_ready {
        let steps = distro::rpm_repo_steps(platform)?;
        println!(
            "{} {} the ROS 2 RPM repository, which is not set up. rosup will run, with sudo:",
            packages.join(" and "),
            if packages.len() == 1 { "needs" } else { "need" }
        );
        for step in &steps {
            println!("  sudo {}", step.join(" "));
        }
        if !yes && !confirm("Set up the ROS 2 RPM repository?")? {
            bail!("cancelled; nothing was changed");
        }
        distro::setup_rpm_repo(&steps)?;
    }
    if need_base && !distro::dnf_available(&base) {
        bail!(
            "{base} is not available for {platform}; see https://www.ros.org/reps/rep-2000.html \
             for the platforms of {d}, or build it with `rosup distro install {d} --source`"
        );
    }
    if !packages.is_empty() {
        distro::install_dnf(&packages, yes)?;
        if need_base {
            println!("Installed {d}.");
        }
        if need_tools {
            println!(
                "Installed {} (colcon, rosdep, compilers).",
                distro::DEV_TOOLS_PACKAGE
            );
        }
    }
    if need_init {
        println!("Initialising rosdep (sudo rosdep init) ...");
        distro::rosdep_init()?;
    }
    if need_update {
        update_rosdep(eol)?;
    }
    Ok(())
}

/// `rosup distro install` without `--archive`: bring the distro, the
/// development tools and rosdep to a working state, doing only the steps
/// that are not done yet. Running it again changes nothing.
fn install_with_apt(
    d: &str,
    state: &InstallState,
    platform: &distro::Platform,
    yes: bool,
    tools: bool,
) -> Result<()> {
    let base = distro::apt_package(d);
    let need_base = state.path().is_none();
    // Tools are managed with apt on Ubuntu only; elsewhere a found distro is
    // all `install` reports.
    let tools = tools && platform.ubuntu;
    let need_tools = tools && !distro::dev_tools_present();
    let need_init = tools && !distro::rosdep_initialised();
    let (need_update, eol) = rosdep_needs_update(d);
    let need_update = tools && need_update;

    let mut packages: Vec<String> = Vec::new();
    let mut plan = distro::AptPlan::Ready;
    if need_base {
        plan = distro::plan_apt(d, platform)?;
        packages.push(base.clone());
    }
    if need_tools {
        packages.push(distro::DEV_TOOLS_PACKAGE.to_owned());
        if plan == distro::AptPlan::Ready
            && distro::apt_candidate(distro::DEV_TOOLS_PACKAGE).is_none()
        {
            plan = match distro::apt_repo() {
                distro::AptRepo::AptSource => distro::AptPlan::Update,
                distro::AptRepo::Legacy(file) => {
                    bail!("{}", distro::legacy_repo_help(&file));
                }
                distro::AptRepo::Missing => distro::AptPlan::AddRepo,
            };
        }
    }

    if packages.is_empty() && !need_init && !need_update {
        let at = state
            .path()
            .map(|p| format!(" at {}", p.display()))
            .unwrap_or_default();
        if tools {
            println!("{d} is already installed{at}; colcon and rosdep are ready.");
        } else {
            println!("{d} is already installed{at}.");
        }
        return Ok(());
    }
    if let Some(p) = state.path() {
        println!("{d} is already installed at {}.", p.display());
    }

    let needs_sudo = !packages.is_empty() || need_init;
    if needs_sudo && !yes && !std::io::stdin().is_terminal() {
        bail!(
            "installing {} needs sudo; rerun with --yes (no TTY to prompt on)",
            if packages.is_empty() {
                "rosdep's sources".to_owned()
            } else {
                packages.join(" ")
            }
        );
    }
    match plan {
        distro::AptPlan::Ready => {}
        distro::AptPlan::Update => {
            println!("Updating the apt package lists ...");
            distro::apt_update()?;
        }
        distro::AptPlan::AddRepo => {
            println!(
                "{} {} the ROS 2 apt repository, which is not set up. rosup will \
                 install the {} package for Ubuntu {} (it adds the repository and its \
                 signing key) and run `apt-get update`, both with sudo.",
                packages.join(" and "),
                if packages.len() == 1 { "needs" } else { "need" },
                distro::APT_SOURCE_PACKAGE,
                platform.codename
            );
            if !yes && !confirm("Set up the ROS 2 apt repository?")? {
                bail!("cancelled; nothing was changed");
            }
            distro::setup_apt_repo(platform)?;
        }
    }
    if plan != distro::AptPlan::Ready {
        if need_base && distro::apt_candidate(&base).is_none() {
            bail!("{}", distro::not_built_for(d, platform));
        }
        if need_tools && distro::apt_candidate(distro::DEV_TOOLS_PACKAGE).is_none() {
            bail!(
                "{} is not available for Ubuntu {} {}",
                distro::DEV_TOOLS_PACKAGE,
                platform.codename,
                platform.arch
            );
        }
    }
    if !packages.is_empty() {
        distro::install_apt(&packages, yes)?;
        if need_base {
            println!("Installed {d}.");
        }
        if need_tools {
            println!(
                "Installed {} (colcon, rosdep, compilers).",
                distro::DEV_TOOLS_PACKAGE
            );
        }
    }
    if need_init {
        println!("Initialising rosdep (sudo rosdep init) ...");
        distro::rosdep_init()?;
    }
    if need_update {
        update_rosdep(eol)?;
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
