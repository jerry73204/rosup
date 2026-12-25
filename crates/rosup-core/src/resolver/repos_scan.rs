//! Discovery of the packages in the repositories of a `.repos` file (or a
//! `git` source), at a pinned commit (`repositories.md`, "`.repos`
//! repositories").
//!
//! - [`resolve_commit`] turns an entry's `version` into a commit: a 40-hex
//!   SHA as is, a tag or branch through `git ls-remote`, cached for a day.
//! - [`scan`] fetches the commit without file contents, checks out only the
//!   `package.xml` files and colcon's ignore markers (one batched fetch),
//!   and records every package: name, path, version, `package.xml` text.
//!   The result is cached per (URL, commit) and never refreshed: a commit
//!   does not change.
//! - [`scan_all`] does both for many repositories in parallel.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use super::store::url_hash;

/// A package found in a repository.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ScannedPackage {
    pub name: String,
    /// Directory of the package in the repository (`""`: the root).
    pub path: String,
    pub version: String,
    /// The `package.xml` text, for dependencies.
    pub xml: String,
}

/// The packages of one repository at one commit.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RepoScan {
    pub url: String,
    pub commit: String,
    pub packages: Vec<ScannedPackage>,
}

/// Where scans and resolved refs are cached, and whether the network may
/// be used.
#[derive(Debug, Clone)]
pub struct ScanContext {
    /// `<cache>/repos-scan`.
    pub dir: PathBuf,
    pub force_refresh: bool,
    pub offline: bool,
}

/// One repository to scan: its URL, its `version` as written, and a commit
/// pinned by `rosup.lock` (used instead of resolving `version`).
#[derive(Debug, Clone)]
pub struct ScanRequest {
    pub url: String,
    pub version: String,
    pub pinned: Option<String>,
}

/// Files a scan checks out: manifests and the markers that hide packages.
const SPARSE_PATTERNS: &str = "package.xml\nCOLCON_IGNORE\nAMENT_IGNORE\nCATKIN_IGNORE\n";

/// How long a resolved tag or branch is trusted, like remote `.repos` files.
const REF_TTL_SECS: u64 = 24 * 60 * 60;

