//! Read-only project introspection: `rosup tree`, `rosup list`, and the
//! package scope of `build` / `test`.

use clap::Subcommand;
use color_eyre::eyre::{Result, WrapErr, eyre};
use rosup_core::{
    list,
    project::Project,
    resolver::Resolver,
    tree::{self, EdgeKind},
};

use crate::complete;

// ── tree ──────────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
pub enum Edge {
    /// depend, build_depend, build_export_depend, buildtool_depend
    Build,
    /// depend, exec_depend
    Exec,
    /// test_depend
    Test,
    /// doc_depend
    Doc,
}

impl From<Edge> for EdgeKind {
    fn from(e: Edge) -> Self {
        match e {
            Edge::Build => EdgeKind::Build,
            Edge::Exec => EdgeKind::Exec,
            Edge::Test => EdgeKind::Test,
            Edge::Doc => EdgeKind::Doc,
        }
    }
}

#[derive(clap::Args, Debug)]
pub struct TreeArgs {
    /// Show only this package
    #[arg(short, long, add = complete::packages())]
    package: Option<String>,
    /// Show the packages that depend on DEP instead
    #[arg(short, long, value_name = "DEP", conflicts_with = "duplicates")]
    invert: Option<String>,
    /// Show dependencies shared by two or more packages, most used first
    #[arg(short, long)]
    duplicates: bool,
    /// Dependency kinds to include, comma-separated [default: all]
    #[arg(long, value_enum, value_delimiter = ',')]
    edges: Vec<Edge>,
    /// Show where dependencies would come from with `rosup resolve
    /// --source-only`
    #[arg(long)]
    source_only: bool,
    /// Use the ROS index downloaded last time; no network
    #[arg(long)]
    offline: bool,
}

pub fn cmd_tree(args: TreeArgs) -> Result<()> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    // Ament classification needs the project's environment (base distro,
    // overlays, dependency prefixes). Nothing is installed.
    crate::activate_env(crate::EnvLayers::Deps)?;

    let kinds: Vec<EdgeKind> = args.edges.iter().map(|&e| e.into()).collect();
    let manifests = project.manifests().map_err(|e| eyre!("{e}"))?;
    let all: Vec<tree::Member> = manifests
        .iter()
        .map(|m| tree::Member {
            name: m.name.clone(),
            version: m.version.clone(),
            deps: tree::direct_deps(m, &kinds),
        })
        .collect();
    let source_deps = source_deps(&project, &kinds)?;
    // Member names classify as workspace members even when filtered out.
    let mut members = all.clone();
    if let Some(p) = &args.package {
        members.retain(|m| &m.name == p);
        if members.is_empty() {
            // A source dependency of the project can be shown too.
            members = source_deps
                .iter()
                .filter(|m| &m.name == p)
                .cloned()
                .collect();
        }
        if members.is_empty() {
            return Err(eyre!(
                "package `{p}` is neither in the project nor a fetched source dependency"
            ));
        }
    }
    if members.is_empty() {
        println!("No packages in the project.");
        return Ok(());
    }

    let resolver = Resolver::new(project.config.resolve.clone(), &project.root)
        .map_err(|e| eyre!("{e}"))?
        .offline(args.offline);
    // Classify only what is shown.
    let shown: Vec<String> = match &args.invert {
        Some(dep) => vec![dep.clone()],
        None => members.iter().flat_map(|m| m.deps.clone()).collect(),
    };
    let labels = tree::classify(
        &resolver,
        &shown,
        &all,
        &project.config.resolve.ignore_deps,
        args.source_only,
    )
    .map_err(|e| eyre!("{e}"))?;

    if let Some(dep) = &args.invert {
        match tree::render_inverted(dep, &members, &source_deps, &labels) {
            Some(out) => print!("{out}"),
            None if source_deps.is_empty() => println!(
                "No package depends on `{dep}` (source dependencies are included once fetched)."
            ),
            None => println!("No package depends on `{dep}`."),
        }
    } else if args.duplicates {
        let shared = tree::shared_deps(&members);
        if shared.is_empty() {
            println!("No dependency is shared by two or more packages.");
        } else {
            print!("{}", tree::render_shared(&shared, &labels));
        }
    } else {
        print!("{}", tree::render(&members, &labels));
    }
    Ok(())
}

