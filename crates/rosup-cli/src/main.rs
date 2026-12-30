use std::collections::HashMap;

mod toolchain;

use clap::{CommandFactory, Parser, Subcommand};
use color_eyre::eyre::{Result, WrapErr};
use rosup_core::{
    builder::{self, BuildOptions, CleanOptions, TestOptions},
    config::ResolveConfig,
    init::{self, InitMode},
    lockfile::{self, Lockfile},
    manifest::{self, DepTag},
    new::{self, BuildType, NewOptions},
    overlay, profile,
    project::Project,
    resolver::{
        ExecuteOptions, ResolutionMethod, ResolutionPlan, Resolver, ResolverError,
        rosdistro::DistroCache,
        store::{GlobalStore, ProjectStore},
    },
    ros_env, runner,
};

mod complete;
mod inspect;

const TOP_AFTER_HELP: &str = "\
Typical workflow:
  rosup new my_pkg --ros-distro humble   Create a package
  rosup add rclcpp                       Add a dependency to package.xml
  rosup build                            Install missing deps, then build
  rosup run my_pkg my_node               Run a node from the build

Run `rosup <command> --help` for the options of a command.
Guide: https://github.com/jerry73204/rosup/tree/main/docs/guide";

#[derive(Parser)]
#[command(
    name = "rosup",
    about = "A Cargo-like package manager for ROS 2",
    long_about = "A Cargo-like package manager for ROS 2.\n\n\
        rosup reads package.xml, installs or fetches the dependencies it \
        names, builds your packages, and runs them with the right ROS \
        environment, so you never source setup.bash by hand.",
    after_help = TOP_AFTER_HELP
)]
#[command(version, propagate_version = true)]
struct Cli {
    /// Print more detail (-v, -vv, -vvv)
    #[arg(short, long, action = clap::ArgAction::Count, global = true, help_heading = "Global options")]
    verbose: u8,

    /// Use this rosup.toml instead of searching up from the current directory
    #[arg(long, global = true, help_heading = "Global options")]
    manifest_path: Option<std::path::PathBuf>,

    /// Keep the ROS environment already sourced in this shell instead of
    /// replacing it with the one rosup.toml describes
    #[arg(long, global = true, help_heading = "Global options")]
    inherit_env: bool,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum CacheAction {
    /// List cached dependency builds with their size and last use
    List,
    /// Remove dependency builds not used recently
    Gc {
        /// Remove builds not used for this many days
        #[arg(long, default_value = "30")]
        older_than: u64,
        /// Also remove source checkouts that no project uses (and git clones
        /// left without checkouts) created more than `--older-than` days ago
        #[arg(long)]
        sources: bool,
    },
    /// Remove every cached dependency build
    Clean,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum EnvShell {
    Bash,
    Zsh,
    Fish,
}

// Variants carry `display_order` so `rosup --help` lists them in workflow
// order: project setup, dependencies, build and run, toolchain and
// release, then inspection and shell helpers.
#[derive(Subcommand)]
enum Command {
    /// Create a new ROS 2 package
    #[command(
        display_order = 1,
        after_help = "\
Examples:
  rosup new my_pkg --ros-distro humble
  rosup new my_pkg --ros-distro humble --node talker --dep rclcpp --dep std_msgs
  rosup new my_py_pkg --ros-distro jazzy --build-type ament_python --node listener"
    )]
    New {
        /// Package name (also the name of the new directory)
        name: String,
        /// ROS distro, such as humble or jazzy [default: `rosup distro
        /// default`, else asked interactively]
        #[arg(long)]
        ros_distro: Option<String>,
        /// Build system: ament_cmake or ament_python [default: asked
        /// interactively]
        #[arg(long)]
        build_type: Option<BuildType>,
        /// Add a <depend> on this package (repeatable)
        #[arg(long = "dep")]
        deps: Vec<String>,
        /// Generate a starter node with this name
        #[arg(long)]
        node: Option<String>,
        /// Create the package inside this directory [default: current
        /// directory]
        #[arg(long)]
        destination: Option<std::path::PathBuf>,
    },
    /// Set up rosup for an existing package or workspace
    #[command(
        display_order = 2,
        long_about = "Set up rosup for an existing package or workspace.\n\n\
            Writes rosup.toml in the current directory. A directory with \
            package.xml becomes a package project; pass --workspace for a \
            directory of packages (such as a colcon workspace with src/).",
        after_help = "\
Examples:
  rosup init                              In a package directory
  rosup init --workspace --ros-distro humble
                                          At the root of a colcon workspace
  rosup init --workspace --lock           Also write the package list explicitly"
    )]
    Init {
        /// Treat the directory as a workspace of several packages
        #[arg(long)]
        workspace: bool,
        /// Write the workspace packages as an explicit list instead of
        /// finding them automatically (needs --workspace)
        #[arg(long)]
        lock: bool,
        /// ROS distro, such as humble or jazzy [default: $ROS_DISTRO, then
        /// `rosup distro default`, else asked interactively]
        #[arg(long)]
        ros_distro: Option<String>,
        /// Overwrite an existing rosup.toml
        #[arg(long)]
        force: bool,
    },
    /// Download a released ROS package's source to work on it
    #[command(display_order = 3)]
    Clone {
        /// Package to clone, as named in the ROS index
        package_name: String,
        /// ROS distro to take the release from [default: the project's or
        /// $ROS_DISTRO]
        #[arg(long)]
        distro: Option<String>,
        /// Clone into this directory [default: current directory]
        #[arg(long)]
        destination: Option<std::path::PathBuf>,
    },
    /// Update the workspace package list in rosup.toml
    #[command(display_order = 4)]
    Sync {
        /// Print what would change without writing rosup.toml
        #[arg(long)]
        dry_run: bool,
        /// Exit non-zero if the package list is out of date, without
        /// changing anything (for CI)
        #[arg(long)]
        check: bool,
        /// Switch to an explicit package list instead of finding packages
        /// automatically
        #[arg(long)]
        lock: bool,
    },
    /// Add a dependency to package.xml
    #[command(
        display_order = 10,
        after_help = "\
Examples:
  rosup add rclcpp                        <depend>: needed to build and run
  rosup add std_msgs --exec               <exec_depend>: needed at run time only
  rosup add ament_lint_auto --test        <test_depend>: needed for tests only
  rosup add nav2_core -p my_nav           In workspace member my_nav"
    )]
    Add {
        /// Package to depend on (a ROS package or a rosdep key)
        dep_name: String,
        /// Workspace package whose package.xml to edit [default: the
        /// package in the current directory]
        #[arg(short, long, add = complete::packages())]
        package: Option<String>,
        /// Add as <build_depend> only (needed to build)
        #[arg(long, conflicts_with_all = ["exec", "test", "dev"])]
        build: bool,
        /// Add as <exec_depend> only (needed at run time)
        #[arg(long, conflicts_with_all = ["build", "test", "dev"])]
        exec: bool,
        /// Add as <test_depend> only (needed for tests)
        #[arg(long, conflicts_with_all = ["build", "exec", "dev"])]
        test: bool,
        /// Add as <build_depend> and <test_depend>
        #[arg(long, conflicts_with_all = ["build", "exec", "test"])]
        dev: bool,
    },
    /// Remove a dependency from package.xml
    #[command(display_order = 11)]
    Remove {
        /// Dependency to remove
        dep_name: String,
        /// Workspace package whose package.xml to edit [default: the
        /// package in the current directory]
        #[arg(short, long, add = complete::packages())]
        package: Option<String>,
    },
    /// Install and fetch missing dependencies without building
    #[command(
        display_order = 12,
        long_about = "Install and fetch missing dependencies without building.\n\n\
            Works out where each dependency in package.xml comes from \
            (workspace, your registered sources, installed ROS, apt/pip via \
            rosdep, or a source release), installs or fetches only what is \
            missing, and records the result in rosup.lock. Installing system \
            packages may ask for sudo.",
        after_help = "\
Examples:
  rosup resolve --dry-run                 Show the plan, change nothing
  rosup resolve -y                        Install without prompting (CI, scripts)
  rosup resolve --update rclcpp           Re-resolve one dependency, ignoring rosup.lock
  rosup resolve --check                   Fail if rosup.lock is out of date (CI)"
    )]
    Resolve {
        /// Show what would be installed and fetched without doing it
        #[arg(long)]
        dry_run: bool,
        /// Build every external dependency from source instead of
        /// installing apt/pip packages
        #[arg(long)]
        source_only: bool,
        /// Download the ROS index again and update existing source checkouts
        #[arg(long)]
        refresh: bool,
        #[command(flatten)]
        install: ResolveArgs,
        /// Clone source dependencies without history (faster, but switching
        /// versions later needs a new fetch)
        #[arg(long)]
        shallow: bool,
        /// Re-resolve ignoring rosup.lock: all dependencies, or only the
        /// named ones
        #[arg(long, num_args = 0.., value_name = "DEP", conflicts_with = "check")]
        update: Option<Vec<String>>,
        /// Exit non-zero if rosup.lock is missing or out of date, without
        /// changing anything (for CI)
        #[arg(long, conflicts_with = "dry_run")]
        check: bool,
    },
    /// Show each package's dependencies and where each one comes from
    #[command(
        display_order = 13,
        after_help = "\
Examples:
  rosup tree                              Every package and its direct dependencies
  rosup tree -p my_pkg                    One package
  rosup tree -i rclcpp                    Which packages depend on rclcpp
  rosup tree -d                           Dependencies shared by several packages"
    )]
    Tree(inspect::TreeArgs),
    /// Find packages that launch files, xacro and URDF files name but that
    /// will not be there at launch
    #[command(
        display_order = 13,
        after_help = "\
Scans the launch, xacro and URDF files of the workspace packages and of the
fetched source dependencies for $(find pkg), $(find-pkg-share pkg),
pkg=\"…\" / package=\"…\", FindPackageShare('pkg') and similar. A package
named there that is neither in the workspace, in rosup.lock, nor installed
would fail the launch. Plugin class names in parameter files are not
covered: check the launch log for \"Failed to load node\" and
\"plugin … is not available\".

With --launch, the launch tree is evaluated instead, with play_launch
(`play_launch resolve --missing-packages collect`) in the project
environment: launch arguments, conditions, includes and Python are
evaluated as `ros2 launch` would, so only what that launch runs is
reported.

Examples:
  rosup check                                       Scan every launch file
  rosup check --launch my_launch bringup.launch.xml Evaluate one launch
  rosup check --launch my_launch bringup.launch.xml use_sim:=true"
    )]
    Check {
        /// Evaluate this launch (package and file, or a path, then
        /// KEY:=VALUE arguments) with play_launch instead of scanning
        #[arg(
            long,
            num_args = 1..,
            value_name = "PKG FILE [ARG:=VALUE]...",
            allow_hyphen_values = true
        )]
        launch: Option<Vec<String>>,
    },
    /// Search the ROS package index by name and keyword
    #[command(display_order = 14)]
    Search {
        /// Text to look for in package names and keywords
        query: String,
        /// ROS distro to search [default: the project's or $ROS_DISTRO]
        #[arg(long)]
        distro: Option<String>,
        /// Show at most this many results
        #[arg(long, default_value = "20")]
        limit: usize,
    },
    /// Take dependencies from other repositories (.repos, ROS index, git)
    #[command(display_order = 15)]
    Source {
        #[command(subcommand)]
        action: SourceAction,
    },
    /// Skip a dependency named in package.xml
    #[command(display_order = 16)]
    Ignore {
        /// Dependencies to ignore; omit to list the ignored ones
        #[arg(value_name = "DEP")]
        deps: Vec<String>,
        /// List the ignored dependencies
        #[arg(long)]
        list: bool,
    },
    /// Stop skipping a dependency
    #[command(display_order = 17)]
    Unignore {
        /// Dependencies to stop ignoring
        #[arg(value_name = "DEP", required = true)]
        deps: Vec<String>,
    },
    /// Leave packages out of the workspace by path or name
    #[command(display_order = 18)]
    Exclude {
        /// Paths to exclude; `*` is allowed in the last part (e.g.
        /// "src/localization/autoware_isaac_*")
        #[arg(value_name = "PATTERN")]
        patterns: Vec<String>,
        /// Exclude packages by name
        #[arg(long, num_args = 1.., conflicts_with = "patterns")]
        pkg: Vec<String>,
        /// List the excluded paths
        #[arg(long)]
        list: bool,
    },
    /// Bring excluded packages back into the workspace
    #[command(display_order = 19)]
    Include {
        /// Excluded paths to bring back
        #[arg(value_name = "PATH")]
        patterns: Vec<String>,
        /// Bring packages back by name
        #[arg(long, num_args = 1.., conflicts_with = "patterns")]
        pkg: Vec<String>,
    },
    /// Check locked dependencies for known security advisories
    #[command(
        display_order = 20,
        long_about = "Check locked dependencies for known security advisories.\n\n\
            Compares the versions in rosup.lock with the advisories published \
            in the rosup package index and lists the affected packages. Exits \
            non-zero when any are found.",
        after_help = "\
Examples:
  rosup audit                             Check against the latest advisories
  rosup audit --offline                   Use the advisories downloaded last time"
    )]
    Audit {
        /// Use the advisories downloaded last time; no network
        #[arg(long)]
        offline: bool,
    },
    /// Install missing dependencies, then build
    #[command(
        display_order = 30,
        long_about = "Install missing dependencies, then build.\n\n\
            Inside a workspace package's directory only that package is built \
            (like Cargo); --workspace builds everything. Source dependencies \
            are built once into a shared cache and reused by every project.",
        after_help = "\
Examples:
  rosup build                             Build (installing missing deps first)
  rosup build --release                   Optimized build
  rosup build -p my_pkg -p my_msgs        Only these packages
  rosup build --locked --no-install       CI: use rosup.lock as is, install nothing"
    )]
    Build {
        /// Build only these packages [default: the package containing the
        /// current directory, else all]
        #[arg(short, long, num_args = 1.., add = complete::packages())]
        packages: Vec<String>,
        /// Build the whole workspace, even from inside a package directory
        #[arg(long, conflicts_with = "packages")]
        workspace: bool,
        /// Also build the workspace packages the selected ones depend on
        #[arg(long)]
        deps: bool,
        /// Extra CMake arguments, added last (takes every following argument
        /// that is not a rosup flag, like colcon)
        #[arg(long, num_args = 1.., allow_hyphen_values = true)]
        cmake_args: Vec<String>,
        /// Extra cargo arguments for Rust packages (takes every following
        /// argument; release profiles already pass --release)
        #[arg(long, num_args = 1.., allow_hyphen_values = true)]
        cargo_args: Vec<String>,
        /// Packages built at the same time [default: `parallel-jobs` in
        /// rosup.toml]
        #[arg(short, long)]
        jobs: Option<usize>,
        /// Compiler jobs within one package [default: `compile-jobs` in
        /// rosup.toml]
        #[arg(long)]
        compile_jobs: Option<usize>,
        /// Skip the dependency step (no install, no fetch); source
        /// dependencies already fetched are still built
        #[arg(long)]
        no_resolve: bool,
        /// Rebuild source dependencies even when a cached build exists
        #[arg(long)]
        rebuild_deps: bool,
        #[command(flatten)]
        install: ResolveArgs,
        #[command(flatten)]
        profile: ProfileArgs,
        #[command(flatten)]
        engine: EngineArgs,
    },
    /// Install missing dependencies, then run tests
    #[command(display_order = 31)]
    Test {
        /// Test only these packages [default: the package containing the
        /// current directory, else all]
        #[arg(short, long, num_args = 1.., add = complete::packages())]
        packages: Vec<String>,
        /// Test the whole workspace, even from inside a package directory
        #[arg(long, conflicts_with = "packages")]
        workspace: bool,
        /// Run failed tests again, up to N times
        #[arg(long, value_name = "N")]
        retest_until_pass: Option<usize>,
        /// Packages tested at the same time [default: `parallel-jobs` in
        /// rosup.toml]
        #[arg(short, long)]
        jobs: Option<usize>,
        /// Skip the dependency step (no install, no fetch)
        #[arg(long)]
        no_resolve: bool,
        #[command(flatten)]
        install: ResolveArgs,
        #[command(flatten)]
        profile: ProfileArgs,
        #[command(flatten)]
        engine: EngineArgs,
    },
    /// Run a node from the build
    #[command(
        display_order = 32,
        after_help = "\
Examples:
  rosup run my_pkg talker
  rosup run my_pkg talker --ros-args -p rate:=10
  rosup run --release my_pkg talker       From the release profile's build"
    )]
    Run {
        #[command(flatten)]
        profile: ProfileArgs,
        /// Package that provides the node
        #[arg(add = complete::packages())]
        package_name: String,
        /// Node executable to run
        #[arg(add = complete::nodes())]
        executable_name: String,
        /// Arguments for the node: everything after the executable name
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Start a launch file from the build
    #[command(display_order = 33)]
    Launch {
        #[command(flatten)]
        profile: ProfileArgs,
        /// Package that provides the launch file
        #[arg(add = complete::packages())]
        package_name: String,
        /// Launch file to start
        #[arg(add = complete::launches())]
        launch_file: String,
        /// Launch arguments: everything after the launch file name
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Print the project's ROS environment, for `eval "$(rosup env)"`
    #[command(display_order = 34)]
    Env {
        /// Shell syntax to print
        #[arg(long, value_enum, default_value = "bash")]
        shell: EnvShell,
        #[command(flatten)]
        profile: ProfileArgs,
    },
    /// Open a shell ($SHELL) with the project's ROS environment
    #[command(display_order = 35)]
    Shell {
        /// Run this command in the environment and exit with its status,
        /// instead of opening an interactive shell
        #[arg(short, long, value_name = "COMMAND")]
        command: Option<String>,
        #[command(flatten)]
        profile: ProfileArgs,
    },
    /// Remove build output
    #[command(display_order = 36)]
    Clean {
        /// Also remove install/
        #[arg(long)]
        all: bool,
        /// Also forget this project's builds of source dependencies (the
        /// shared cache keeps them)
        #[arg(long)]
        deps: bool,
        /// Also remove the links to source dependency checkouts in
        /// .rosup/src/ (needs --deps)
        #[arg(long, requires = "deps")]
        src: bool,
        /// Clean only these packages
        #[arg(short, long, num_args = 1.., add = complete::packages())]
        packages: Vec<String>,
    },
    /// List, install and choose ROS distros
    #[command(
        display_order = 40,
        after_help = "\
Examples:
  rosup distro list                       Distros with their status and what is installed
  rosup distro install jazzy              Install ROS, colcon and rosdep with apt (only what is missing)
  rosup distro install jazzy --archive    Unpack the binary release, no root needed
  rosup distro default jazzy              Use jazzy when `new` / `init` get no distro"
    )]
    Distro {
        #[command(subcommand)]
        action: toolchain::DistroAction,
    },
    /// Show and prune the shared cache of dependency builds
    #[command(display_order = 41)]
    Cache {
        #[command(subcommand)]
        action: CacheAction,
    },
    /// Build Debian packages of your packages with bloom
    #[command(display_order = 42)]
    Package(toolchain::PackageArgs),
    /// Check a release, then publish it with bloom-release
    #[command(display_order = 43)]
    Publish(toolchain::PublishArgs),
    /// List packages, nodes or launch files without building
    #[command(display_order = 50)]
    List {
        #[command(subcommand)]
        what: inspect::ListWhat,
    },
    /// Set up shell tab completion
    #[command(display_order = 51)]
    Completions {
        /// Shell: bash, zsh, fish, elvish or powershell
        shell: clap_complete::Shell,
        /// Write the completion script where the shell loads it from
        #[arg(long, conflicts_with = "print")]
        install: bool,
        /// Print the completion script to stdout
        #[arg(long, conflicts_with = "install")]
        print: bool,
        /// Complete commands and flags only, without asking rosup for
        /// package, node, launch file and profile names
        #[arg(long = "static")]
        static_script: bool,
    },
}