/// Whether `version` names a commit (40 hex digits).
pub fn is_commit(version: &str) -> bool {
    version.len() == 40 && version.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The commit `version` of `url` points at.
pub fn resolve_commit(url: &str, version: &str, ctx: &ScanContext) -> Result<String, String> {
    resolve_ref(url, version, ctx).map(|(commit, _)| commit)
}

/// The commit `version` of `url` points at, and whether `version` is a
/// branch (it moves; only the lock pins it).
pub fn resolve_ref(url: &str, version: &str, ctx: &ScanContext) -> Result<(String, bool), String> {
    if is_commit(version) {
        return Ok((version.to_ascii_lowercase(), false));
    }
    let cached = ctx
        .dir
        .join("refs")
        .join(url_hash(&format!("{url}#{version}")));
    let read_cached = || -> Option<(String, u64, bool)> {
        let text = std::fs::read_to_string(&cached).ok()?;
        let mut lines = text.lines();
        let commit = lines.next()?.to_owned();
        let at = lines.next()?.parse().ok()?;
        let branch = lines.next() == Some("branch");
        Some((commit, at, branch))
    };
    let now = now_secs();
    if let Some((commit, at, branch)) = read_cached() {
        if ctx.offline || (!ctx.force_refresh && now.saturating_sub(at) < REF_TTL_SECS) {
            return Ok((commit, branch));
        }
    } else if ctx.offline {
        return Err(format!(
            "{version} of {url} is not resolved yet and --offline forbids asking the remote"
        ));
    }
    let resolved = ls_remote(url, version);
    match resolved {
        Ok((commit, branch)) => {
            if let Some(parent) = cached.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let kind = if branch { "branch" } else { "tag" };
            let _ = std::fs::write(&cached, format!("{commit}\n{now}\n{kind}\n"));
            Ok((commit, branch))
        }
        // A remote that cannot be reached right now: the last answer.
        Err(e) => read_cached().map(|(c, _, b)| (c, b)).ok_or(e),
    }
}

/// `git ls-remote <url> <version>`: a peeled tag, else the tag, else the
/// branch of that name.
fn ls_remote(url: &str, version: &str) -> Result<(String, bool), String> {
    let out = Command::new("git")
        .args(["ls-remote", url, version])
        .output()
        .map_err(|e| format!("git ls-remote {url}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git ls-remote {url} {version}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let refs: Vec<(&str, &str)> = text
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(sha, name)| (sha.trim(), name.trim()))
        .collect();
    let wanted = [
        format!("refs/tags/{version}^{{}}"),
        format!("refs/tags/{version}"),
        format!("refs/heads/{version}"),
        version.to_owned(),
    ];
    wanted
        .iter()
        .find_map(|w| refs.iter().find(|(_, name)| name == w))
        .map(|(sha, name)| ((*sha).to_owned(), name.starts_with("refs/heads/")))
        .ok_or_else(|| format!("{version} is neither a tag nor a branch of {url}"))
}

fn scan_file(ctx: &ScanContext, url: &str, commit: &str) -> PathBuf {
    ctx.dir.join(format!("{}-{commit}.json", url_hash(url)))
}

/// The packages of `url` at `commit`, from the cache or a fresh scan.
/// `version` is fetched instead of the commit when the server refuses to
/// serve a commit by its id.
pub fn scan(url: &str, version: &str, commit: &str, ctx: &ScanContext) -> Result<RepoScan, String> {
    let file = scan_file(ctx, url, commit);
    if let Some(scan) = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_json::from_str::<RepoScan>(&t).ok())
    {
        return Ok(scan);
    }
    if ctx.offline {
        return Err(format!(
            "{url} at {commit} is not scanned yet and --offline forbids fetching it"
        ));
    }
    let work =
        ctx.dir
            .join("tmp")
            .join(format!("{}-{commit}-{}", url_hash(url), std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let result = fetch_and_scan(url, version, commit, &work);
    let _ = std::fs::remove_dir_all(&work);
    let packages = result?;
    let scan = RepoScan {
        url: url.to_owned(),
        commit: commit.to_owned(),
        packages,
    };
    if let Ok(text) = serde_json::to_string(&scan) {
        let _ = std::fs::create_dir_all(&ctx.dir);
        // Write then rename, so a concurrent reader never sees half a file.
        let tmp = file.with_extension(format!("json.{}", std::process::id()));
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &file);
        }
    }
    Ok(scan)
}

fn git(dir: &Path, args: &[&str]) -> Result<(), String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| format!("git {}: {e}", args.join(" ")))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn fetch_and_scan(
    url: &str,
    version: &str,
    commit: &str,
    work: &Path,
) -> Result<Vec<ScannedPackage>, String> {
    std::fs::create_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))?;
    git(work, &["init", "--quiet"])?;
    git(work, &["remote", "add", "origin", url])?;
    git(work, &["config", "core.sparseCheckout", "true"])?;
    let info = work.join(".git/info");
    std::fs::create_dir_all(&info).map_err(|e| format!("{}: {e}", info.display()))?;
    std::fs::write(info.join("sparse-checkout"), SPARSE_PATTERNS)
        .map_err(|e| format!("{}: {e}", info.display()))?;
    let fetch = |what: &str| {
        git(
            work,
            &[
                "fetch",
                "--quiet",
                "--depth",
                "1",
                "--filter=blob:none",
                "origin",
                what,
            ],
        )
    };
    if let Err(by_id) = fetch(commit) {
        // Some servers only serve advertised refs: fetch the tag or branch,
        // which must still be the pinned commit.
        if version == commit || fetch(version).is_err() {
            return Err(by_id);
        }
        let head = Command::new("git")
            .args(["rev-parse", "FETCH_HEAD"])
            .current_dir(work)
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
            .unwrap_or_default();
        if head != commit {
            return Err(format!(
                "{url} does not serve commit {commit}, and {version} is now {head}"
            ));
        }
    }
    git(work, &["checkout", "--quiet", commit])?;
    // A package at the root is the whole repository (packages do not nest).
    let dirs = if work.join("package.xml").exists() {
        vec![".".to_owned()]
    } else {
        crate::init::colcon_scan(work, &[]).map_err(|e| e.to_string())?
    };
    let mut packages = Vec::new();
    for dir in dirs {
        let xml_path = work.join(&dir).join("package.xml");
        let Ok(xml) = std::fs::read_to_string(&xml_path) else {
            continue;
        };
        let Ok(manifest) = crate::package_xml::parse_str(&xml, &xml_path) else {
            tracing::warn!("{url}: cannot parse {dir}/package.xml");
            continue;
        };
        let path = match dir.as_str() {
            "." => String::new(),
            d => d.trim_start_matches("./").to_owned(),
        };
        packages.push(ScannedPackage {
            name: manifest.name,
            path,
            version: manifest.version,
            xml,
        });
    }
    packages.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(packages)
}