/// The project's source dependencies: the packages in its checkouts that
/// `rosup.lock` records as built from source (every package in the
/// checkouts when there is no lock yet).
fn source_deps(project: &Project, kinds: &[EdgeKind]) -> Result<Vec<tree::Member>> {
    use rosup_core::lockfile::{LockedSource, Lockfile};
    let store = rosup_core::resolver::store::ProjectStore::open(&project.root);
    let locked: Option<std::collections::HashSet<String>> =
        Lockfile::load(&project.root).ok().flatten().map(|l| {
            l.dependencies
                .into_iter()
                .filter(|d| d.source != LockedSource::System)
                .map(|d| d.name)
                .collect()
        });
    Ok(crate::checkout_packages(&store)?
        .into_iter()
        .filter(|(_, m)| locked.as_ref().is_none_or(|l| l.contains(&m.name)))
        .map(|(_, m)| tree::Member {
            name: m.name.clone(),
            version: m.version.clone(),
            deps: tree::direct_deps(&m, kinds),
        })
        .collect())
}

// ── check ─────────────────────────────────────────────────────────────────────

/// `rosup check`: packages referenced at launch time that will be missing.
pub fn cmd_check(launch: Option<Vec<String>>) -> Result<()> {
    use std::collections::{BTreeMap, HashSet};
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    let env = crate::activate_env(crate::EnvLayers::Deps)?;

    // What will be there: workspace members, everything rosup.lock records,
    // fetched source dependencies, and packages installed in the environment.
    let members = project.package_dirs().map_err(|e| eyre!("{e}"))?;
    let store = rosup_core::resolver::store::ProjectStore::open(&project.root);
    let checkouts = crate::checkout_packages(&store)?;
    let lock = rosup_core::lockfile::Lockfile::load(&project.root)
        .ok()
        .flatten();
    let locked: HashSet<String> = lock
        .iter()
        .flat_map(|l| l.dependencies.iter().map(|d| d.name.clone()))
        .collect();
    let mut available: HashSet<String> = members.iter().map(|(_, m)| m.name.clone()).collect();
    available.extend(locked.iter().cloned());
    // Installed outside rosup (the distro, overlays). The prefixes of the
    // last dependency build do not count: a source dependency is there only
    // if the current lock records it (#12).
    let dep_layer: HashSet<std::path::PathBuf> = rosup_core::cache::DepLayer::load(&store.root)
        .prefixes
        .into_iter()
        .map(|(_, p)| p)
        .collect();
    let prefixes: Vec<std::path::PathBuf> = env
        .get("AMENT_PREFIX_PATH")
        .map(|v| {
            v.split(':')
                .filter(|p| !p.is_empty())
                .map(std::path::PathBuf::from)
                .filter(|p| !dep_layer.contains(p))
                .collect()
        })
        .unwrap_or_default();
    let installed = |pkg: &str| {
        prefixes.iter().any(|p| {
            p.join("share/ament_index/resource_index/packages")
                .join(pkg)
                .exists()
        })
    };

    if let Some(launch) = launch {
        let members: HashSet<String> = members.iter().map(|(_, m)| m.name.clone()).collect();
        return check_launch(&project, &launch, &members, &locked, &installed);
    }

    // Scanned: the workspace and the source dependencies it uses.
    let mut scanned: Vec<(&std::path::PathBuf, &str)> =
        members.iter().map(|(d, m)| (d, m.name.as_str())).collect();
    scanned.extend(
        checkouts
            .iter()
            .filter(|(_, m)| lock.is_none() || locked.contains(&m.name))
            .map(|(d, m)| (d, m.name.as_str())),
    );
    let mut files = 0usize;
    // Package to (where it is referenced, whether that reference is in a
    // part an argument turns on or off).
    let mut missing: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
    for (dir, name) in &scanned {
        let refs = rosup_core::launch_refs::scan_package(dir);
        files += refs.iter().map(|r| &r.file).collect::<HashSet<_>>().len();
        for r in refs {
            if r.package == *name || available.contains(&r.package) || installed(&r.package) {
                continue;
            }
            missing.entry(r.package).or_default().push((
                format!("{name} ({}:{})", r.file.display(), r.line),
                r.conditional,
            ));
        }
    }
    // Needed when any reference to it is unconditional.
    let (always, optional): (Vec<_>, Vec<_>) = missing
        .iter()
        .partition(|(_, by)| by.iter().any(|(_, cond)| !cond));
    let width = missing.keys().map(String::len).max().unwrap_or(0);
    let list = |entries: &[(&String, &Vec<(String, bool)>)], cond: bool| -> Vec<String> {
        entries
            .iter()
            .map(|(pkg, by)| {
                let shown: Vec<&String> = by
                    .iter()
                    .filter(|(_, c)| *c == cond)
                    .map(|(w, _)| w)
                    .collect();
                // `-v` lists every reference, one per line.
                if crate::VERBOSE.load(std::sync::atomic::Ordering::Relaxed) && shown.len() > 1 {
                    let pad = " ".repeat(width + 4);
                    let rest: Vec<String> = shown[1..]
                        .iter()
                        .map(|w| format!("\n{pad}referenced by {w}"))
                        .collect();
                    return format!(
                        "  {pkg:width$}  referenced by {}{}",
                        shown[0],
                        rest.concat()
                    );
                }
                let more = if shown.len() > 1 {
                    format!(" and {} more (-v lists them)", shown.len() - 1)
                } else {
                    String::new()
                };
                format!("  {pkg:width$}  referenced by {}{more}", shown[0])
            })
            .collect()
    };
    if !optional.is_empty() {
        eprintln!(
            "note: {} package(s) are needed only by parts of a launch that an argument \
             turns on (if= / unless=, <xacro:if>, IfCondition):\n{}",
            optional.len(),
            list(&optional, true).join("\n")
        );
    }
    if always.is_empty() {
        println!(
            "Every package that is always needed at launch time is available \
             ({} package{}, {files} file{} with references).",
            scanned.len(),
            if scanned.len() == 1 { "" } else { "s" },
            if files == 1 { "" } else { "s" }
        );
        return Ok(());
    }
    // An excluded workspace package is not something to add from outside.
    let names: Vec<String> = project
        .excluded_package_names()
        .unwrap_or_default()
        .into_iter()
        .filter(|n| always.iter().any(|(p, _)| *p == n))
        .collect();
    let excluded_hint = if names.is_empty() {
        String::new()
    } else {
        format!(
            "\nnote: {} excluded from the workspace (`rosup include --pkg {}` builds it \
             again); adding it as a dependency would fetch it from outside",
            names.join(", "),
            names.join(" ")
        )
    };
    Err(eyre!(
        "{} package(s) referenced at launch time will not be there:\n{}\n\
         hint: add them as <exec_depend> of the package that launches them \
         (rosup add <pkg> --exec -p <launch package>), then rosup build{excluded_hint}\n\
         note: plugins named only in parameter files are not covered; check the \
         launch log for \"Failed to load node\" and \"plugin … is not available\"",
        always.len(),
        list(&always, false).join("\n")
    ))
}