/// `ROSUP_BUILD_ENGINE` (`native` or `colcon`): the engine when neither a
/// flag nor `[build] engine` chooses one, like `ROS_DISTRO` for the distro.
fn engine_from_env() -> Option<rosup_core::config::BuildEngine> {
    use rosup_core::config::BuildEngine;
    match std::env::var("ROSUP_BUILD_ENGINE").ok()?.as_str() {
        "native" => Some(BuildEngine::Native),
        "colcon" => Some(BuildEngine::Colcon),
        other => {
            eprintln!("warning: ignoring ROSUP_BUILD_ENGINE={other:?} (expected native or colcon)");
            None
        }
    }
}

/// Which build engine runs `build` / `test`, and its options.
#[derive(clap::Args, Debug, Clone, Default)]
struct EngineArgs {
    /// Build with rosup's own engine [default, unless `[build] engine =
    /// "colcon"` or ROSUP_BUILD_ENGINE=colcon]
    #[arg(long, conflicts_with = "colcon")]
    native: bool,
    /// Build the whole workspace with colcon instead of rosup's own engine
    #[arg(long)]
    colcon: bool,
    /// After a package fails, carry on: build the packages that do not
    /// depend on it; test every other package
    #[arg(long)]
    continue_on_error: bool,
    /// Install all packages into one install/ prefix instead of
    /// install/<pkg>
    #[arg(long)]
    merge_install: bool,
}

impl EngineArgs {
    fn engine(&self, project: &Project) -> rosup_core::config::BuildEngine {
        use rosup_core::config::BuildEngine;
        if self.native {
            BuildEngine::Native
        } else if self.colcon {
            BuildEngine::Colcon
        } else {
            project
                .config
                .build
                .engine
                .or_else(engine_from_env)
                .unwrap_or_default()
        }
    }

    fn on_error(&self) -> rosup_core::build::executor::OnError {
        use rosup_core::build::executor::OnError;
        if self.continue_on_error {
            OnError::SkipDownstream
        } else {
            OnError::Stop
        }
    }
}

/// Build profile selection (`[profile.<name>]`, see `profile.rs`).
#[derive(clap::Args, Debug, Clone, Default)]
struct ProfileArgs {
    /// Build profile: dev, release, deps, or a `[profile.<name>]` of
    /// rosup.toml [default: dev for build; the last profile built for
    /// test, run and launch]
    #[arg(long, conflicts_with_all = ["release", "debug"], add = complete::profiles())]
    profile: Option<String>,
    /// Optimized build; same as `--profile release`
    #[arg(long, conflicts_with = "debug")]
    release: bool,
    /// Debug build; same as `--profile dev`
    #[arg(long)]
    debug: bool,
}

impl ProfileArgs {
    fn name(&self) -> Option<String> {
        if self.release {
            Some("release".to_owned())
        } else if self.debug {
            Some("dev".to_owned())
        } else {
            self.profile.clone()
        }
    }
}

/// Flags controlling dependency resolution: installing, fetching, checks.
#[derive(clap::Args, Debug, Clone, Copy, Default)]
struct ResolveArgs {
    /// Warn instead of failing when a dependency's version does not meet
    /// a version_gte / version_lt constraint in package.xml
    #[arg(long)]
    ignore_version_constraints: bool,
    /// Install apt/pip packages without asking (needed when there is no
    /// terminal to ask on, as in CI)
    #[arg(short = 'y', long)]
    yes: bool,
    /// Never install apt/pip packages; fail and print the install commands
    /// if any are missing
    #[arg(long)]
    no_install: bool,
    /// Use only what is already downloaded: no index update, no fetch, no
    /// install
    #[arg(long)]
    offline: bool,
    /// Fail if rosup.lock would change instead of updating it (for
    /// reproducible CI builds)
    #[arg(long)]
    locked: bool,
    /// Same as --locked --offline
    #[arg(long)]
    frozen: bool,
    /// Allow versions the rosup package index marks as withdrawn (yanked)
    #[arg(long)]
    allow_yanked: bool,
    /// Allow a release tag that now points to a different commit than
    /// rosup.lock or the rosup package index recorded
    #[arg(long)]
    allow_moved_tag: bool,
}

impl ResolveArgs {
    /// Without a TTY and without `--yes`, an installer prompt cannot be
    /// answered, so installing is refused up front with a clear error.
    fn can_prompt(&self) -> bool {
        use std::io::IsTerminal;
        self.yes || std::io::stdin().is_terminal()
    }

    fn offline(&self) -> bool {
        self.offline || self.frozen
    }

    fn locked(&self) -> bool {
        self.locked || self.frozen
    }

    fn execute_options(&self, shallow: bool) -> ExecuteOptions {
        ExecuteOptions {
            yes: self.yes,
            shallow,
            no_install: self.no_install || !self.can_prompt(),
            offline: self.offline(),
        }
    }
}

/// Add a hint to resolver errors that the user can act on.
fn resolver_error(err: ResolverError, install: &ResolveArgs) -> color_eyre::eyre::Report {
    let hint = match &err {
        ResolverError::InstallRequired { .. } if install.offline() || install.no_install => {
            "hint: run the command(s) above, or drop --no-install / --offline"
        }
        ResolverError::InstallRequired { .. } => {
            "hint: rerun with --yes to install them (no TTY to prompt on), or run the command(s) above"
        }
        ResolverError::OfflineFetchRequired(_) => "hint: run once without --offline to fetch them",
        ResolverError::Unresolved(_) => {
            "hint: rosup resolve --dry-run    # see the full resolution plan\n\
             hint: rosup exclude --pkg <name> # exclude the package that needs them\n\
             hint: rosup ignore <dep>         # skip a dependency you do not need"
        }
        _ => return color_eyre::eyre::eyre!("{err}"),
    };
    color_eyre::eyre::eyre!("{err}\n{hint}")
}

/// What could not be resolved, which packages need it, and what to do.
fn unresolved_error(project: &Project, unresolved: &[String]) -> Result<color_eyre::eyre::Report> {
    let manifests = project
        .manifests()
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let excluded = project
        .excluded_package_names()
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let mut text = "unresolved dependencies:".to_owned();
    let mut left_out: Vec<&str> = Vec::new();
    for dep in unresolved {
        let needed_by: Vec<&str> = manifests
            .iter()
            .filter(|m| m.deps.all().contains(&dep.as_str()))
            .map(|m| m.name.as_str())
            .collect();
        let mut line = format!("\n  {dep}");
        if excluded.contains(dep) {
            left_out.push(dep);
            line.push_str(" (excluded from the workspace)");
        }
        if !needed_by.is_empty() {
            line.push_str(&format!(": needed by {}", needed_by.join(", ")));
        }
        text.push_str(&line);
    }
    if !left_out.is_empty() {
        text.push_str(&format!(
            "\nhint: rosup include --pkg {} # build the excluded package(s) after all",
            left_out.join(" ")
        ));
    }
    text.push_str(
        "\nhint: rosup exclude --pkg <name> # leave out a package that needs them\n\
         hint: rosup ignore <dep>         # skip a dependency you do not need\n\
         hint: rosup source add           # add a repository that provides them",
    );
    Ok(color_eyre::eyre::eyre!("{text}"))
}

#[derive(Subcommand)]
enum SourceAction {
    /// Take dependencies from a repository, tried after the ones already
    /// added and before stock ROS
    #[command(
        long_about = "Take dependencies from a repository, tried after the ones \
            already added and before stock ROS.\n\n\
            When several repositories provide a package, the first one listed \
            wins. Use --packages to limit what a repository may provide, and \
            `[resolve.overrides] <pkg> = { source = \"<name>\" }` in rosup.toml \
            to pin one package to one repository.",
        after_help = "\
Examples:
  rosup source add --name autoware --repos autoware.repos
  rosup source add --name ports --repos https://example.org/ports.repos --packages 'tf2*'
  rosup source add --name my-nav2 --git https://github.com/me/navigation2.git --branch humble
  rosup source add --name private --index https://example.org/index-v4.yaml --distro humble"
    )]
    Add {
        /// .repos file (vcstool format): path relative to the project root,
        /// or http(s):// URL
        #[arg(long, conflicts_with_all = ["git", "index"])]
        repos: Option<String>,
        /// ROS index of another distribution (index-v4.yaml): path or URL
        #[arg(long, conflicts_with_all = ["git", "repos"])]
        index: Option<String>,
        /// Distribution in --index to use [default: the project's distro]
        #[arg(long, requires = "index")]
        distro: Option<String>,
        /// Git repository URL; its packages are found by scanning it
        #[arg(long, conflicts_with_all = ["repos", "index"])]
        git: Option<String>,
        /// Branch to check out (with --git)
        #[arg(long, requires = "git")]
        branch: Option<String>,
        /// Tag to check out (with --git)
        #[arg(long, requires = "git")]
        tag: Option<String>,
        /// Commit to check out (with --git)
        #[arg(long, requires = "git")]
        rev: Option<String>,
        /// Take only these packages from the repository [default: all]; `*`
        /// matches any text; repeat or separate with commas
        #[arg(long, value_delimiter = ',')]
        packages: Vec<String>,
        /// Name for this repository (used by `source remove` and by
        /// `[resolve.overrides]` pins)
        #[arg(long)]
        name: String,
        /// Add a --repos file without fetching and parsing it first
        #[arg(long)]
        no_check: bool,
    },
    /// List the repositories in the order they are tried
    List,
    /// Stop taking dependencies from a repository
    Remove {
        /// Name given to `source add`
        name: String,
    },
}

fn main() -> std::process::ExitCode {
    let Err(e) = try_main() else {
        return std::process::ExitCode::SUCCESS;
    };
    if std::env::var_os("RUST_BACKTRACE").is_some() {
        eprintln!("{e:?}");
    } else if use_color() {
        eprintln!("\x1b[1;31merror\x1b[0m: {e:#}");
    } else {
        eprintln!("error: {e:#}");
    }
    std::process::ExitCode::FAILURE
}

/// Colours on stderr: only on a terminal and without `NO_COLOR`.
fn use_color() -> bool {
    use std::io::IsTerminal;
    std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
}

fn try_main() -> Result<()> {
    // `COMPLETE=<shell> rosup -- <words>`: answer a completion request.
    clap_complete::CompleteEnv::with_factory(Cli::command)
        .var(complete::VAR)
        .complete();
    // Errors are for users: show the message and hints only. The source
    // location and backtrace hint come back with RUST_BACKTRACE set.
    let debug_report = std::env::var_os("RUST_BACKTRACE").is_some();
    let theme = if use_color() {
        color_eyre::config::Theme::dark()
    } else {
        color_eyre::config::Theme::new()
    };
    color_eyre::config::HookBuilder::default()
        .theme(theme)
        .display_location_section(debug_report)
        .display_env_section(debug_report)
        .install()?;

    let cli = Cli::parse();

    // -v shows the output of build commands as it comes.
    rosup_core::build::task::output::set_stream(cli.verbose > 0);
    VERBOSE.store(cli.verbose > 0, std::sync::atomic::Ordering::Relaxed);

    let log_level = match cli.verbose {
        0 => tracing::Level::WARN,
        1 => tracing::Level::INFO,
        2 => tracing::Level::DEBUG,
        _ => tracing::Level::TRACE,
    };
    // Logs go to stderr so stdout carries only command output.
    tracing_subscriber::fmt()
        .with_ansi(use_color())
        .with_max_level(log_level)
        .with_target(false)
        .with_writer(std::io::stderr)
        .init();

    // If --manifest-path is given, change to its parent directory so all
    // commands that call Project::load_from(&cwd) find the right project.
    if let Some(ref manifest) = cli.manifest_path {
        let root = manifest.parent().ok_or_else(|| {
            color_eyre::eyre::eyre!("invalid --manifest-path: {}", manifest.display())
        })?;
        std::env::set_current_dir(root)
            .wrap_err_with(|| format!("failed to change directory to {}", root.display()))?;
    }

    INHERIT_ENV.store(cli.inherit_env, std::sync::atomic::Ordering::Relaxed);

    match cli.command {
        Command::New {
            name,
            ros_distro,
            build_type,
            deps,
            node,
            destination,
        } => cmd_new(name, ros_distro, build_type, deps, node, destination),
        Command::Init {
            workspace,
            lock,
            ros_distro,
            force,
        } => cmd_init(workspace, lock, ros_distro, force),
        Command::Sync {
            dry_run,
            check,
            lock,
        } => cmd_sync(dry_run, check, lock),
        Command::Add {
            dep_name,
            package,
            build,
            exec,
            test,
            dev,
        } => cmd_add(dep_name, package, build, exec, test, dev),
        Command::Remove { dep_name, package } => cmd_remove(dep_name, package),
        Command::Exclude {
            patterns,
            pkg,
            list,
        } => cmd_exclude(patterns, pkg, list),
        Command::Include { patterns, pkg } => cmd_include(patterns, pkg),
        Command::Ignore { deps, list } => cmd_ignore(deps, list),
        Command::Unignore { deps } => cmd_unignore(deps),
        Command::Source { action } => cmd_source(action),
        Command::Resolve {
            dry_run,
            source_only,
            refresh,
            install,
            shallow,
            update,
            check,
        } => {
            let update = match update {
                None => lockfile::Update::None,
                Some(deps) if deps.is_empty() => lockfile::Update::All,
                Some(deps) => lockfile::Update::Only(deps),
            };
            cmd_resolve(
                dry_run,
                check,
                ResolveOpts {
                    scope: None,
                    source_only,
                    refresh,
                    shallow,
                    update,
                },
                install,
            )
        }
        Command::Build {
            packages,
            workspace,
            deps,
            cmake_args,
            cargo_args,
            jobs,
            compile_jobs,
            no_resolve,
            rebuild_deps,
            install,
            profile,
            engine,
        } => cmd_build(
            inspect::package_scope(packages, workspace)?,
            deps,
            profile::Selection {
                profile: profile.name(),
                cmake_args,
                cargo_args,
                jobs,
                compile_jobs,
            },
            no_resolve,
            rebuild_deps,
            install,
            engine,
        ),
        Command::Test {
            packages,
            workspace,
            retest_until_pass,
            jobs,
            no_resolve,
            install,
            profile,
            engine,
        } => cmd_test(
            inspect::package_scope(packages, workspace)?,
            retest_until_pass,
            jobs,
            no_resolve,
            install,
            profile,
            engine,
        ),
        Command::Clean {
            all,
            deps,
            src,
            packages,
        } => cmd_clean(all, deps, src, packages),
        Command::Clone {
            package_name,
            distro,
            destination,
        } => cmd_clone(package_name, distro, destination),
        Command::Search {
            query,
            distro,
            limit,
        } => cmd_search(query, distro, limit),
        Command::Audit { offline } => cmd_audit(offline),
        Command::Completions {
            shell,
            install,
            print,
            static_script,
        } => cmd_completions(shell, install, print, static_script),
        Command::Tree(args) => inspect::cmd_tree(args),
        Command::Check { launch } => inspect::cmd_check(launch),
        Command::List { what } => inspect::cmd_list(what),
        Command::Run {
            profile,
            package_name,
            executable_name,
            args,
        } => cmd_run(profile, package_name, executable_name, args),
        Command::Launch {
            profile,
            package_name,
            launch_file,
            args,
        } => cmd_launch(profile, package_name, launch_file, args),
        Command::Env { shell, profile } => cmd_env(shell, profile),
        Command::Shell { command, profile } => cmd_shell(command, profile),
        Command::Cache { action } => cmd_cache(action),
        Command::Distro { action } => toolchain::cmd_distro(action),
        Command::Publish(args) => toolchain::cmd_publish(args),
        Command::Package(args) => toolchain::cmd_package(args),
    }
}