/// Resolve and scan every request, several at a time. Results are in the
/// order of `requests`, with whether `version` was resolved as a branch.
pub fn scan_all(
    requests: &[ScanRequest],
    ctx: &ScanContext,
) -> Vec<Result<(RepoScan, bool), String>> {
    const WORKERS: usize = 8;
    let next = std::sync::atomic::AtomicUsize::new(0);
    type Slot = std::sync::Mutex<Option<Result<(RepoScan, bool), String>>>;
    let results: Vec<Slot> = requests
        .iter()
        .map(|_| std::sync::Mutex::new(None))
        .collect();
    std::thread::scope(|s| {
        for _ in 0..WORKERS.min(requests.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(req) = requests.get(i) else { break };
                    let result = match &req.pinned {
                        Some(c) => Ok((c.clone(), false)),
                        None => resolve_ref(&req.url, &req.version, ctx),
                    }
                    .and_then(|(commit, branch)| {
                        scan(&req.url, &req.version, &commit, ctx).map(|s| (s, branch))
                    });
                    if let Ok(mut slot) = results[i].lock() {
                        *slot = Some(result);
                    }
                }
            });
        }
    });
    results
        .into_iter()
        .map(|m| {
            m.into_inner()
                .ok()
                .flatten()
                .unwrap_or_else(|| Err("scan did not run".to_owned()))
        })
        .collect()
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_commits() {
        assert!(is_commit("0123456789abcdef0123456789abcdef01234567"));
        assert!(!is_commit("0.53.2"));
        assert!(!is_commit("humble"));
        assert!(!is_commit("0123456789abcdef"));
    }

    /// A real repository: scan finds every package with colcon's rules and
    /// caches the result per commit.
    #[test]
    fn scans_a_local_repository() {
        let tmp = tempfile::TempDir::new().unwrap();
        let repo = tmp.path().join("repo");
        let run = |args: &[&str]| {
            let st = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?}");
        };
        crate::test_helpers::copy_fixture_dir("workspaces/repos_scan", &repo);
        run(&["init", "--quiet"]);
        run(&["config", "uploadpack.allowFilter", "true"]);
        run(&["config", "uploadpack.allowAnySHA1InWant", "true"]);
        run(&["add", "-A"]);
        run(&["commit", "--quiet", "-m", "init"]);
        run(&["tag", "1.0.0"]);
        let ctx = ScanContext {
            dir: tmp.path().join("scan"),
            force_refresh: false,
            offline: false,
        };
        let url = format!("file://{}", repo.display());
        let commit = resolve_commit(&url, "1.0.0", &ctx).unwrap();
        assert!(is_commit(&commit));
        let scan = scan(&url, "1.0.0", &commit, &ctx).unwrap();
        let names: Vec<(&str, &str)> = scan
            .packages
            .iter()
            .map(|p| (p.name.as_str(), p.path.as_str()))
            .collect();
        // `ignored/` has a COLCON_IGNORE marker.
        assert_eq!(names, [("pkg_b", "group/pkg_b"), ("pkg_a", "pkg_a")]);
        assert!(scan.packages[0].xml.contains("<depend>pkg_a</depend>"));

        // Cached: an offline scan of the same commit works.
        let offline = ScanContext {
            offline: true,
            ..ctx.clone()
        };
        assert_eq!(super::scan(&url, "1.0.0", &commit, &offline).unwrap(), scan);
        assert_eq!(resolve_commit(&url, "1.0.0", &offline).unwrap(), commit);
    }
}