/// `rosup check --launch`: evaluate one launch tree with play_launch in the
/// project environment (the workspace install included, so its launch
/// files are found) and report what it needs that will not be there.
fn check_launch(
    project: &Project,
    launch: &[String],
    members: &std::collections::HashSet<String>,
    locked: &std::collections::HashSet<String>,
    installed: &dyn Fn(&str) -> bool,
) -> Result<()> {
    use rosup_core::launch_eval;
    let env: std::collections::HashMap<String, String> =
        crate::project_env(project, crate::EnvLayers::Workspace(None))?
            .env
            .into_iter()
            .collect();
    let tool = launch_eval::find_resolver(env.get("PATH").map_or("", String::as_str))
        .ok_or(launch_eval::LaunchEvalError::NoResolver)
        .map_err(|e| eyre!("{e}"))?;
    let work = tempfile::TempDir::new().wrap_err("failed to create a temporary directory")?;
    let eval = launch_eval::evaluate(&tool, launch, &env, work.path()).map_err(|e| eyre!("{e}"))?;

    // A package the launch located but that is not installed: missing, or
    // only not built yet (a workspace package or a locked source
    // dependency), in which case what it launches was not evaluated.
    let mut missing = Vec::new();
    let mut unbuilt = Vec::new();
    for (pkg, refs) in &eval.missing {
        let at = refs.first().map_or_else(String::new, |r| {
            let line = r.line.map(|l| format!(":{l}")).unwrap_or_default();
            let what = match r.skipped.as_str() {
                "include" => ", include skipped",
                "command" => ", in a $(command …) such as xacro",
                _ => "",
            };
            format!("{}{line}{what}", r.file)
        });
        let more = if refs.len() > 1 {
            format!(" and {} more", refs.len() - 1)
        } else {
            String::new()
        };
        let line = (pkg.clone(), format!("referenced by {at}{more}"));
        if members.contains(pkg) || locked.contains(pkg) {
            unbuilt.push(line);
        } else {
            missing.push(line);
        }
    }
    // Nodes whose own package will not be there, by who starts them: a
    // workspace package (fix it there) or one the project cannot edit.
    let mut upstream: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for node in &eval.node_packages {
        let pkg = &node.package;
        if !members.contains(pkg)
            && !locked.contains(pkg)
            && !installed(pkg)
            && !missing.iter().any(|(m, _)| m == pkg)
        {
            let by = node
                .started_by
                .as_deref()
                .map(|s| format!(", started by {s}"))
                .unwrap_or_default();
            missing.push((pkg.clone(), format!("package of node {}{by}", node.fqn)));
            if let Some(starter) = &node.started_by_package
                && !members.contains(starter)
            {
                upstream.insert(starter.clone());
            }
        }
    }
    let width = missing
        .iter()
        .chain(&unbuilt)
        .map(|(p, _)| p.len())
        .max()
        .unwrap_or(0);
    let lines = |v: &[(String, String)]| -> Vec<String> {
        v.iter()
            .map(|(p, w)| format!("  {p:width$}  {w}"))
            .collect()
    };
    if !unbuilt.is_empty() {
        eprintln!(
            "note: {} package(s) are in the project but not built yet; what they launch was not \
             evaluated (run rosup build, then check again):\n{}",
            unbuilt.len(),
            lines(&unbuilt).join("\n")
        );
    }
    if missing.is_empty() {
        println!(
            "Every package this launch needs is available{}.",
            if eval.node_packages.is_empty() {
                String::new()
            } else {
                format!(" ({} nodes)", eval.node_packages.len())
            }
        );
        return Ok(());
    }
    let partial = if eval.stopped {
        "\nnote: the evaluation stopped there: play_launch cannot collect past a package \
         missing inside a $(command …) substitution (xacro), so the rest of the launch was \
         not evaluated; add it and check again"
    } else if eval.missing.is_empty() {
        ""
    } else {
        "\nnote: what a skipped include launches was not evaluated, and node packages are \
         checked only once nothing is missing; check again after adding these"
    };
    let upstream_hint = if upstream.is_empty() {
        String::new()
    } else {
        format!(
            "\nhint: {} start nodes but are not in the workspace, so their package.xml \
             cannot be edited here: add those packages to your own launch package that \
             includes them instead, and report the missing dependencies upstream",
            upstream.into_iter().collect::<Vec<_>>().join(", ")
        )
    };
    Err(eyre!(
        "{} package(s) this launch needs will not be there:\n{}\n\
         hint: add them as <exec_depend> of the package that launches them \
         (rosup add <pkg> --exec -p <launch package>), then rosup build\
         {upstream_hint}{partial}\n\
         note: plugins named only in parameter files are not covered; check the \
         launch log for \"Failed to load node\" and \"plugin … is not available\"",
        missing.len(),
        lines(&missing).join("\n")
    ))
}