// ── completions ───────────────────────────────────────────────────────────────

fn cmd_completions(
    shell: clap_complete::Shell,
    install: bool,
    print: bool,
    static_script: bool,
) -> Result<()> {
    use clap_complete::Shell::*;

    let script = || {
        let dynamic = (!static_script)
            .then(|| complete::registration(shell))
            .flatten();
        dynamic.unwrap_or_else(|| {
            let mut buf = Vec::new();
            clap_complete::generate(shell, &mut Cli::command(), "rosup", &mut buf);
            buf
        })
    };

    if print {
        use std::io::Write;
        std::io::stdout().write_all(&script())?;
        return Ok(());
    }

    if install {
        let buf = script();

        let home = std::env::var("HOME")
            .map(std::path::PathBuf::from)
            .wrap_err("$HOME is not set")?;

        let dest = match shell {
            Bash => home.join(".local/share/bash-completion/completions/rosup"),
            Zsh => home.join(".zfunc/_rosup"),
            Fish => home.join(".config/fish/completions/rosup.fish"),
            _ => {
                color_eyre::eyre::bail!(
                    "--install is not supported for {shell}; use --print and redirect manually"
                );
            }
        };

        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent)
                .wrap_err_with(|| format!("failed to create {}", parent.display()))?;
        }
        std::fs::write(&dest, &buf)
            .wrap_err_with(|| format!("failed to write {}", dest.display()))?;

        println!("Wrote completions to {}", dest.display());
        if !static_script {
            println!("Re-run this command after upgrading rosup.");
        }

        // Print any remaining activation steps.
        match shell {
            Zsh => {
                println!();
                println!("Make sure your ~/.zshrc contains (before compinit):");
                println!("  fpath=(~/.zfunc $fpath)");
                println!("  autoload -Uz compinit && compinit");
            }
            Bash => {
                println!();
                println!("Completions will be loaded automatically in new shells.");
                println!("To activate now:  source {}", dest.display());
            }
            _ => {}
        }

        return Ok(());
    }

    // Default: print installation instructions.
    let instructions = match shell {
        Bash => {
            "\
Install completions automatically:
  rosup completions bash --install

Or manually:
  rosup completions bash --print > ~/.local/share/bash-completion/completions/rosup

To source directly in ~/.bashrc:
  source <(rosup completions bash --print)"
        }
        Zsh => {
            "\
Install completions automatically:
  rosup completions zsh --install

Or manually:
  rosup completions zsh --print > ~/.zfunc/_rosup

Make sure your ~/.zshrc contains (before compinit):
  fpath=(~/.zfunc $fpath)
  autoload -Uz compinit && compinit"
        }
        Fish => {
            "\
Install completions automatically:
  rosup completions fish --install

Or manually:
  rosup completions fish --print > ~/.config/fish/completions/rosup.fish"
        }
        Elvish => {
            "\
Generate and save completions:
  rosup completions elvish --print > ~/.config/elvish/lib/completions/rosup.elv

Then add to ~/.config/elvish/rc.elv:
  use completions/rosup"
        }
        PowerShell => {
            "\
Add to your PowerShell profile ($PROFILE):
  rosup completions powershell --print >> $PROFILE"
        }
        _ => "Unknown shell; use --print to output raw completions.",
    };
    println!("{instructions}");
    Ok(())
}

// ── environment ───────────────────────────────────────────────────────────────

/// `--inherit-env`, set once in `main`.
static INHERIT_ENV: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// `-v` was given.
pub(crate) static VERBOSE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Which layers of the project environment a command needs
/// (`docs/dev/design/build-environment.md`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum EnvLayers {
    /// Base distro, overlays, and `.rosup/install` (resolve, build).
    Deps,
    /// Also the workspace install of the given profile selection (test,
    /// run, launch, env, shell).
    Workspace(Option<String>),
}

/// The workspace install tree a command uses: `install/<profile>` with
/// profile directories (explicit profile, else the last one built, else
/// the default), otherwise `install/`.
fn workspace_install_dir(project: &Project, explicit: Option<&str>) -> Result<std::path::PathBuf> {
    let install = project.root.join("install");
    if project.config.build.profile_dirs != Some(true) {
        return Ok(install);
    }
    let name = match explicit {
        Some(name) => name.to_owned(),
        None => profile::current_profile(&project.root)
            .or_else(|| profile::selected_name(&project.config, None))
            .unwrap_or_else(|| profile::DEFAULT_PROFILE.to_owned()),
    };
    Ok(install.join(name))
}

/// The project's layered ROS environment.
pub(crate) fn project_env(project: &Project, layers: EnvLayers) -> Result<ros_env::RosEnv> {
    let store = ProjectStore::open(&project.root);
    let resolve = &project.config.resolve;
    let req = ros_env::EnvRequest {
        distro: resolve.ros_distro.clone(),
        distro_prefix: resolve.distro_prefix.clone(),
        overlays: resolve.overlays.clone(),
        dep_prefixes: rosup_core::cache::DepLayer::load(&store.root).prefixes,
        workspace_install: match &layers {
            EnvLayers::Deps => None,
            EnvLayers::Workspace(p) => Some(workspace_install_dir(project, p.as_deref())?),
        },
        inherit: INHERIT_ENV.load(std::sync::atomic::Ordering::Relaxed),
        cache_dir: rosup_core::resolver::store::GlobalStore::root_dir()
            .ok()
            .map(|root| root.join("env")),
    };
    toolchain::warn_if_eol(project);
    let env = ros_env::build(&req, &ros_env::process_env())
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    if let Some(base) = &env.base {
        let overlays = &project.config.resolve.overlays;
        if overlays.is_empty() {
            tracing::info!("ROS environment: {}", base.display());
        } else {
            tracing::info!(
                "ROS environment: {}, overlays: {}",
                base.display(),
                overlays
                    .iter()
                    .map(|o| o.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
    }
    for hook in &env.shell_only_hooks {
        tracing::debug!("shell-only hook not applied: {}", hook.display());
    }
    Ok(env)
}

/// Build the environment of the project in the current directory and apply
/// it to this process, so every subprocess (colcon, rosdep, ros2, ...)
/// inherits it. Returns the environment; empty when there is no project.
fn activate_env(layers: EnvLayers) -> Result<HashMap<String, String>> {
    let Ok(cwd) = std::env::current_dir() else {
        return Ok(HashMap::new());
    };
    let Ok(project) = Project::load_from(&cwd) else {
        return Ok(HashMap::new());
    };
    let env = project_env(&project, layers)?.env;
    apply_to_process(&env);
    Ok(env.into_iter().collect())
}

fn apply_to_process(env: &ros_env::Env) {
    for (key, _) in ros_env::process_env() {
        if !env.contains_key(&key) {
            // Safety: single-threaded at this point, no concurrent env reads.
            unsafe { std::env::remove_var(&key) };
        }
    }
    for (key, val) in env {
        if std::env::var(key).ok().as_ref() != Some(val) {
            // Safety: as above.
            unsafe { std::env::set_var(key, val) };
        }
    }
}

/// `rosup env`: print the changes the project environment makes to the
/// current one.
fn cmd_env(shell: EnvShell, profile: ProfileArgs) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    let current = ros_env::process_env();
    let env = project_env(&project, EnvLayers::Workspace(profile.name()))?.env;
    print!("{}", env_script(shell, &current, &env));
    Ok(())
}

/// Shell commands turning `current` into `target`.
fn env_script(shell: EnvShell, current: &ros_env::Env, target: &ros_env::Env) -> String {
    let quote = |v: &str| format!("'{}'", v.replace('\'', "'\\''"));
    let mut out = String::new();
    for key in current.keys().filter(|k| !target.contains_key(*k)) {
        match shell {
            EnvShell::Fish => out.push_str(&format!("set -e {key};\n")),
            EnvShell::Bash | EnvShell::Zsh => out.push_str(&format!("unset {key};\n")),
        }
    }
    for (key, val) in target.iter().filter(|(k, v)| current.get(*k) != Some(*v)) {
        match shell {
            // fish keeps PATH-like variables as lists.
            EnvShell::Fish if key.ends_with("PATH") => {
                let items: Vec<String> = val.split(':').map(quote).collect();
                out.push_str(&format!("set -gx {key} {};\n", items.join(" ")));
            }
            EnvShell::Fish => out.push_str(&format!("set -gx {key} {};\n", quote(val))),
            EnvShell::Bash | EnvShell::Zsh => {
                out.push_str(&format!("export {key}={};\n", quote(val)));
            }
        }
    }
    out
}

/// `rosup cache`: the shared artifact cache of built dependencies.
fn cmd_cache(action: CacheAction) -> Result<()> {
    use rosup_core::cache::ArtifactCache;
    let root = GlobalStore::root_dir().map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let cache = ArtifactCache::new(&root);
    let human = |bytes: u64| -> String {
        let mut v = bytes as f64;
        for unit in ["B", "KiB", "MiB", "GiB"] {
            if v < 1024.0 {
                return format!("{v:.1} {unit}");
            }
            v /= 1024.0;
        }
        format!("{v:.1} TiB")
    };
    let age = |t: Option<std::time::SystemTime>| -> String {
        match t.and_then(|t| t.elapsed().ok()) {
            Some(d) => format!("{}d ago", d.as_secs() / 86_400),
            None => "incomplete".to_owned(),
        }
    };
    match action {
        CacheAction::List => {
            let entries = cache.list();
            if entries.is_empty() {
                println!("No cached dependency builds in {}", cache.root.display());
            }
            let mut total = 0;
            for e in &entries {
                total += e.size;
                println!(
                    "{:<8} {:<32} {:<16} {:>10}  {}",
                    e.distro,
                    e.package,
                    e.hash,
                    human(e.size),
                    age(e.last_used)
                );
            }
            if !entries.is_empty() {
                println!("{} build(s), {}", entries.len(), human(total));
            }
        }
        CacheAction::Gc {
            older_than,
            sources,
        } => {
            let age = std::time::Duration::from_secs(older_than * 86_400);
            let removed = cache.gc(age).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
            let freed: u64 = removed.iter().map(|e| e.size).sum();
            println!("Removed {} build(s), freed {}", removed.len(), human(freed));
            if sources {
                let gc = GlobalStore::at(&root)
                    .gc_sources(age)
                    .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
                for c in &gc.checkouts {
                    println!("  removed checkout {c}");
                }
                println!(
                    "Removed {} checkout(s) and {} clone(s), freed {}",
                    gc.checkouts.len(),
                    gc.clones.len(),
                    human(gc.freed)
                );
            }
        }
        CacheAction::Clean => {
            cache.clean().map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
            println!("Removed {}", cache.root.display());
        }
    }
    Ok(())
}

/// `rosup shell`: run `$SHELL` in the project environment.
fn cmd_shell(command: Option<String>, profile: ProfileArgs) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    if command.is_none() && std::env::var_os("ROSUP_SHELL").is_some() {
        tracing::warn!("already inside a rosup shell; starting a nested one");
    }
    let env = project_env(&project, EnvLayers::Workspace(profile.name()))?.env;
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/bash".to_owned());
    let mut cmd = std::process::Command::new(&shell);
    match &command {
        Some(command) => {
            cmd.arg("-c").arg(command);
        }
        None => eprintln!(
            "Entering the ROS {} environment of {} (exit to leave)",
            env.get("ROS_DISTRO").map_or("", String::as_str),
            project.root.display()
        ),
    }
    let status = cmd
        .env_clear()
        .envs(&env)
        .env("ROSUP_SHELL", &project.root)
        .status()
        .wrap_err_with(|| format!("failed to start {shell}"))?;
    if !status.success() {
        std::process::exit(runner::exit_code(status));
    }
    Ok(())
}

// ── new ───────────────────────────────────────────────────────────────────────

fn prompt_ros_distro() -> Result<String> {
    use std::io::{IsTerminal, Write};
    if std::io::stdin().is_terminal() {
        print!("ROS distro (e.g. humble, jazzy): ");
        std::io::stdout()
            .flush()
            .wrap_err("failed to flush stdout")?;
    }
    let mut input = String::new();
    std::io::stdin()
        .read_line(&mut input)
        .wrap_err("failed to read input")?;
    let distro = input.trim().to_owned();
    if distro.is_empty() {
        color_eyre::eyre::bail!(
            "no ROS distro given\nhint: pass --ros-distro <name>, set ROS_DISTRO, \
             or choose a default with `rosup distro default <name>`"
        );
    }
    Ok(distro)
}

fn prompt_build_type() -> Result<BuildType> {
    use std::io::Write;
    println!("Select build type:");
    println!("  1) ament_cmake   (C++ / CMake)");
    println!("  2) ament_python  (pure Python)");
    print!("Build type [1]: ");
    std::io::stdout()
        .flush()
        .wrap_err("failed to flush stdout")?;
    let mut input = String::new();
    std::io::stdin()
        .read_line(&mut input)
        .wrap_err("failed to read input")?;
    match input.trim() {
        "" | "1" | "ament_cmake" => Ok(BuildType::AmentCmake),
        "2" | "ament_python" => Ok(BuildType::AmentPython),
        other => {
            color_eyre::eyre::bail!(
                "unknown build type `{other}`; expected 1, 2, ament_cmake, or ament_python"
            );
        }
    }
}

fn cmd_new(
    name: String,
    ros_distro: Option<String>,
    build_type: Option<BuildType>,
    deps: Vec<String>,
    node: Option<String>,
    destination: Option<std::path::PathBuf>,
) -> Result<()> {
    let ros_distro = match ros_distro {
        Some(d) => d,
        None => match rosup_core::distro::default_distro() {
            Some(d) => d,
            None => prompt_ros_distro()?,
        },
    };
    let build_type = match build_type {
        Some(bt) => bt,
        None => prompt_build_type()?,
    };
    let destination = match destination {
        Some(d) => d,
        None => std::env::current_dir().wrap_err("failed to get current directory")?,
    };
    let opts = NewOptions {
        name: &name,
        ros_distro: &ros_distro,
        build_type,
        deps: &deps,
        node_name: node.as_deref(),
        destination: &destination,
    };
    let pkg_dir = new::scaffold(&opts).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    println!(
        "Created {} package `{name}` at {}",
        build_type,
        pkg_dir.display()
    );
    Ok(())
}

// ── init ──────────────────────────────────────────────────────────────────────

fn cmd_init(
    force_workspace: bool,
    lock: bool,
    ros_distro: Option<String>,
    force: bool,
) -> Result<()> {
    if lock && !force_workspace {
        eprintln!("warning: --lock has no effect without --workspace");
    }
    // Check existence before prompting so users don't type a distro for nothing.
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    if cwd.join("rosup.toml").exists() && !force {
        color_eyre::eyre::bail!(
            "rosup.toml already exists at {}\nhint: pass --force to overwrite it",
            cwd.join("rosup.toml").display()
        );
    }
    if !force_workspace && !cwd.join("package.xml").exists() {
        let hint = if init::colcon_scan(&cwd, &[]).is_ok_and(|m| !m.is_empty()) {
            "this directory contains packages: run `rosup init --workspace`"
        } else {
            "run it in a package's directory, or `rosup init --workspace` at the root of a workspace"
        };
        color_eyre::eyre::bail!("no package.xml found in {}\nhint: {hint}", cwd.display());
    }
    let ros_distro = match ros_distro {
        Some(d) => Some(d),
        None => match std::env::var("ROS_DISTRO") {
            Ok(d) if !d.is_empty() => Some(d),
            _ => match rosup_core::distro::default_distro() {
                Some(d) => Some(d),
                None => Some(prompt_ros_distro()?),
            },
        },
    };
    let result = init::init(&cwd, force_workspace, lock, ros_distro.as_deref(), force)?;
    let mode_label = match result.mode {
        InitMode::Package => "package",
        InitMode::Workspace => "workspace (auto-discovery)",
        InitMode::WorkspaceLocked => "workspace (locked member list)",
    };
    println!(
        "Initialized {} manifest at {}",
        mode_label,
        result.rosup_toml_path.display()
    );
    if !result.base_paths.is_empty() {
        println!(
            "Packages are searched only under {} (base-paths in rosup.toml); \
             the project root holds other package trees outside it.",
            result.base_paths.join(", ")
        );
    }
    if result.gitignore_updated {
        println!("Updated .gitignore");
    }
    if result.profile_dirs {
        println!(
            "Builds go to build/<profile>/ and install/<profile>/ (profile-dirs in rosup.toml); \
             install/setup.bash points to the last built profile. \
             Set profile-dirs = false for colcon's flat layout."
        );
    }
    Ok(())
}

// ── sync ──────────────────────────────────────────────────────────────────────

fn cmd_sync(dry_run: bool, check: bool, lock: bool) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    let ws = project
        .config
        .workspace
        .as_ref()
        .ok_or_else(|| color_eyre::eyre::eyre!("`rosup sync` works on workspaces, and this project is a single package\nhint: run `rosup init --workspace --force` to turn it into a workspace"))?;

    // If auto-discovery and no --lock, nothing to do.
    if ws.members.is_none() && !lock {
        println!(
            "Workspace is in auto-discovery mode. Use --lock to write an explicit member list."
        );
        return Ok(());
    }

    let current: Vec<String> = project
        .scan(true)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    let existing: Vec<String> = ws.members.clone().unwrap_or_default();

    let added: Vec<&str> = current
        .iter()
        .filter(|m| !existing.contains(m))
        .map(String::as_str)
        .collect();
    let removed: Vec<&str> = existing
        .iter()
        .filter(|m| !current.contains(m))
        .map(String::as_str)
        .collect();

    if check {
        if added.is_empty() && removed.is_empty() {
            println!("Member list is up to date.");
            return Ok(());
        }
        for m in &added {
            println!("+ {m}");
        }
        for m in &removed {
            println!("- {m}");
        }
        color_eyre::eyre::bail!(
            "the package list in rosup.toml is out of date\nhint: run `rosup sync` to update it"
        );
    }

    if dry_run {
        if added.is_empty() && removed.is_empty() {
            println!("Member list is up to date.");
        } else {
            for m in &added {
                println!("+ {m}");
            }
            for m in &removed {
                println!("- {m}");
            }
        }
        return Ok(());
    }

    if added.is_empty() && removed.is_empty() && !lock {
        println!("Member list is already up to date.");
        return Ok(());
    }

    // Write the updated member list back.
    let toml_path = project.root.join("rosup.toml");
    let toml_text = std::fs::read_to_string(&toml_path).wrap_err("failed to read rosup.toml")?;
    let patched = init::patch_members(&toml_text, Some(&current));
    std::fs::write(&toml_path, &patched).wrap_err("failed to write rosup.toml")?;
    println!("Updated {} member(s) in rosup.toml.", current.len());
    Ok(())
}

