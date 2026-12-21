//! `rosup-index`: the scheduled jobs of the registry metadata overlay
//! (`docs/dev/design/registry-overlay.md`). Every subcommand works on an
//! overlay checkout and a rosdistro distribution cache file; network
//! access is limited to `git` and the Software Heritage API, so the
//! GitHub-specific parts (listing advisories, checking permissions) stay in
//! the workflow and arrive here as files and flags.

mod advisories;
mod archive;
mod keywords;
mod mirror;
mod tags;
mod yank;

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "rosup-index", version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// Arguments every job shares.
#[derive(clap::Args, Clone)]
pub struct Common {
    /// Overlay checkout to write into
    #[arg(long)]
    overlay: PathBuf,
    /// rosdistro distribution cache (`<distro>-cache.yaml`)
    #[arg(long)]
    cache: PathBuf,
    /// ROS distro the cache belongs to
    #[arg(long)]
    distro: String,
}

#[derive(Subcommand)]
enum Command {
    /// Index `<export><rosup><keyword>` / `<category>` of released packages
    Keywords(Common),
    /// Append new release tags and their commits to `recorded/tags/`
    Tags {
        #[command(flatten)]
        common: Common,
        /// Date to record as first seen (default: today, UTC)
        #[arg(long)]
        today: Option<String>,
        /// Write the URLs of repositories with new tags here
        #[arg(long)]
        new_urls: Option<PathBuf>,
    },
    /// Convert GitHub repository security advisories to OSV records
    Advisories {
        #[command(flatten)]
        common: Common,
        /// Directory of `<host>--<org>--<repo>.json` files, each the JSON
        /// array `GET /repos/{org}/{repo}/security-advisories` returns
        #[arg(long)]
        input: PathBuf,
    },
    /// Check a yank pull request: the author must be a maintainer of the
    /// package and have push access to its release repository
    CheckYank {
        #[command(flatten)]
        common: Common,
        /// The changed yank file, relative to the overlay
        #[arg(long)]
        file: PathBuf,
        /// Verified email addresses of the pull request author
        #[arg(long = "author-email", required = true)]
        author_emails: Vec<String>,
        /// The author has push access to the release repository
        #[arg(long)]
        push_access: bool,
    },
    /// Mirror release repositories outside ros2-gbp, keeping moved tags
    Mirror {
        /// rosdistro distribution caches to take repositories from
        #[arg(long = "cache", required = true)]
        caches: Vec<PathBuf>,
        /// Local working directory of the mirrors
        #[arg(long)]
        work: PathBuf,
        /// Push URL pattern with `{host}`, `{org}`, `{repo}` (`file://`
        /// targets are created when missing); without it nothing is pushed
        #[arg(long)]
        push: Option<String>,
        /// Date for `refs/rosup/moved/<tag>/<date>` (default: today, UTC)
        #[arg(long)]
        today: Option<String>,
        /// Only print the mirror names
        #[arg(long)]
        list: bool,
    },
    /// Print `<host>--<org>--<repo> <url>` of every source and release
    /// repository (for listing GitHub advisories)
    Repos {
        /// rosdistro distribution caches
        #[arg(long = "cache", required = true)]
        caches: Vec<PathBuf>,
    },
    /// Print the release repository URL of a package
    ReleaseUrl {
        #[arg(long)]
        cache: PathBuf,
        #[arg(long)]
        package: String,
    },
    /// Ask Software Heritage to archive repositories (Save Code Now)
    Archive {
        /// File with one repository URL per line
        #[arg(long)]
        urls: PathBuf,
        /// Queue of URLs not yet sent (rate limit): read first, then
        /// rewritten with what is still unsent
        #[arg(long)]
        pending: Option<PathBuf>,
    },
}

fn main() -> eyre::Result<()> {
    match Cli::parse().command {
        Command::Keywords(c) => keywords::run(&c),
        Command::Tags {
            common,
            today,
            new_urls,
        } => tags::run(
            &common,
            &today.unwrap_or_else(today_utc),
            new_urls.as_deref(),
        ),
        Command::Advisories { common, input } => advisories::run(&common, &input),
        Command::CheckYank {
            common,
            file,
            author_emails,
            push_access,
        } => yank::run(&common, &file, &author_emails, push_access),
        Command::Mirror {
            caches,
            work,
            push,
            today,
            list,
        } => mirror::run(
            &caches,
            &work,
            push.as_deref(),
            &today.unwrap_or_else(today_utc),
            list,
        ),
        Command::Archive { urls, pending } => archive::run(&urls, pending.as_deref()),
        Command::ReleaseUrl { cache, package } => {
            let cache = load_cache(&cache)?;
            let url = cache
                .lookup(&package)
                .and_then(|s| s.release.as_ref())
                .map(|r| r.url.clone())
                .ok_or_else(|| eyre::eyre!("{package} has no release"))?;
            println!("{url}");
            Ok(())
        }
        Command::Repos { caches } => {
            let mut all = std::collections::BTreeMap::new();
            for cache in &caches {
                let cache = load_cache(cache)?;
                for pkg in cache.all_packages() {
                    let Some(src) = cache.lookup(&pkg) else {
                        continue;
                    };
                    let urls = std::iter::once(src.url.clone())
                        .chain(src.release.iter().map(|r| r.url.clone()));
                    for url in urls {
                        if let Some(name) = rosup_core::registry::mirror_name(&url) {
                            all.insert(name, url);
                        }
                    }
                }
            }
            for (name, url) in all {
                println!("{name} {url}");
            }
            Ok(())
        }
    }
}

/// Today's date (UTC) as `YYYY-MM-DD`.
pub fn today_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Load the distribution cache of `common`.
pub fn load_cache(
    path: &std::path::Path,
) -> eyre::Result<rosup_core::resolver::rosdistro::DistroCache> {
    rosup_core::resolver::rosdistro::DistroCache::from_file(path)
        .map_err(|e| eyre::eyre!("{}: {e}", path.display()))
}

/// Write `text` to `path`, creating parent directories.
pub fn write(path: &std::path::Path, text: &str) -> eyre::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)?;
    Ok(())
}

/// Run git, returning stdout.
pub fn git(cwd: &std::path::Path, args: &[&str]) -> eyre::Result<String> {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()?;
    if !out.status.success() {
        eyre::bail!(
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}