// ── list ──────────────────────────────────────────────────────────────────────

#[derive(clap::Args, Debug)]
pub struct ListOpts {
    /// Only this package
    #[arg(short, long, add = complete::packages())]
    package: Option<String>,
    /// Print JSON: one object per package with all fields
    #[arg(long, conflicts_with = "quiet")]
    json: bool,
    /// Print only names, one per line
    #[arg(short, long)]
    quiet: bool,
}

#[derive(Subcommand, Debug)]
pub enum ListWhat {
    /// Packages with their version, build type and path
    #[command(visible_alias = "packages", alias = "pkg")]
    Pkgs(ListOpts),
    /// Node executables declared in CMakeLists.txt and setup.py / setup.cfg
    #[command(alias = "node")]
    Nodes(ListOpts),
    /// Launch files under each package's launch/ directory
    #[command(alias = "launch")]
    Launches(ListOpts),
}

pub fn cmd_list(what: ListWhat) -> Result<()> {
    let (opts, column) = match &what {
        ListWhat::Pkgs(o) => (o, None),
        ListWhat::Nodes(o) => (o, Some("NODE")),
        ListWhat::Launches(o) => (o, Some("LAUNCH FILE")),
    };
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let project = Project::load_from(&cwd)?;
    let pkgs = list::packages(&project, opts.package.as_deref()).map_err(|e| eyre!("{e}"))?;

    if opts.json {
        println!("{}", serde_json::to_string_pretty(&pkgs)?);
        return Ok(());
    }

    let Some(column) = column else {
        if opts.quiet {
            for p in &pkgs {
                println!("{}", p.name);
            }
            return Ok(());
        }
        let rows: Vec<[String; 4]> = pkgs
            .iter()
            .map(|p| {
                [
                    p.name.clone(),
                    p.version.clone(),
                    p.build_type.clone().unwrap_or_else(|| "-".to_owned()),
                    p.path.clone(),
                ]
            })
            .collect();
        print_table(["NAME", "VERSION", "BUILD TYPE", "PATH"], &rows);
        return Ok(());
    };

    let rows: Vec<[String; 2]> = pkgs
        .iter()
        .flat_map(|p| {
            let items = match what {
                ListWhat::Nodes(_) => &p.nodes,
                _ => &p.launches,
            };
            items.iter().map(|i| [p.name.clone(), i.clone()])
        })
        .collect();
    if opts.quiet {
        for [_, item] in &rows {
            println!("{item}");
        }
    } else if rows.is_empty() {
        let what = match what {
            ListWhat::Nodes(_) => "nodes",
            _ => "launch files",
        };
        println!("No {what} found.");
    } else {
        print_table(["PACKAGE", column], &rows);
    }
    Ok(())
}