// ── exclude / include ─────────────────────────────────────────────────────────

/// Resolve a --pkg name to its relative directory path within the workspace.
fn resolve_pkg_to_path(project: &Project, pkg_name: &str) -> Result<String> {
    let root = &project.root;
    let all_members = project
        .scan(false)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    for rel in &all_members {
        let pkg_xml = root.join(rel).join("package.xml");
        if pkg_xml.exists()
            && let Ok(manifest) = rosup_core::package_xml::parse_file(&pkg_xml)
            && manifest.name == pkg_name
        {
            return Ok(rel.clone());
        }
    }
    color_eyre::eyre::bail!(
        "package `{pkg_name}` not found in the workspace\n\
         hint: only workspace packages can be excluded; to skip an external \
         dependency, use `rosup ignore {pkg_name}`"
    );
}

/// Expand a CLI pattern (may contain `*` in the last path segment) to
/// concrete directory paths. `**` is not supported.
fn expand_exclude_pattern(root: &std::path::Path, pattern: &str) -> Result<Vec<String>> {
    if !pattern.contains('*') {
        return Ok(vec![pattern.to_owned()]);
    }
    if pattern.contains("**") {
        color_eyre::eyre::bail!(
            "`**` glob is not supported in exclude patterns.\n\
             Use `*` in the last path segment (e.g. `src/isaac_*`),\n\
             or exclude directories individually."
        );
    }
    // Use glob to expand, then return relative paths that are directories.
    let abs_pattern = root.join(pattern).display().to_string();
    let mut paths = Vec::new();
    for entry in glob::glob(&abs_pattern).wrap_err("invalid glob pattern")? {
        let entry = entry.wrap_err("glob error")?;
        if entry.is_dir() {
            let rel = entry
                .strip_prefix(root)
                .unwrap_or(&entry)
                .display()
                .to_string();
            // Skip hidden directories.
            if rel.starts_with('.') || rel.contains("/.") {
                continue;
            }
            paths.push(rel);
        }
    }
    if paths.is_empty() {
        color_eyre::eyre::bail!("pattern `{pattern}` matched no directories");
    }
    Ok(paths)
}

/// Normalize the exclude list: remove entries that are redundant because
/// a broader entry already covers them. This handles manually edited
/// rosup.toml files where the user wrote overlapping entries.
fn normalize_excludes(excludes: &mut Vec<String>) {
    excludes.sort();
    let mut i = 0;
    while i < excludes.len() {
        let mut j = i + 1;
        while j < excludes.len() {
            if excludes[j].starts_with(&format!("{}/", excludes[i])) {
                excludes.remove(j);
            } else {
                j += 1;
            }
        }
        i += 1;
    }
}

/// Add paths to the exclude set, maintaining the prefix invariant:
/// no entry is a prefix of another.
fn exclude_add(excludes: &mut Vec<String>, new_paths: &[String]) {
    normalize_excludes(excludes);
    for path in new_paths {
        // If already covered by an existing broader entry, skip.
        if excludes
            .iter()
            .any(|ex| path == ex || path.starts_with(&format!("{ex}/")))
        {
            continue;
        }
        // Remove existing entries that the new path subsumes.
        excludes.retain(|ex| !ex.starts_with(&format!("{path}/")));
        excludes.push(path.clone());
    }
    excludes.sort();
}

/// Remove a path from the exclude set. If the path is covered by a broader
/// entry, split that entry into sibling packages.
fn exclude_remove(
    excludes: &mut Vec<String>,
    target: &str,
    workspace_root: &std::path::Path,
) -> Result<()> {
    normalize_excludes(excludes);

    // Exact match: just remove.
    if let Some(pos) = excludes.iter().position(|e| e == target) {
        excludes.remove(pos);
        return Ok(());
    }

    // Find the covering entry (a prefix of the target).
    let covering = excludes
        .iter()
        .position(|ex| target.starts_with(&format!("{ex}/")));

    let Some(covering_idx) = covering else {
        color_eyre::eyre::bail!("`{target}` is not excluded (no matching entry in exclude list)");
    };

    let covering_path = excludes.remove(covering_idx);

    // Scan the covering directory for all packages, re-add all except target.
    let covering_dir = workspace_root.join(&covering_path);
    let siblings =
        init::colcon_scan(&covering_dir, &[]).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    for sibling_rel in &siblings {
        let full_rel = format!("{covering_path}/{sibling_rel}");
        if full_rel != target {
            excludes.push(full_rel);
        }
    }
    excludes.sort();
    Ok(())
}

fn cmd_exclude(patterns: Vec<String>, pkg: Vec<String>, list: bool) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let ws = project.config.workspace.as_ref().ok_or_else(|| {
        color_eyre::eyre::eyre!(
            "`rosup exclude` works on workspaces, and this project is a single package"
        )
    })?;

    if list || (patterns.is_empty() && pkg.is_empty()) {
        if ws.exclude.is_empty() {
            println!("No exclude patterns configured.");
        } else {
            for pat in &ws.exclude {
                println!("{pat}");
            }
        }
        return Ok(());
    }

    // Resolve to concrete paths.
    let mut new_paths = Vec::new();
    for pkg_name in &pkg {
        new_paths.push(resolve_pkg_to_path(&project, pkg_name)?);
    }
    for pat in patterns {
        // Guard: if the pattern has no '/' it's likely a package name, not a path.
        if !pat.contains('/') {
            let all_members = project
                .scan(false)
                .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
            for rel in &all_members {
                let pkg_xml = project.root.join(rel).join("package.xml");
                if pkg_xml.exists()
                    && let Ok(manifest) = rosup_core::package_xml::parse_file(&pkg_xml)
                    && manifest.name == pat
                {
                    eprintln!(
                        "warning: `{pat}` looks like a package name, not a directory path.\n\
                         hint: rosup exclude --pkg {pat}\n\
                         hint: edit rosup.toml to fix the exclude list"
                    );
                    break;
                }
            }
        }
        new_paths.extend(expand_exclude_pattern(&project.root, &pat)?);
    }

    let mut excludes = ws.exclude.clone();
    let before_len = excludes.len();
    exclude_add(&mut excludes, &new_paths);

    if excludes.len() == before_len && excludes == ws.exclude {
        println!("Already excluded.");
        return Ok(());
    }

    let before: Vec<String> = project
        .members()
        .map(|m| m.into_iter().map(|m| m.name).collect())
        .unwrap_or_default();
    let toml_path = project.root.join("rosup.toml");
    let toml_text = std::fs::read_to_string(&toml_path).wrap_err("failed to read rosup.toml")?;
    let patched = init::patch_exclude(&toml_text, &excludes);
    std::fs::write(&toml_path, &patched).wrap_err("failed to write rosup.toml")?;
    for p in &new_paths {
        println!("Excluded {p}");
    }
    warn_excluded_dependents(&project.root, &before);
    Ok(())
}

/// Members that still depend on a package just excluded: rosup now
/// resolves it outside the workspace for them (apt or source), which may
/// bring back what the exclude meant to drop (TurtleBot3's metapackage and
/// its gazebo packages, real-world check B5).
fn warn_excluded_dependents(root: &std::path::Path, before: &[String]) {
    let Ok(project) = Project::load_at(root) else {
        return;
    };
    let Ok(after) = project.members() else {
        return;
    };
    let kept: std::collections::HashSet<&str> = after.iter().map(|m| m.name.as_str()).collect();
    let removed: std::collections::HashSet<&str> = before
        .iter()
        .map(String::as_str)
        .filter(|n| !kept.contains(n))
        .collect();
    for m in &after {
        let mut needs: Vec<&str> = m
            .deps
            .all()
            .into_iter()
            .filter(|d| removed.contains(d))
            .collect();
        if needs.is_empty() {
            continue;
        }
        needs.sort();
        eprintln!(
            "warning: {} still depends on {}: it will now be resolved outside the workspace \
             (apt or source). Exclude {} too, or `rosup ignore {}` to drop the dependency",
            m.name,
            needs.join(", "),
            m.name,
            needs.join(" ")
        );
    }
}

fn cmd_include(patterns: Vec<String>, pkg: Vec<String>) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let ws = project.config.workspace.as_ref().ok_or_else(|| {
        color_eyre::eyre::eyre!(
            "`rosup include` works on workspaces, and this project is a single package"
        )
    })?;

    if patterns.is_empty() && pkg.is_empty() {
        color_eyre::eyre::bail!(
            "nothing to include\nhint: pass a path or --pkg <name>; `rosup exclude --list` shows what is excluded"
        );
    }

    let mut targets = patterns;
    for pkg_name in &pkg {
        targets.push(resolve_pkg_to_path(&project, pkg_name)?);
    }

    let mut excludes = ws.exclude.clone();
    for target in &targets {
        exclude_remove(&mut excludes, target, &project.root)?;
    }

    let toml_path = project.root.join("rosup.toml");
    let toml_text = std::fs::read_to_string(&toml_path).wrap_err("failed to read rosup.toml")?;
    let patched = init::patch_exclude(&toml_text, &excludes);
    std::fs::write(&toml_path, &patched).wrap_err("failed to write rosup.toml")?;
    for target in &targets {
        println!("Included {target}");
    }
    Ok(())
}

// ── ignore / unignore ─────────────────────────────────────────────────────────

fn patch_ignore_deps(toml_text: &str, deps: &[String]) -> String {
    let mut doc = toml_text
        .parse::<toml_edit::DocumentMut>()
        .expect("rosup.toml should be valid TOML");

    let resolve = doc
        .entry("resolve")
        .or_insert(toml_edit::Item::Table(toml_edit::Table::new()))
        .as_table_like_mut()
        .expect("[resolve] must be a table");

    if deps.is_empty() {
        resolve.remove("ignore-deps");
    } else {
        resolve.insert("ignore-deps", toml_edit::value(init::string_array(deps)));
    }

    doc.to_string()
}

fn cmd_ignore(deps: Vec<String>, list: bool) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    let current = &project.config.resolve.ignore_deps;

    if list || deps.is_empty() {
        if current.is_empty() {
            println!("No ignored dependencies.");
        } else {
            for d in current {
                println!("{d}");
            }
        }
        return Ok(());
    }

    let mut new_deps = current.clone();
    for dep in deps {
        if new_deps.contains(&dep) {
            println!("Already ignored: {dep}");
        } else {
            println!("Ignoring dependency: {dep}");
            new_deps.push(dep);
        }
    }
    if new_deps.len() == current.len() {
        return Ok(());
    }
    new_deps.sort();

    let toml_path = project.root.join("rosup.toml");
    let toml_text = std::fs::read_to_string(&toml_path).wrap_err("failed to read rosup.toml")?;
    let patched = patch_ignore_deps(&toml_text, &new_deps);
    std::fs::write(&toml_path, &patched).wrap_err("failed to write rosup.toml")?;
    Ok(())
}

fn cmd_unignore(deps: Vec<String>) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    let mut new_deps = project.config.resolve.ignore_deps.clone();
    if let Some(dep) = deps.iter().find(|d| !new_deps.contains(d)) {
        color_eyre::eyre::bail!(
            "dependency `{dep}` is not ignored\nhint: `rosup ignore --list` shows the ignored dependencies"
        );
    }
    new_deps.retain(|d| !deps.contains(d));

    let toml_path = project.root.join("rosup.toml");
    let toml_text = std::fs::read_to_string(&toml_path).wrap_err("failed to read rosup.toml")?;
    let patched = patch_ignore_deps(&toml_text, &new_deps);
    std::fs::write(&toml_path, &patched).wrap_err("failed to write rosup.toml")?;
    println!("No longer ignoring: {}", deps.join(", "));
    Ok(())
}

// ── source ────────────────────────────────────────────────────────────────────

fn cmd_source(action: SourceAction) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let toml_path = project.root.join("rosup.toml");
    let toml_text = std::fs::read_to_string(&toml_path).wrap_err("failed to read rosup.toml")?;

    match action {
        SourceAction::List => {
            if project.config.resolve.sources.is_empty() {
                println!("No sources registered.");
            } else {
                for src in &project.config.resolve.sources {
                    let scope = if src.packages.is_empty() {
                        String::new()
                    } else {
                        format!(" (packages: {})", src.packages.join(", "))
                    };
                    if let Some(repos) = &src.repos {
                        println!("{}: repos = {repos}{scope}", src.name);
                    } else if let Some(index) = &src.index {
                        let distro = src
                            .distro
                            .as_deref()
                            .map(|d| format!(" ({d})"))
                            .unwrap_or_default();
                        println!("{}: index = {index}{distro}{scope}", src.name);
                    } else if let Some(git) = &src.git {
                        let ver = src
                            .rev
                            .as_deref()
                            .or(src.tag.as_deref())
                            .or(src.branch.as_deref())
                            .unwrap_or("HEAD");
                        println!("{}: git = {git} @ {ver}{scope}", src.name);
                    }
                }
                println!(
                    "{}: stock ROS (ament environment, rosdep, rosdistro), tried last",
                    rosup_core::config::STOCK_REPOSITORY
                );
            }
        }
        SourceAction::Add {
            repos,
            index,
            distro,
            git,
            branch,
            tag,
            rev,
            packages,
            name,
            no_check,
        } => {
            if name == rosup_core::config::STOCK_REPOSITORY {
                color_eyre::eyre::bail!(
                    "source name `{name}` is reserved for stock ROS; choose another"
                );
            }
            if project
                .config
                .resolve
                .sources
                .iter()
                .any(|s| s.name == name)
            {
                color_eyre::eyre::bail!(
                    "a source named `{name}` already exists\nhint: choose another --name, or run `rosup source remove {name}` first"
                );
            }
            if repos.is_none() && index.is_none() && git.is_none() {
                color_eyre::eyre::bail!(
                    "say where the packages come from: pass one of --repos, --index or --git"
                );
            }

            // A wrong URL is easy to give (Autoware moved its .repos file
            // between releases): refuse it now, not on the next command.
            if let Some(location) = repos.as_deref().filter(|_| !no_check) {
                let global = GlobalStore::open().map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
                if let Err(e) = rosup_core::resolver::sources::check_repos_location(
                    &name,
                    location,
                    &project.root,
                    &global.cache,
                ) {
                    color_eyre::eyre::bail!(
                        "{e}\nhint: check the location, or pass --no-check to add it anyway"
                    );
                }
            }

            let mut doc = toml_text
                .parse::<toml_edit::DocumentMut>()
                .expect("rosup.toml should be valid TOML");
            let resolve = doc
                .entry("resolve")
                .or_insert(toml_edit::Item::Table(toml_edit::Table::new()))
                .as_table_like_mut()
                .expect("[resolve] must be a table");

            let mut table = toml_edit::Table::new();
            table.insert("name", toml_edit::value(name.clone()));
            for (key, value) in [
                ("repos", &repos),
                ("index", &index),
                ("distro", &distro),
                ("git", &git),
                ("branch", &branch),
                ("tag", &tag),
                ("rev", &rev),
            ] {
                if let Some(v) = value {
                    table.insert(key, toml_edit::value(v.clone()));
                }
            }
            if !packages.is_empty() {
                let arr: toml_edit::Array = packages.iter().map(String::as_str).collect();
                table.insert("packages", toml_edit::value(arr));
            }
            let sources = resolve
                .entry("sources")
                .or_insert(toml_edit::Item::ArrayOfTables(
                    toml_edit::ArrayOfTables::new(),
                ));
            if let Some(arr) = sources.as_array_of_tables_mut() {
                arr.push(table);
            }

            std::fs::write(&toml_path, doc.to_string()).wrap_err("failed to write rosup.toml")?;

            let kind = if repos.is_some() {
                "repos"
            } else if index.is_some() {
                "index"
            } else {
                "git"
            };
            println!("Added source: {name} ({kind})");
        }
        SourceAction::Remove { name } => {
            if !project
                .config
                .resolve
                .sources
                .iter()
                .any(|s| s.name == name)
            {
                color_eyre::eyre::bail!(
                    "source `{name}` not found\nhint: `rosup source list` shows the registered sources"
                );
            }

            let mut doc = toml_text
                .parse::<toml_edit::DocumentMut>()
                .expect("rosup.toml should be valid TOML");

            if let Some(resolve) = doc.get_mut("resolve")
                && let Some(resolve_table) = resolve.as_table_like_mut()
                && let Some(sources) = resolve_table.get_mut("sources")
                && let Some(arr) = sources.as_array_of_tables_mut()
            {
                // Find and remove the entry by name.
                let mut idx = None;
                for (i, table) in arr.iter().enumerate() {
                    if let Some(n) = table.get("name")
                        && n.as_str() == Some(&name)
                    {
                        idx = Some(i);
                        break;
                    }
                }
                if let Some(i) = idx {
                    arr.remove(i);
                }
                // If empty, remove the key entirely.
                if arr.is_empty() {
                    resolve_table.remove("sources");
                }
            }

            std::fs::write(&toml_path, doc.to_string()).wrap_err("failed to write rosup.toml")?;
            println!("Removed source: {name}");
        }
    }

    Ok(())
}

// ── add / remove ──────────────────────────────────────────────────────────────

fn cmd_add(
    dep: String,
    package: Option<String>,
    build: bool,
    exec: bool,
    test: bool,
    dev: bool,
) -> Result<()> {
    let pkg_xml = resolve_package_xml(package)?;
    let tag = if build {
        DepTag::BuildDepend
    } else if exec {
        DepTag::ExecDepend
    } else if test {
        DepTag::TestDepend
    } else if dev {
        DepTag::Dev
    } else {
        DepTag::Depend
    };

    let inserted = manifest::add_dep(&pkg_xml, &dep, tag)?;
    for line in &inserted {
        println!("Added {line} to {}", pkg_xml.display());
    }
    warn_if_unknown_dep(&dep);
    Ok(())
}

/// A quick look for a dependency just added (a typo shows up at the next
/// build otherwise): a workspace package, an installed one, or a rosdep
/// key. Silent when it finds it, or cannot tell (no project, no distro).
fn warn_if_unknown_dep(dep: &str) {
    let Ok(cwd) = std::env::current_dir() else {
        return;
    };
    let Ok(project) = Project::load_from(&cwd) else {
        return;
    };
    if project
        .members()
        .is_ok_and(|m| m.iter().any(|m| m.name == dep))
    {
        return;
    }
    let Some(distro) = project.config.resolve.ros_distro.clone() else {
        return;
    };
    let base = std::path::Path::new("/opt/ros").join(&distro);
    let installed = std::env::var("AMENT_PREFIX_PATH")
        .unwrap_or_default()
        .split(':')
        .map(std::path::PathBuf::from)
        .chain(std::iter::once(base))
        .any(|p| p.join("share").join(dep).join("package.xml").exists());
    if installed || rosup_core::resolver::rosdep::resolve(dep, &distro).is_ok() {
        return;
    }
    eprintln!(
        "warning: `{dep}` is not a workspace package, not installed, and has no rosdep rule \
         for {distro}; check the name (`rosup search {dep}`), or `rosup resolve --dry-run` \
         to see every source rosup tries"
    );
}

fn cmd_remove(dep: String, package: Option<String>) -> Result<()> {
    let pkg_xml = resolve_package_xml(package)?;
    let removed = manifest::remove_dep(&pkg_xml, &dep)?;
    if removed.is_empty() {
        eprintln!("warning: `{dep}` not found in {}", pkg_xml.display());
    } else {
        for line in &removed {
            println!("Removed {line} from {}", pkg_xml.display());
        }
    }
    Ok(())
}

// ── resolve ───────────────────────────────────────────────────────────────────

/// Options of `rosup resolve` that `build` and `test` leave at their defaults.
#[derive(Debug, Default)]
struct ResolveOpts {
    /// Only these packages and the workspace packages they depend on.
    /// The rest of the project is left alone: rosup.lock is applied but
    /// not rewritten, and nothing of other packages is pruned.
    scope: Option<Vec<String>>,
    source_only: bool,
    refresh: bool,
    shallow: bool,
    update: lockfile::Update,
}

fn cmd_resolve(dry_run: bool, check: bool, opts: ResolveOpts, install: ResolveArgs) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;

    // Resolve needs overlays sourced so ament checks and rosdep work correctly.
    activate_env(EnvLayers::Deps)?;

    let project = match Project::load_from(&cwd) {
        Ok(project) => project,
        Err(rosup_core::project::ProjectError::NotFound(_)) => {
            return resolve_bare_package(&cwd, dry_run, &opts, &install);
        }
        Err(e) => return Err(color_eyre::eyre::eyre!("{e}")),
    };

    if check {
        return check_lockfile(&project, &opts, &install);
    }

    if dry_run {
        let Some((resolver, plan)) = plan_project(&project, &opts, &install)? else {
            println!("No dependencies to resolve.");
            return Ok(());
        };
        // Show everything: resolved deps first, then unresolved. Exit
        // non-zero if any are unresolved, but always show the full picture.
        let missing = resolver.missing(&plan);
        for dep in &plan.resolved {
            let state = match &dep.method {
                ResolutionMethod::WorkspaceMember | ResolutionMethod::Ament => "",
                _ if missing.resolved.iter().any(|d| d.name == dep.name) => "",
                ResolutionMethod::Binary { .. } => " (already installed)",
                _ => " (fetched)",
            };
            println!("would resolve {}: {}{state}", dep.name, format_dep(dep));
        }
        print_todo(&missing);
        // Source checkouts may not exist yet: only known versions are
        // checked, and violations are warnings in a dry run.
        check_version_constraints(&project, Some(&resolver), &plan, false)?;
        if !plan.unresolved.is_empty() {
            return Err(unresolved_error(&project, &plan.unresolved)?);
        }
        return Ok(());
    }

    let old_lock = Lockfile::load(&project.root).ok().flatten();
    let plan = resolve_deps(&project, &install, &opts)?;
    if opts.scope.is_none() {
        prune_dep_layer(&project, old_lock.as_ref(), &plan)?;
    }
    if plan.resolved.is_empty() {
        println!("No dependencies to resolve.");
    }
    for dep in &plan.resolved {
        println!("resolved {}: {}", dep.name, format_dep(dep));
    }
    Ok(())
}

/// Drop from `.rosup/dep-prefixes` the source dependencies the previous
/// lock had and the new plan does not, so `env`, `run`, `launch` and
/// `check` stop seeing a removed dependency before the next build (#12).
/// Prefixes the lock never recorded (built for an override's checkout) are
/// kept.
fn prune_dep_layer(project: &Project, old: Option<&Lockfile>, plan: &ResolutionPlan) -> Result<()> {
    let Some(old) = old else {
        return Ok(());
    };
    let store = ProjectStore::open(&project.root);
    let mut layer = rosup_core::cache::DepLayer::load(&store.root);
    if layer.prefixes.is_empty() {
        return Ok(());
    }
    let wanted: std::collections::HashSet<String> = plan.source_dep_names().into_iter().collect();
    let dropped = |name: &str| {
        !wanted.contains(name)
            && old
                .dependencies
                .iter()
                .any(|d| d.name == name && d.source != rosup_core::lockfile::LockedSource::System)
    };
    let before = layer.prefixes.len();
    layer.prefixes.retain(|(name, _)| !dropped(name));
    if layer.prefixes.len() != before {
        layer
            .save(&store.root)
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    }
    Ok(())
}

/// What a real run would do: the installer commands and the sources to
/// fetch.
fn print_todo(missing: &ResolutionPlan) {
    let (count, commands) = rosup_core::resolver::install_commands(missing);
    let fetch: Vec<&str> = missing
        .resolved
        .iter()
        .filter(|d| !matches!(d.method, ResolutionMethod::Binary { .. }))
        .map(|d| d.name.as_str())
        .collect();
    println!();
    if count == 0 && fetch.is_empty() {
        println!("Nothing to install or fetch.");
    }
    if count > 0 {
        println!("To install ({count} system package(s)):");
        for c in commands {
            println!("{c}");
        }
    }
    if !fetch.is_empty() {
        println!("To fetch ({}): {}", fetch.len(), fetch.join(", "));
    }
}

/// `rosup resolve` in a directory with only a `package.xml` (no
/// `rosup.toml`): no lockfile, distro from `ROS_DISTRO`.
fn resolve_bare_package(
    cwd: &std::path::Path,
    dry_run: bool,
    opts: &ResolveOpts,
    install: &ResolveArgs,
) -> Result<()> {
    let pkg_xml = cwd.join("package.xml");
    if !pkg_xml.exists() {
        color_eyre::eyre::bail!(
            "no rosup.toml or package.xml found — run `rosup init` or `rosup new`"
        );
    }
    let manifest = rosup_core::package_xml::parse_file(&pkg_xml)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let deps: Vec<String> = manifest.deps.all().into_iter().map(str::to_owned).collect();
    if deps.is_empty() {
        println!("No dependencies to resolve.");
        return Ok(());
    }
    let resolve_config = ResolveConfig {
        ros_distro: std::env::var("ROS_DISTRO").ok(),
        ..ResolveConfig::default()
    };
    let resolver = Resolver::new(resolve_config, cwd)?
        .offline(install.offline())
        .with_members([manifest.name.clone()]);
    if dry_run {
        let plan = resolver
            .plan(&deps, opts.source_only, opts.refresh)
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
        for dep in &plan.resolved {
            println!("would resolve {}: {}", dep.name, format_dep(dep));
        }
        if !plan.unresolved.is_empty() {
            eprintln!();
            for name in &plan.unresolved {
                eprintln!("warning: could not resolve `{name}`");
            }
            color_eyre::eyre::bail!(
                "{} dependency(ies) could not be resolved",
                plan.unresolved.len()
            );
        }
        return Ok(());
    }
    let plan = resolver
        .resolve(
            &deps,
            opts.source_only,
            opts.refresh,
            &install.execute_options(opts.shallow),
        )
        .map_err(|e| resolver_error(e, install))?;
    for dep in &plan.resolved {
        println!("resolved {}: {}", dep.name, format_dep(dep));
    }
    Ok(())
}

// ── build ─────────────────────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
/// Resolve the build profile for a command and print its warnings.
fn resolve_profile(
    project: &Project,
    selection: &profile::Selection,
) -> Result<profile::ResolvedProfile> {
    let resolved =
        profile::resolve(&project.config, selection).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    for w in &resolved.warnings {
        eprintln!("warning: {w}");
    }
    if let Some(name) = &resolved.name {
        tracing::info!("profile: {name}");
    }
    Ok(resolved)
}

/// The settings for building source dependencies: the `deps` profile in
/// projects that use profiles, else none. `-j` and `--compile-jobs` are
/// machine limits, not build configuration: they apply here too (#8),
/// unlike `--cmake-args` and the selected profile.
fn deps_profile(
    project: &Project,
    limits: &profile::Selection,
) -> Result<profile::ResolvedProfile> {
    let machine = profile::Selection {
        jobs: limits.jobs,
        compile_jobs: limits.compile_jobs,
        ..profile::Selection::default()
    };
    if profile::uses_profiles(&project.config) {
        return profile::resolve_named(
            &project.config,
            Some(profile::DEPS_PROFILE),
            &machine,
            profile::Mixins::load_default(),
        )
        .map_err(|e| color_eyre::eyre::eyre!("{e}"));
    }
    let build = &project.config.build;
    Ok(profile::ResolvedProfile {
        parallel_jobs: machine.jobs.or(build.parallel_jobs),
        base: profile::Settings {
            compile_jobs: machine.compile_jobs.or(build.compile_jobs),
            // Environment such as PYTHONNOUSERSITE concerns every build.
            env: build.env.clone(),
            ..profile::Settings::default()
        },
        ..profile::ResolvedProfile::default()
    })
}