fn print_table<const N: usize>(header: [&str; N], rows: &[[String; N]]) {
    let mut widths = header.map(str::len);
    for row in rows {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.len());
        }
    }
    let line = |cells: [&str; N]| {
        let mut out = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == N {
                out.push_str(cell);
            } else {
                out.push_str(&format!("{cell:<w$}  ", w = widths[i]));
            }
        }
        println!("{}", out.trim_end());
    };
    line(header);
    for row in rows {
        line(std::array::from_fn(|i| row[i].as_str()));
    }
}

// ── package scope (build / test) ──────────────────────────────────────────────

/// The packages a `build` / `test` operates on: explicit `-p`, else the
/// workspace member containing the current directory (unless
/// `--workspace`), else everything. Prints the scope to stderr. Without a
/// project, `packages` is returned unchanged (the command reports that).
pub fn package_scope(packages: Vec<String>, workspace: bool) -> Result<Vec<String>> {
    let cwd = std::env::current_dir().wrap_err("failed to get current directory")?;
    let Ok(project) = Project::load_from(&cwd) else {
        return Ok(packages);
    };
    if !packages.is_empty() {
        eprintln!("Scope: {}", packages.join(", "));
        return Ok(packages);
    }
    if project.config.workspace.is_none() {
        return Ok(packages);
    }
    if !workspace && let Some(member) = project.member_at(&cwd).map_err(|e| eyre!("{e}"))? {
        eprintln!("Scope: {member} (current directory; --workspace for all packages)");
        return Ok(vec![member]);
    }
    eprintln!("Scope: workspace");
    Ok(packages)
}