fn cmd_build(
    packages: Vec<String>,
    include_deps: bool,
    selection: profile::Selection,
    no_resolve: bool,
    rebuild_deps: bool,
    install: ResolveArgs,
    engine: EngineArgs,
) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    let project_store = ProjectStore::open(&project.root);
    let build_profile = resolve_profile(&project, &selection)?;

    // Building a selection resolves only its dependencies.
    let scope = (!packages.is_empty()).then(|| packages.clone());

    // Dependency prefixes are recomputed below; build them in an
    // environment without the previous ones. A partial build keeps those
    // of the other packages' dependencies.
    let previous_layer = rosup_core::cache::DepLayer::load(&project_store.root);
    rosup_core::cache::DepLayer::remove(&project_store.root);
    let overlay_env = activate_env(EnvLayers::Deps)?;

    // Phase 0: warn if base ROS environment is not sourced.
    builder::check_ros_env(
        project.config.resolve.ros_distro.as_deref(),
        &overlay::ament_prefix_path(&overlay_env),
    );

    // Phase 1: install binary deps and fetch source deps that are missing.
    // Phase 2: build the dep layer — only the source deps we actually need,
    // not everything in .rosup/src/.
    // Ignored deps are never built, even when a source dep names them.
    let mut skip: std::collections::HashSet<String> =
        project.config.resolve.ignore_deps.iter().cloned().collect();
    let source_dep_names: Vec<String> = if no_resolve {
        // No plan: fall back to deps that already have a worktree.
        let (dep_names, _) = project
            .external_deps_of(scope.as_deref())
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
        dep_names
            .into_iter()
            .filter(|name| project_store.src.join(name).exists())
            .collect()
    } else {
        let opts = ResolveOpts {
            scope: scope.clone(),
            ..ResolveOpts::default()
        };
        let plan = resolve_deps(&project, &install, &opts)?;
        // What the plan provides another way is not built from a checkout.
        skip.extend(plan.non_source_dep_names());
        plan.source_dep_names()
    };
    let unbuilt = build_dep_cache(
        &project,
        &project_store,
        &source_dep_names,
        skip,
        rebuild_deps,
        engine.on_error(),
        &selection,
    )?;
    if scope.is_some() {
        rosup_core::cache::DepLayer::load(&project_store.root)
            .with_missing_from(previous_layer)
            .save(&project_store.root)
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    }
    // The environment now includes the dependency prefixes.
    let overlay_env = activate_env(EnvLayers::Deps)?;

    // Phase 3: build the user workspace. With --continue-on-error, members
    // that need a dependency that did not build are skipped, the rest built.
    let mut exclude_packages = project
        .excluded_package_names()
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let blocked = blocked_members(&project, &unbuilt)?;
    for (member, dep) in &blocked {
        eprintln!("Skipped  <<< {member} (a dependency failed: {dep})");
    }
    exclude_packages.extend(blocked.iter().map(|(m, _)| m.clone()));
    let dep_failure = (!unbuilt.is_empty()).then(|| {
        let skipped = if blocked.is_empty() {
            String::new()
        } else {
            let names: Vec<&str> = blocked.iter().map(|(m, _)| m.as_str()).collect();
            format!(
                "\n{} workspace package(s) skipped because of them: {}",
                names.len(),
                names.join(", ")
            )
        };
        color_eyre::eyre::eyre!(
            "{} dependency build(s) did not finish: {}{skipped}",
            unbuilt.len(),
            unbuilt.join(", ")
        )
    });
    if engine.engine(&project) == rosup_core::config::BuildEngine::Native {
        let env = overlay_env;
        let mut selection = selection_filter(&packages, include_deps);
        selection
            .skip
            .extend(blocked.iter().map(|(m, _)| m.clone()));
        let mut opts = native_options(&project, &build_profile, env, &engine, selection)?;
        opts.blocked.clone_from(&blocked);
        let built = rosup_core::build::engine::build(&opts);
        // Also after a partial build, so what did build is usable.
        builder::write_profile_forwarders(&project.root, &build_profile)
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
        built.map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
        return dep_failure.map_or(Ok(()), Err);
    }

    let opts = BuildOptions {
        packages: &packages,
        include_deps,
        profile: &build_profile,
        exclude_packages: &exclude_packages,
        base_paths: project
            .config
            .workspace
            .as_ref()
            .map_or(&[][..], |ws| &ws.base_paths),
        rust: project
            .package_dirs()
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?
            .iter()
            .any(|(_, m)| {
                m.build_type
                    .as_deref()
                    .is_some_and(rosup_core::build::task::colcon_fallback::is_cargo)
            }),
        merge_install: engine.merge_install,
        continue_on_error: engine.continue_on_error,
    };
    builder::build_workspace(&project.root, &project_store, &opts, &overlay_env)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    dep_failure.map_or(Ok(()), Err)
}

/// Workspace members that need (directly, or through another member) one
/// of the `unbuilt` dependencies, each with the dependency it waits for.
fn blocked_members(project: &Project, unbuilt: &[String]) -> Result<Vec<(String, String)>> {
    if unbuilt.is_empty() {
        return Ok(Vec::new());
    }
    let nodes: Vec<rosup_core::build::topo::PackageNode> = project
        .package_dirs()
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?
        .iter()
        .map(|(dir, m)| rosup_core::build::engine::node_for(dir, m, true))
        .collect();
    let mut blocked: Vec<(String, String)> = Vec::new();
    let mut cause: HashMap<String, String> =
        unbuilt.iter().map(|d| (d.clone(), d.clone())).collect();
    loop {
        let before = blocked.len();
        for n in &nodes {
            if cause.contains_key(&n.name) {
                continue;
            }
            let mut deps: Vec<&String> = n.all_deps.iter().collect();
            deps.sort();
            if let Some(d) = deps.into_iter().find(|d| cause.contains_key(*d)) {
                let root = cause[d].clone();
                cause.insert(n.name.clone(), root.clone());
                blocked.push((n.name.clone(), root));
            }
        }
        if blocked.len() == before {
            break;
        }
    }
    blocked.sort();
    Ok(blocked)
}

/// Every package in the project's source dependency checkouts
/// (`.rosup/src`), with its directory.
fn checkout_packages(
    store: &ProjectStore,
) -> Result<Vec<(std::path::PathBuf, rosup_core::package_xml::PackageManifest)>> {
    let mut packages = Vec::new();
    for entry in std::fs::read_dir(&store.src)
        .into_iter()
        .flatten()
        .flatten()
    {
        let checkout = std::fs::canonicalize(entry.path()).unwrap_or_else(|_| entry.path());
        // A release repository (or a single-package repository) is the
        // package itself; otherwise scan it like colcon does.
        let rel = if checkout.join("package.xml").exists() {
            vec![String::new()]
        } else {
            rosup_core::init::colcon_scan(&checkout, &[])
                .map_err(|e| color_eyre::eyre::eyre!("{e}"))?
        };
        for r in rel {
            let dir = if r.is_empty() {
                checkout.clone()
            } else {
                checkout.join(r)
            };
            let manifest = rosup_core::package_xml::parse_file(&dir.join("package.xml"))
                .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
            packages.push((dir, manifest));
        }
    }
    Ok(packages)
}

/// Replace the directory of each source dependency that has
/// `[resolve.patches]` with a patched copy in the cache.
fn apply_patches(
    project: &Project,
    packages: &mut [(std::path::PathBuf, rosup_core::package_xml::PackageManifest)],
) -> Result<()> {
    let patches = &project.config.resolve.patches;
    if patches.is_empty() {
        return Ok(());
    }
    let root = GlobalStore::root_dir().map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    for (pkg, files) in patches {
        let Some((dir, _)) = packages.iter_mut().find(|(_, m)| &m.name == pkg) else {
            eprintln!(
                "warning: [resolve.patches] {pkg}: not a source dependency of this project; \
                 its patches are not applied"
            );
            continue;
        };
        let files: Vec<std::path::PathBuf> = files.iter().map(|f| project.root.join(f)).collect();
        *dir = rosup_core::cache::patched_source(&root, pkg, dir, &files)
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    }
    Ok(())
}

/// Build the project's source dependencies into the shared artifact cache
/// and record their prefixes in `.rosup/dep-prefixes`.
fn build_dep_cache(
    project: &Project,
    store: &ProjectStore,
    wanted: &[String],
    skip: std::collections::HashSet<String>,
    rebuild: bool,
    on_error: rosup_core::build::executor::OnError,
    limits: &profile::Selection,
) -> Result<Vec<String>> {
    use rosup_core::cache::{ArtifactCache, DepBuildOptions, build_deps};
    // Pre-cache layout: per-project dependency build and install trees.
    for legacy in [&store.build, &store.install] {
        if legacy.exists() {
            tracing::info!(
                "removing {} (dependencies now live in the cache)",
                legacy.display()
            );
            std::fs::remove_dir_all(legacy)
                .wrap_err_with(|| format!("failed to remove {}", legacy.display()))?;
        }
    }

    let mut packages = checkout_packages(store)?;
    apply_patches(project, &mut packages)?;
    let wanted: Vec<String> = wanted
        .iter()
        .filter(|w| packages.iter().any(|(_, m)| &m.name == *w))
        .cloned()
        .collect();
    if wanted.is_empty() {
        return Ok(Vec::new());
    }

    let distro = project
        .config
        .resolve
        .ros_distro
        .clone()
        .or_else(|| std::env::var("ROS_DISTRO").ok())
        .unwrap_or_else(|| "unknown".to_owned());
    let root = GlobalStore::root_dir().map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let cache = ArtifactCache::new(&root);
    let profile = deps_profile(project, limits)?;
    let layer = build_deps(&DepBuildOptions {
        cache: &cache,
        distro: &distro,
        packages,
        wanted: &wanted,
        skip,
        profile: &profile,
        env: ros_env::process_env().into_iter().collect(),
        rebuild,
        on_error,
    })
    .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    layer
        .save(&store.root)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    Ok(layer.unbuilt)
}

/// `-p` / `--deps` as a native-engine selection.
fn selection_filter(
    packages: &[String],
    include_deps: bool,
) -> rosup_core::build::selection::SelectionFilter {
    let mut filter = rosup_core::build::selection::SelectionFilter::default();
    if include_deps {
        filter.up_to = packages.to_vec();
    } else {
        filter.select = packages.to_vec();
    }
    filter
}

fn native_options<'a>(
    project: &'a Project,
    profile: &'a profile::ResolvedProfile,
    env: HashMap<String, String>,
    engine: &EngineArgs,
    selection: rosup_core::build::selection::SelectionFilter,
) -> Result<rosup_core::build::engine::EngineOptions<'a>> {
    Ok(rosup_core::build::engine::EngineOptions {
        project_root: &project.root,
        packages: project
            .package_dirs()
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?,
        selection,
        profile,
        env,
        merge_install: engine.merge_install,
        on_error: engine.on_error(),
        blocked: Vec::new(),
        retest_until_pass: 0,
    })
}

// ── test ──────────────────────────────────────────────────────────────────────

fn cmd_test(
    packages: Vec<String>,
    retest_until_pass: Option<usize>,
    jobs: Option<usize>,
    no_resolve: bool,
    install: ResolveArgs,
    profile_args: ProfileArgs,
    engine: EngineArgs,
) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    let project_store = ProjectStore::open(&project.root);
    let build_profile = resolve_profile(
        &project,
        &profile::Selection {
            // Without a flag, test what was built last, as `run` does.
            profile: profile_args.name().or_else(|| {
                (project.config.build.profile_dirs == Some(true))
                    .then(|| profile::current_profile(&project.root))
                    .flatten()
            }),
            // `-j`, else `[test] parallel-jobs`, else the profile's.
            jobs: jobs.or(project.config.test.parallel_jobs),
            ..profile::Selection::default()
        },
    )?;

    let overlay_env = activate_env(EnvLayers::Workspace(build_profile.name.clone()))?;

    builder::check_ros_env(
        project.config.resolve.ros_distro.as_deref(),
        &overlay::ament_prefix_path(&overlay_env),
    );

    if !no_resolve {
        let opts = ResolveOpts {
            scope: (!packages.is_empty()).then(|| packages.clone()),
            ..ResolveOpts::default()
        };
        resolve_deps(&project, &install, &opts)?;
    }

    let exclude_packages = project
        .excluded_package_names()
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    if engine.engine(&project) == rosup_core::config::BuildEngine::Native {
        let mut opts = native_options(
            &project,
            &build_profile,
            overlay_env,
            &engine,
            selection_filter(&packages, false),
        )?;
        // CLI flag wins over `[test] retest-until-pass` in rosup.toml.
        opts.retest_until_pass = retest_until_pass
            .or(project.config.test.retest_until_pass)
            .unwrap_or(0);
        rosup_core::build::engine::test(&opts).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
        return Ok(());
    }

    let opts = TestOptions {
        packages: &packages,
        profile: &build_profile,
        // CLI flag wins over `[test] retest-until-pass` in rosup.toml.
        retest_until_pass: retest_until_pass.or(project.config.test.retest_until_pass),
        exclude_packages: &exclude_packages,
        base_paths: project
            .config
            .workspace
            .as_ref()
            .map_or(&[][..], |ws| &ws.base_paths),
    };
    builder::test_workspace(
        &project.root,
        &project_store,
        &project.config.test,
        &opts,
        &overlay_env,
    )
    .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    Ok(())
}

// ── clean ─────────────────────────────────────────────────────────────────────

fn cmd_clean(all: bool, deps: bool, src: bool, packages: Vec<String>) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    let project_store = ProjectStore::open(&project.root);

    let opts = CleanOptions {
        all,
        deps,
        src,
        packages: &packages,
    };
    let removed = builder::clean(&project.root, &project_store, &opts)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    if !removed {
        println!("Nothing to clean.");
    } else if packages.is_empty() {
        println!("Cleaned.");
    } else {
        println!("Cleaned {}.", packages.join(", "));
    }

    Ok(())
}

// ── run / launch ──────────────────────────────────────────────────────────────

fn cmd_run(
    profile: ProfileArgs,
    package_name: String,
    executable_name: String,
    args: Vec<String>,
) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    let install = workspace_install_dir(&project, profile.name().as_deref())?;
    let env = activate_env(EnvLayers::Workspace(profile.name()))?;

    finish_run(runner::run(
        &install,
        &env,
        &package_name,
        &executable_name,
        &args,
    ))
}

/// A node or launch that ran and failed has reported that itself: exit
/// with its status. Other errors are rosup's.
fn finish_run(result: std::result::Result<(), runner::RunError>) -> Result<()> {
    match result {
        Err(runner::RunError::SubprocessFailed { code, .. }) => std::process::exit(code),
        other => other.map_err(|e| color_eyre::eyre::eyre!("{e}")),
    }
}

fn cmd_launch(
    profile: ProfileArgs,
    package_name: String,
    launch_file: String,
    args: Vec<String>,
) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    let install = workspace_install_dir(&project, profile.name().as_deref())?;
    let env = activate_env(EnvLayers::Workspace(profile.name()))?;

    finish_run(runner::launch(
        &install,
        &env,
        &package_name,
        &launch_file,
        &args,
    ))
}

// ── search ────────────────────────────────────────────────────────────────────

/// The rosdistro index for commands that may run outside a project:
/// `[resolve] index` of the current project, then `ROSDISTRO_INDEX_URL`.
fn project_index() -> Option<String> {
    let config_index = std::env::current_dir()
        .ok()
        .and_then(|cwd| Project::load_from(&cwd).ok())
        .and_then(|p| p.config.resolve.index);
    rosup_core::resolver::rosdistro::configured_index(config_index.as_deref())
}

fn cmd_search(query: String, distro: Option<String>, limit: usize) -> Result<()> {
    let distro = resolve_distro(distro)?;
    let global = GlobalStore::open().map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    global
        .ensure()
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let cache = DistroCache::load_with(
        &global.cache,
        &distro,
        project_index().as_deref(),
        false,
        false,
    )
    .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    // Packages whose registry-overlay keywords or categories match.
    let q = query.to_lowercase();
    let keyword_hits: std::collections::HashSet<String> = current_registry(false)
        .map(|r| {
            r.keywords(&distro)
                .into_iter()
                .filter(|(_, k)| {
                    k.keywords
                        .iter()
                        .chain(&k.categories)
                        .any(|w| w.to_lowercase().contains(&q))
                })
                .map(|(name, _)| name)
                .collect()
        })
        .unwrap_or_default();
    let results = cache.search_with(&query, &keyword_hits, limit);
    if results.is_empty() {
        println!("No packages found matching `{query}`.");
        return Ok(());
    }

    // Align columns: compute max name width.
    let name_w = results.iter().map(|(n, _)| n.len()).max().unwrap_or(0);
    let repo_w = results.iter().map(|(_, s)| s.repo.len()).max().unwrap_or(0);

    for (name, src) in &results {
        println!(
            "{:<name_w$}  {:<repo_w$}  {} @ {}",
            name,
            src.repo,
            src.url,
            src.branch,
            name_w = name_w,
            repo_w = repo_w,
        );
        println!(
            "    https://index.ros.org/p/{name}/#{distro}  https://docs.ros.org/en/{distro}/p/{name}/"
        );
    }
    Ok(())
}

/// `rosup audit`: advisories matching `rosup.lock`; exit 1 on any match.
fn cmd_audit(offline: bool) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    let Some(lock) = Lockfile::load(&project.root).map_err(|e| color_eyre::eyre::eyre!("{e}"))?
    else {
        color_eyre::eyre::bail!(
            "{} does not exist\nhint: run `rosup resolve` to create it",
            lockfile::FILE_NAME
        );
    };
    if rosup_core::registry::fetch::location(project.config.resolve.registry_overlay.as_ref())
        .is_none()
    {
        color_eyre::eyre::bail!(
            "no registry overlay configured\nhint: set [resolve] registry-overlay in rosup.toml or ROSUP_REGISTRY_OVERLAY"
        );
    }
    let Some(registry) = registry_at(
        project.config.resolve.registry_overlay.as_ref(),
        &project.root,
        offline,
    ) else {
        color_eyre::eyre::bail!(
            "the rosup package index (registry overlay) could not be loaded; see the warning above\nhint: run again when online, or pass --offline to use the copy downloaded last time"
        );
    };
    let findings = rosup_core::registry::checks::audit(&registry, &lock);
    if findings.is_empty() {
        println!(
            "No advisories match the {} locked dependencies.",
            lock.dependencies.len()
        );
        return Ok(());
    }
    for f in &findings {
        let fix = f.fixed.as_deref().map_or_else(
            || "no fixed version".to_owned(),
            |v| format!("fixed in {v}"),
        );
        println!(
            "{}  {} {}  {}  ({fix})",
            f.id, f.package, f.version, f.summary
        );
    }
    eprintln!("{} advisory match(es)", findings.len());
    std::process::exit(1);
}

/// The registry overlay of the project in the current directory (or of
/// `ROSUP_REGISTRY_OVERLAY` outside a project). Problems are a warning:
/// the overlay is optional.
fn current_registry(offline: bool) -> Option<rosup_core::registry::Registry> {
    let cwd = std::env::current_dir().ok()?;
    let project = Project::load_from(&cwd).ok();
    let (setting, base) = match &project {
        Some(p) => (p.config.resolve.registry_overlay.clone(), p.root.clone()),
        None => (None, cwd),
    };
    registry_at(setting.as_ref(), &base, offline)
}

/// The registry overlay for `setting` (see `registry::fetch::location`).
fn registry_at(
    setting: Option<&rosup_core::registry::fetch::OverlaySetting>,
    base: &std::path::Path,
    offline: bool,
) -> Option<rosup_core::registry::Registry> {
    let location = rosup_core::registry::fetch::location(setting)?;
    let root = GlobalStore::root_dir().ok()?;
    let _ = std::fs::create_dir_all(&root);
    match rosup_core::registry::fetch::load(&location, base, &root, offline) {
        Ok(r) => Some(r),
        Err(e) => {
            eprintln!("warning: registry overlay unavailable: {e}");
            None
        }
    }
}

// ── clone ─────────────────────────────────────────────────────────────────────

fn cmd_clone(
    package_name: String,
    distro: Option<String>,
    destination: Option<std::path::PathBuf>,
) -> Result<()> {
    let distro = resolve_distro(distro)?;
    let global = GlobalStore::open().map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    global
        .ensure()
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let cache = DistroCache::load_with(
        &global.cache,
        &distro,
        project_index().as_deref(),
        false,
        false,
    )
    .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    let src = cache.lookup(&package_name).ok_or_else(|| {
        color_eyre::eyre::eyre!(
            "package `{package_name}` not found in the {distro} ROS index\n\
             hint: `rosup search {package_name} --distro {distro}` finds similar names"
        )
    })?;

    let parent = match &destination {
        Some(d) => d.clone(),
        None => std::env::current_dir().wrap_err("failed to get current directory")?,
    };
    let dest = parent.join(&src.repo);

    println!("Cloning {} @ {} → {}", src.url, src.branch, dest.display());

    let status = std::process::Command::new("git")
        .arg("clone")
        .arg("--branch")
        .arg(&src.branch)
        .arg(&src.url)
        .arg(&dest)
        .status()
        .wrap_err("failed to run git clone")?;

    if !status.success() {
        color_eyre::eyre::bail!(
            "git clone failed with exit code {}",
            status.code().unwrap_or(1)
        );
    }

    // Inside a workspace the clone is part of it: a manifest of its own
    // would take over for commands run in it.
    if let Ok(project) = Project::load_from(&parent)
        && let Some(ws) = &project.config.workspace
    {
        println!("Cloned `{}` repository to {}", src.repo, dest.display());
        let found = project.scan(true).unwrap_or_default().iter().any(|rel| {
            std::path::absolute(&dest).is_ok_and(|d| project.root.join(rel).starts_with(d))
        });
        if !found {
            eprintln!(
                "warning: it is outside the directories the workspace {} searches",
                project.root.display()
            );
        } else if ws.members.is_some() {
            println!("Run `rosup sync` to add its packages to the workspace.");
        } else {
            println!(
                "Its packages are now part of the workspace {}.",
                project.root.display()
            );
        }
        return Ok(());
    }

    // Count package.xml files to choose init mode.
    let pkg_xml_count = count_package_xmls(&dest);
    let force_workspace = pkg_xml_count > 1;

    init::init(&dest, force_workspace, false, Some(&distro), false)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;

    println!("Cloned `{}` repository to {}", src.repo, dest.display());
    Ok(())
}

// ── helpers ───────────────────────────────────────────────────────────────────

/// Collect all unique dependency names across all workspace members.
///
/// In package mode, reads the single `package.xml` at the project root.
/// In workspace mode, aggregates deps from all discovered member packages,
/// excluding deps whose names match workspace member packages (those are
/// built from source by colcon as part of the same workspace).
/// Check that all external deps can be resolved. Only truly unresolvable
/// deps block the build — deps that resolve to Binary, Source, or Override
/// are assumed to be satisfied after `rosup resolve`.
/// Plan the project's external deps with `rosup.lock` applied. `None` when
/// the project has no external deps.
fn plan_project(
    project: &Project,
    opts: &ResolveOpts,
    install: &ResolveArgs,
) -> Result<Option<(Resolver, ResolutionPlan)>> {
    let (dep_names, members) = project
        .external_deps_of(opts.scope.as_deref())
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    if dep_names.is_empty() {
        return Ok(None);
    }
    let registry = registry_at(
        project.config.resolve.registry_overlay.as_ref(),
        &project.root,
        install.offline(),
    );
    let lock = Lockfile::load(&project.root).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    // Commits the lock pins for `.repos` repositories: discovery and
    // checkout use them while the entry is unchanged.
    let pins = lock
        .as_ref()
        .map(|l| l.repos_pins(&opts.update))
        .unwrap_or_default();
    let resolver = Resolver::new(project.config.resolve.clone(), &project.root)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?
        .offline(install.offline())
        .with_registry(registry)
        .with_members(members)
        .with_pins(pins)
        .allow_moved_tag(install.allow_moved_tag);
    let mut plan = resolver
        .plan(&dep_names, opts.source_only, opts.refresh)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    if let Some(lock) = &lock {
        lock.apply(&mut plan, &opts.update);
    }
    check_yanks(&resolver, &plan, lock.as_ref(), install)?;
    print_repository_notes(&resolver, &plan, lock.as_ref());
    Ok(Some((resolver, plan)))
}

/// Refuse yanked versions (unless `--allow-yanked`); a version pinned by
/// `rosup.lock` is only a warning.
fn check_yanks(
    resolver: &Resolver,
    plan: &ResolutionPlan,
    lock: Option<&Lockfile>,
    install: &ResolveArgs,
) -> Result<()> {
    let Some(registry) = resolver.registry() else {
        return Ok(());
    };
    let hits = rosup_core::registry::checks::yanked(registry, resolver.distro(), plan, lock);
    let mut refused = Vec::new();
    for h in &hits {
        let line = format!("{} {} is yanked: {}", h.name, h.version, h.yank.reason);
        if h.locked || install.allow_yanked {
            eprintln!("warning: {line}");
        } else {
            refused.push(line);
        }
    }
    if !refused.is_empty() {
        color_eyre::eyre::bail!(
            "{}\nhint: pass --allow-yanked to use it anyway",
            refused.join("\n")
        );
    }
    Ok(())
}

/// One line per advisory that matches `rosup.lock`.
fn advisory_notice(project: &Project, registry: Option<&rosup_core::registry::Registry>) {
    let Some(registry) = registry else {
        return;
    };
    let Ok(Some(lock)) = Lockfile::load(&project.root) else {
        return;
    };
    for f in rosup_core::registry::checks::audit(registry, &lock) {
        eprintln!(
            "warning: advisory {} affects {} {} ({}); run `rosup audit`",
            f.id, f.package, f.version, f.summary
        );
    }
}

/// The project's own packages as (name, version) pairs.
fn project_packages(project: &Project) -> Result<Vec<(String, String)>> {
    Ok(project
        .manifests()
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?
        .into_iter()
        .map(|m| (m.name, m.version))
        .collect())
}

/// The distro of a project without external deps (no resolver needed).
fn project_distro(project: &Project) -> Option<String> {
    project
        .config
        .resolve
        .ros_distro
        .clone()
        .or_else(|| std::env::var("ROS_DISTRO").ok())
}

/// The lock the current plan corresponds to, before anything is fetched
/// (no commits) — what `--check` and `--locked` compare against.
fn expected_lock(
    project: &Project,
    planned: Option<(&Resolver, &ResolutionPlan)>,
) -> Result<Option<Lockfile>> {
    let packages = project_packages(project)?;
    Ok(match planned {
        Some((resolver, plan)) => {
            let mut lock = Lockfile::from_plan(
                resolver.distro(),
                packages,
                plan,
                |d| d.locked_commit.clone(),
                |_| None,
            );
            lock.sources = locked_sources(resolver);
            Some(lock)
        }
        None => project_distro(project).map(|distro| {
            Lockfile::from_plan(
                &distro,
                packages,
                &ResolutionPlan::default(),
                |_| None,
                |_| None,
            )
        }),
    })
}

/// The `.repos` files the resolver read, with their sha256, for the lock.
fn locked_sources(resolver: &Resolver) -> Vec<lockfile::LockedReposFile> {
    resolver
        .source_digests()
        .into_iter()
        .map(|(name, repos, sha256)| lockfile::LockedReposFile {
            name,
            repos,
            sha256,
        })
        .collect()
}

/// Fail unless `rosup.lock` exists and matches `expected`.
fn verify_lock(project: &Project, expected: Option<&Lockfile>) -> Result<()> {
    let current = Lockfile::load(&project.root).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    let Some(current) = current else {
        color_eyre::eyre::bail!(
            "{} does not exist\nhint: run `rosup resolve` to create it",
            lockfile::FILE_NAME
        );
    };
    if !current.platform_recorded {
        color_eyre::eyre::bail!(
            "{} has no entry for this platform ({})\nhint: run `rosup resolve` on this \
             platform to add one, and commit the result",
            lockfile::FILE_NAME,
            current.platform
        );
    }
    let Some(expected) = expected else {
        return Ok(());
    };
    let drift = current.drift(expected);
    if drift.is_empty() {
        return Ok(());
    }
    let list: Vec<String> = drift.iter().map(|d| format!("  {d}")).collect();
    color_eyre::eyre::bail!(
        "{} is out of date:\n{}\nhint: run `rosup resolve` to update it",
        lockfile::FILE_NAME,
        list.join("\n")
    );
}

/// `rosup resolve --check`: compare `rosup.lock` with the current plan;
/// change nothing.
fn check_lockfile(project: &Project, opts: &ResolveOpts, install: &ResolveArgs) -> Result<()> {
    let planned = plan_project(project, opts, install)?;
    if let Some((_, plan)) = &planned
        && !plan.unresolved.is_empty()
    {
        color_eyre::eyre::bail!(
            "{} dependency(ies) could not be resolved: {}",
            plan.unresolved.len(),
            plan.unresolved.join(", ")
        );
    }
    let expected = expected_lock(project, planned.as_ref().map(|(r, p)| (r, p)))?;
    verify_lock(project, expected.as_ref())?;
    println!("{} is up to date", lockfile::FILE_NAME);
    Ok(())
}

/// Write `rosup.lock` for an executed plan (unless `--locked`).
fn write_lock(project: &Project, lock: &Lockfile, install: &ResolveArgs) -> Result<()> {
    if install.locked() {
        return Ok(());
    }
    let existed = project.root.join(lockfile::FILE_NAME).exists();
    let mut lock = lock.clone();
    if existed && let Ok(Some(old)) = Lockfile::load(&project.root) {
        keep_system_versions(&mut lock, &old);
    }
    let changed = lock
        .save(&project.root)
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    if changed {
        let verb = if existed { "Updated" } else { "Created" };
        eprintln!("{verb} {}", lockfile::FILE_NAME);
    }
    Ok(())
}

/// A system dependency `resolve` installed from apt records its rosdistro
/// release version; once installed it resolves as already present and has
/// none, which would drop the version on the next build. Keep the recorded
/// one while the installed package still has that upstream version.
fn keep_system_versions(lock: &mut Lockfile, old: &Lockfile) {
    for dep in &mut lock.dependencies {
        if dep.source != lockfile::LockedSource::System || dep.version.is_some() {
            continue;
        }
        let Some(recorded) = old
            .dependencies
            .iter()
            .find(|o| o.name == dep.name && o.source == lockfile::LockedSource::System)
            .and_then(|o| o.version.clone())
        else {
            continue;
        };
        let same = rosup_core::resolver::ament::installed_version(&dep.name)
            .is_none_or(|v| recorded == v || recorded.starts_with(&format!("{v}-")));
        if same {
            dep.version = Some(recorded);
        }
    }
}

/// Install binary deps and fetch source deps that are missing for
/// `project`, honouring and updating `rosup.lock`.
///
/// Returns the full resolution plan. Unresolvable deps are an error. Deps
/// that are already satisfied are skipped, so a second build does no
/// installer or git work.
fn resolve_deps(
    project: &Project,
    install: &ResolveArgs,
    opts: &ResolveOpts,
) -> Result<ResolutionPlan> {
    let planned = plan_project(project, opts, install)?;
    let fatal_constraints = !install.ignore_version_constraints;

    let Some((resolver, plan)) = planned else {
        // No external deps: constraints between members still apply, and
        // the lock still records the members.
        let plan = ResolutionPlan::default();
        check_version_constraints(project, None, &plan, fatal_constraints)?;
        if opts.scope.is_some() {
            return Ok(plan);
        }
        let expected = expected_lock(project, None)?;
        if install.locked() {
            verify_lock(project, expected.as_ref())?;
        } else if let Some(lock) = &expected {
            write_lock(project, lock, install)?;
        }
        return Ok(plan);
    };

    if !plan.unresolved.is_empty() {
        return Err(unresolved_error(project, &plan.unresolved)?);
    }

    let mut plan = plan;
    if install.locked() && opts.scope.is_some() {
        let lock = Lockfile::load(&project.root).map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
        verify_locked_scope(&plan, lock.as_ref())?;
        if let Some(lock) = &lock {
            replay_snapshot(&resolver, &mut plan, lock, install)?;
            let switched = resolver
                .pin_locked_binaries(&mut plan, lock)
                .map_err(|e| resolver_error(e, install))?;
            for (name, version, reason) in switched {
                eprintln!("building {name} {version} from its release tag: {reason}");
            }
        }
    } else if install.locked() {
        let expected = expected_lock(project, Some((&resolver, &plan)))?;
        verify_lock(project, expected.as_ref())?;
        if let Some(lock) =
            Lockfile::load(&project.root).map_err(|e| color_eyre::eyre::eyre!("{e}"))?
        {
            replay_snapshot(&resolver, &mut plan, &lock, install)?;
            let switched = resolver
                .pin_locked_binaries(&mut plan, &lock)
                .map_err(|e| resolver_error(e, install))?;
            for (name, version, reason) in switched {
                eprintln!("building {name} {version} from its release tag: {reason}");
            }
        }
    }
    execute_plan(project, resolver, plan, install, opts)
}

/// `--locked` on Ubuntu: install ROS binaries whose version moved past the
/// locked one at their locked version, from the ROS snapshot of the lock's
/// sync (or the first later snapshot that has them). Binaries no snapshot
/// has are left to `pin_locked_binaries`, which builds them from their
/// release tags.
fn replay_snapshot(
    resolver: &Resolver,
    plan: &mut ResolutionPlan,
    lock: &Lockfile,
    install: &ResolveArgs,
) -> Result<()> {
    use rosup_core::{distro, resolver::rosdep, snapshot};
    use std::io::IsTerminal;
    let platform = distro::host_platform();
    let Some(sync) = lock.sync.as_deref() else {
        return Ok(());
    };
    if !platform.ubuntu || lock.binaries.is_empty() || install.offline() {
        return Ok(());
    }
    let ros_distro = resolver.distro();
    let mut wanted = std::collections::BTreeMap::new();
    let mut deps_of: std::collections::BTreeMap<String, String> = Default::default();
    for (dep, installer, pkg) in ros_binaries(plan, ros_distro) {
        if installer != "apt" {
            continue;
        }
        let Some(locked) = lock.binaries.get(&pkg) else {
            continue;
        };
        let current =
            rosdep::installed_version("apt", &pkg).or_else(|| distro::apt_candidate(&pkg));
        if current.as_deref() != Some(locked.as_str()) {
            wanted.insert(pkg.clone(), locked.clone());
            deps_of.insert(pkg, dep);
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = wanted.keys().map(String::as_str).collect();
    let Some(date) = snapshot::find(ros_distro, sync, &platform, &wanted) else {
        eprintln!(
            "note: no ROS snapshot from {sync} on has the locked versions of {}",
            names.join(", ")
        );
        return Ok(());
    };
    if !snapshot::source_file(ros_distro, &date).exists() {
        eprintln!(
            "rosup.lock pins {} ROS package version(s) that apt has moved past ({}). rosup \
             will add the ROS snapshot of {date} as an apt source, with its signing key, \
             and install them from there, with sudo.",
            wanted.len(),
            names.join(", ")
        );
        let agreed = install.yes
            || (std::io::stdin().is_terminal() && {
                use std::io::Write;
                eprint!("Add the ROS snapshot repository? [y/N] ");
                let _ = std::io::stderr().flush();
                let mut answer = String::new();
                let _ = std::io::stdin().read_line(&mut answer);
                matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
            });
        if !agreed {
            eprintln!(
                "note: not using the snapshot; building those packages from their release tags"
            );
            return Ok(());
        }
        snapshot::add_source(ros_distro, &date, &platform)
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    }
    for dep in &mut plan.resolved {
        // An installed ROS package at another version: install its binary
        // at the locked version.
        if matches!(dep.method, ResolutionMethod::Ament)
            && let Some((pkg, _)) = deps_of.iter().find(|(_, d)| **d == dep.name)
        {
            dep.method = ResolutionMethod::Binary {
                installer: "apt".to_owned(),
                packages: vec![pkg.clone()],
            };
        }
        let ResolutionMethod::Binary { packages, .. } = &mut dep.method else {
            continue;
        };
        let mut pinned = false;
        for pkg in packages.iter_mut() {
            if let Some(version) = wanted.get(pkg.as_str()) {
                *pkg = format!("{pkg}={version}");
                pinned = true;
            }
        }
        if pinned {
            // The rosdistro version the lock recorded: nothing left for
            // pin_locked_binaries to rebuild.
            if let Some(locked) = lock.dependencies.iter().find(|d| d.name == dep.name) {
                dep.version.clone_from(&locked.version);
            }
        }
    }
    eprintln!(
        "installing {} at the locked version(s) from the ROS snapshot of {date}",
        names.join(", ")
    );
    Ok(())
}

/// `--locked` for a partial build: every dependency of the selected
/// packages must be in `rosup.lock`. The lock of the other packages is
/// not looked at.
fn verify_locked_scope(plan: &ResolutionPlan, lock: Option<&Lockfile>) -> Result<()> {
    let Some(lock) = lock else {
        color_eyre::eyre::bail!(
            "rosup.lock does not exist (--locked)\nhint: run `rosup resolve` to create it"
        );
    };
    let missing: Vec<&str> = plan
        .resolved
        .iter()
        .map(|d| d.name.as_str())
        .filter(|n| !lock.dependencies.iter().any(|d| d.name == *n))
        .collect();
    if !missing.is_empty() {
        color_eyre::eyre::bail!(
            "rosup.lock is out of date: {} not locked\nhint: run `rosup resolve` to update it",
            missing.join(", ")
        );
    }
    Ok(())
}

fn execute_plan(
    project: &Project,
    resolver: Resolver,
    plan: ResolutionPlan,
    install: &ResolveArgs,
    opts: &ResolveOpts,
) -> Result<ResolutionPlan> {
    if !install.offline() && opts.scope.is_none() {
        resolver
            .prune(&plan)
            .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    }
    let mut todo = resolver.missing(&plan);
    if opts.refresh {
        // Re-pull every source dep, not only the missing ones.
        for dep in &plan.resolved {
            if dep.method.is_source() && !todo.resolved.iter().any(|d| d.name == dep.name) {
                todo.resolved.push(dep.clone());
            }
        }
    }
    if !todo.resolved.is_empty() {
        for dep in &todo.resolved {
            eprintln!("missing {}: {}", dep.name, format_dep(dep));
        }
        resolver
            .execute(&todo, &install.execute_options(opts.shallow))
            .map_err(|e| resolver_error(e, install))?;
    }

    check_version_constraints(
        project,
        Some(&resolver),
        &plan,
        !install.ignore_version_constraints,
    )?;

    if opts.scope.is_none() {
        let mut lock = Lockfile::from_plan(
            resolver.distro(),
            project_packages(project)?,
            &plan,
            |d| resolver.checkout_commit(d),
            |d| resolver.provided_version(d),
        );
        lock.sources = locked_sources(&resolver);
        record_sync_and_binaries(project, &mut lock, &plan, resolver.distro(), install, opts);
        write_lock(project, &lock, install)?;
    }
    advisory_notice(project, resolver.registry());
    Ok(plan)
}

/// Fill in what a lock records beyond the plan (Phase 11):
///
/// - `sync`: kept from the existing lock; looked up (newest rosdistro sync
///   tag) only for a new lock or `resolve --update` of everything, and not
///   offline, so routine builds make no extra network call;
/// - `binaries`: the installed version of every ROS binary package of the
///   plan (`ros-<distro>-*`), for replay from the snapshot repository.
fn record_sync_and_binaries(
    project: &Project,
    lock: &mut Lockfile,
    plan: &ResolutionPlan,
    distro: &str,
    install: &ResolveArgs,
    opts: &ResolveOpts,
) {
    let previous = Lockfile::load(&project.root).ok().flatten();
    let update_all = matches!(opts.update, lockfile::Update::All);
    lock.sync = match previous.as_ref().and_then(|p| p.sync.clone()) {
        Some(sync) if !update_all => Some(sync),
        old => {
            if install.offline() {
                old
            } else {
                rosup_core::resolver::rosdistro::latest_sync_tag(distro).or(old)
            }
        }
    };
    for (_, installer, pkg) in ros_binaries(plan, distro) {
        if let Some(v) = rosup_core::resolver::rosdep::installed_version(&installer, &pkg) {
            lock.binaries.insert(pkg, v);
        }
    }
}

/// The ROS binary packages behind a plan, as (dependency, installer,
/// package): those of binary deps, and for deps already installed (from
/// apt or dnf under `/opt/ros/<d>`) their `ros-<distro>-<name>` package.
/// Other installs (source builds, archives) have no binary package; the
/// version queries skip them.
fn ros_binaries(plan: &ResolutionPlan, distro: &str) -> Vec<(String, String, String)> {
    let prefix = format!("ros-{distro}-");
    let installer = match rosup_core::distro::host_platform().family {
        rosup_core::distro::Family::Rhel => "dnf",
        _ => "apt",
    };
    let mut out = Vec::new();
    for dep in &plan.resolved {
        match &dep.method {
            ResolutionMethod::Binary {
                installer,
                packages,
            } => {
                for pkg in packages.iter().filter(|p| p.starts_with(&prefix)) {
                    out.push((dep.name.clone(), installer.clone(), pkg.clone()));
                }
            }
            ResolutionMethod::Ament => out.push((
                dep.name.clone(),
                installer.to_owned(),
                format!("{prefix}{}", dep.name.replace('_', "-")),
            )),
            _ => {}
        }
    }
    out
}

/// Check REP-140 version constraints of the project's packages against the
/// versions the plan provides. Violations are errors when `fatal`, else
/// warnings. Deps whose version is unknown are not checked.
fn check_version_constraints(
    project: &Project,
    resolver: Option<&Resolver>,
    plan: &ResolutionPlan,
    fatal: bool,
) -> Result<()> {
    let (edges, member_versions) = project
        .version_constraints()
        .map_err(|e| color_eyre::eyre::eyre!("{e}"))?;
    if edges.is_empty() {
        return Ok(());
    }
    let planned: HashMap<&str, &rosup_core::resolver::ResolvedDep> =
        plan.resolved.iter().map(|d| (d.name.as_str(), d)).collect();
    let violations = rosup_core::version::check(&edges, |dep| {
        member_versions.get(dep).cloned().or_else(|| {
            let d = planned.get(dep)?;
            resolver?.provided_version(d)
        })
    });
    if violations.is_empty() {
        return Ok(());
    }
    if !fatal {
        for v in &violations {
            eprintln!("warning: {v}");
        }
        return Ok(());
    }
    let list: Vec<String> = violations.iter().map(|v| format!("  {v}")).collect();
    let dep = &violations[0].dep;
    color_eyre::eyre::bail!(
        "{} version constraint(s) not satisfied:\n{}\n\
         hint: pin a matching version with [resolve.overrides.{dep}] in rosup.toml\n\
         hint: or pass --ignore-version-constraints to continue anyway",
        violations.len(),
        list.join("\n")
    );
}

/// Shadowed packages, dependents switched to release-tag builds, and
/// installed dependents of shadowed packages (`repositories.md`, R4, R5).
/// A shadow `rosup.lock` already records, and a branch it already pins,
/// is not repeated on every command; `-v` lists the shadows anyway.
fn print_repository_notes(resolver: &Resolver, plan: &ResolutionPlan, lock: Option<&Lockfile>) {
    let verbose = VERBOSE.load(std::sync::atomic::Ordering::Relaxed);
    let known = |s: &rosup_core::resolver::Shadow| {
        lock.is_some_and(|l| {
            l.dependencies
                .iter()
                .any(|d| d.name == s.package && d.repository.as_deref() == Some(&s.repository))
        })
    };
    let (old, new): (Vec<_>, Vec<_>) = plan.shadows.iter().partition(|s| known(s));
    for s in new.iter().chain(old.iter().filter(|_| verbose)) {
        eprintln!(
            "note: {} comes from {}, shadowing {} ({})",
            s.package,
            s.repository,
            rosup_core::config::STOCK_REPOSITORY,
            s.stock
        );
    }
    for (source, repo, branch, commit) in resolver.branch_repos(plan) {
        eprintln!(
            "note: {source}: {repo} follows branch {branch}; rosup.lock pins commit {}",
            &commit[..commit.len().min(12)]
        );
    }
    for (name, reason) in &plan.rebuilt {
        eprintln!("building {name} from its release tag: {reason}");
    }
    // Installed packages built against a shadowed package: once the
    // shadows are in rosup.lock, said again only with -v.
    let all_known = new.is_empty();
    if !all_known || verbose {
        for w in &plan.warnings {
            eprintln!("warning: {w}");
        }
        if !plan.warnings.is_empty() {
            eprintln!(
                "hint: an installed package keeps the stock build it was compiled against; if it \
                 breaks at run time, build it from source too (add its repository to the \
                 workspace, or a [[resolve.sources]] entry that provides it)"
            );
        }
    }
}

/// How a dep resolves, naming the repository when it is not stock ROS.
fn format_dep(dep: &rosup_core::resolver::ResolvedDep) -> String {
    use rosup_core::resolver::ResolutionMethod;
    let method = format_method(&dep.method);
    match &dep.repository {
        Some(r) if !matches!(dep.method, ResolutionMethod::ReposSource { .. }) => {
            format!("{method} [from {r}]")
        }
        _ => method,
    }
}

fn format_method(method: &rosup_core::resolver::ResolutionMethod) -> String {
    use rosup_core::resolver::ResolutionMethod;
    match method {
        ResolutionMethod::WorkspaceMember => "workspace member".to_owned(),
        ResolutionMethod::Ament => "already installed".to_owned(),
        ResolutionMethod::Binary {
            installer,
            packages,
        } => {
            format!("{installer}: {}", packages.join(", "))
        }
        ResolutionMethod::ReposSource {
            source_name,
            repo,
            url,
            version,
            commit,
            ..
        } => {
            let at = if version == commit {
                commit[..commit.len().min(12)].to_owned()
            } else {
                format!("{version} ({})", &commit[..commit.len().min(12)])
            };
            if repo == source_name {
                format!("repos ({source_name}): {url} @ {at}")
            } else {
                format!("repos ({source_name}): {repo} {url} @ {at}")
            }
        }
        ResolutionMethod::Source { repo, url, branch } => {
            format!("source: {repo} ({url} @ {branch})")
        }
        ResolutionMethod::Release {
            repo,
            url,
            tag,
            version,
        } => {
            format!("release: {repo} {version} ({url} @ {tag})")
        }
        ResolutionMethod::Override { url, branch, rev } => {
            let loc = rev.as_deref().or(branch.as_deref()).unwrap_or("HEAD");
            format!("override: {url} @ {loc}")
        }
    }
}

/// Resolve which package.xml to operate on.
///
/// In workspace mode with `-p pkg_name`, find the member package by name.
/// Otherwise, look for package.xml in the current directory.
fn resolve_package_xml(package: Option<String>) -> Result<std::path::PathBuf> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;

    if let Some(pkg_name) = package {
        let project = Project::load_from(&cwd)?;
        let members = project.members()?;
        let member = members
            .into_iter()
            .find(|m| m.name == pkg_name)
            .ok_or_else(|| eyre::eyre!("package `{pkg_name}` not found in workspace"))?;
        let pkg_xml = find_member_xml(&project.root, &member.name)?;
        return Ok(pkg_xml);
    }

    let pkg_xml = cwd.join("package.xml");
    if !pkg_xml.exists() {
        eyre::bail!(
            "no package.xml in {}\nhint: run this in a package directory, or pass -p <name> to pick a workspace package",
            cwd.display()
        );
    }
    Ok(pkg_xml)
}

/// Resolve the ROS distro for commands that accept `--distro`:
/// CLI flag → ros-distro in rosup.toml → `ROS_DISTRO` env → error.
fn resolve_distro(distro: Option<String>) -> Result<String> {
    if let Some(d) = distro {
        return Ok(d);
    }
    if let Ok(cwd) = std::env::current_dir()
        && let Ok(project) = Project::load_from(&cwd)
        && let Some(d) = project.config.resolve.ros_distro
    {
        return Ok(d);
    }
    if let Ok(d) = std::env::var("ROS_DISTRO")
        && !d.is_empty()
    {
        return Ok(d);
    }
    color_eyre::eyre::bail!(
        "no ROS distro specified — pass --distro, set ROS_DISTRO, or add ros-distro to [resolve] in rosup.toml"
    );
}

/// Count package.xml files under a directory (non-recursive depth-1 scan of
/// the tree, up to a reasonable limit).
fn count_package_xmls(dir: &std::path::Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.join("package.xml").exists() {
                count += 1;
            }
        } else if path.file_name().is_some_and(|n| n == "package.xml") {
            count += 1;
        }
    }
    count
}

/// Find the package.xml path for a named member within a project root.
///
/// Uses `project.members()` which handles both auto-discovery (`members`
/// absent) and glob mode (`members` present). The discovered members are
/// then matched by name to find the corresponding `package.xml` path.
fn find_member_xml(root: &std::path::Path, name: &str) -> Result<std::path::PathBuf> {
    let project = Project::load_at(root)?;
    if project.config.workspace.is_none() {
        eyre::bail!("-p <name> needs a workspace, and this project is a single package");
    }

    // project.members() handles both auto-discovery and glob mode.
    // It returns parsed manifests, but we need the file path. Re-scan to
    // locate the directory by package name.
    let discovered = project.scan(true).map_err(|e| eyre::eyre!("{e}"))?;
    for rel in &discovered {
        let pkg_xml = root.join(rel).join("package.xml");
        if pkg_xml.exists() {
            let manifest = rosup_core::package_xml::parse_file(&pkg_xml)?;
            if manifest.name == name {
                return Ok(pkg_xml);
            }
        }
    }

    eyre::bail!("could not find package.xml for `{name}`");
}
