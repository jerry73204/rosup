//! Repositories of `[[resolve.sources]]` (`docs/dev/design/repositories.md`):
//! loading `.repos` files (local or remote), rosdistro indexes, and git
//! repos into a form the resolver can query in priority order.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tracing::warn;

use super::ResolverError;
use super::repos_file::{self, RepoEntry, ReposFile};
use super::rosdistro::{self, DistroCache};
use crate::config::SourceRepo;

/// What a loaded repository holds.
pub enum Contents {
    /// Package name → repository entry (`.repos` file or git repo).
    Entries(HashMap<String, RepoEntry>),
    /// A rosdistro distribution.
    Index(DistroCache),
}

/// One `[[resolve.sources]]` entry, ready to query.
pub struct LoadedSource {
    pub config: SourceRepo,
    pub contents: Contents,
}

impl LoadedSource {
    pub fn name(&self) -> &str {
        &self.config.name
    }

    /// Whether this repository supplies `pkg`: it holds the package and the
    /// package is in its `packages` scope.
    pub fn provides(&self, pkg: &str) -> bool {
        self.config.in_scope(pkg)
            && match &self.contents {
                Contents::Entries(map) => map.contains_key(pkg),
                Contents::Index(cache) => cache.lookup(pkg).is_some(),
            }
    }
}

/// Where remote `.repos` files are cached.
pub fn remote_cache_dir(cache_root: &Path) -> PathBuf {
    cache_root.join("sources")
}

/// Whether `location` is a remote URL (as opposed to a path or `file://`).
fn is_remote(location: &str) -> bool {
    location.starts_with("http://") || location.starts_with("https://")
}

/// A local path for `location`: paths are relative to `project_root`,
/// `file://` URLs are used as they are.
fn local_path(location: &str, project_root: &Path) -> PathBuf {
    match location.strip_prefix("file://") {
        Some(path) => PathBuf::from(path),
        None => project_root.join(location),
    }
}

/// The local copy of a remote file: fetched when missing, stale (24 h), or
/// `force_refresh`; the cached copy is used offline or when a refresh
/// fails. No copy and no fetch is an error.
pub fn fetch_remote(
    url: &str,
    cache_root: &Path,
    force_refresh: bool,
    offline: bool,
) -> Result<PathBuf, ResolverError> {
    let dir = remote_cache_dir(cache_root);
    let hash = super::store::url_hash(url);
    let path = dir.join(format!("{hash}.repos"));
    let ts = dir.join(format!("{hash}.timestamp"));
    if offline {
        return if path.exists() {
            Ok(path)
        } else {
            Err(ResolverError::RemoteSource {
                url: url.to_owned(),
                detail: "not cached yet and --offline forbids fetching it".to_owned(),
            })
        };
    }
    if path.exists() && !force_refresh && !rosdistro::is_stale(&ts) {
        return Ok(path);
    }
    match rosdistro::read_location(url) {
        Ok(bytes) => {
            std::fs::create_dir_all(&dir)?;
            std::fs::write(&path, bytes)?;
            std::fs::write(dir.join(format!("{hash}.url")), url)?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            std::fs::write(&ts, now.to_string())?;
            Ok(path)
        }
        Err(e) if path.exists() => {
            warn!("could not refresh {url} ({e}); using the cached copy");
            Ok(path)
        }
        Err(e) => Err(ResolverError::RemoteSource {
            url: url.to_owned(),
            detail: e.to_string(),
        }),
    }
}

/// Inputs shared by every repository load.
pub struct LoadContext<'a> {
    pub project_root: &'a Path,
    pub cache_root: &'a Path,
    pub git_cache: &'a Path,
    pub distro: &'a str,
    pub force_refresh: bool,
    pub offline: bool,
    /// Stock rosdistro package → source URL, for `.repos` discovery.
    pub rosdistro_urls: &'a HashMap<String, String>,
}

/// Load every repository of `sources`, in order. A missing local `.repos`
/// file is skipped with a warning; a remote one that cannot be fetched (and
/// is not cached) is an error.
pub fn load_all(
    sources: &[SourceRepo],
    ctx: &LoadContext<'_>,
) -> Result<Vec<LoadedSource>, ResolverError> {
    let mut out = Vec::new();
    for src in sources {
        if let Some(contents) = load_one(src, ctx)? {
            out.push(LoadedSource {
                config: src.clone(),
                contents,
            });
        }
    }
    Ok(out)
}

fn load_one(src: &SourceRepo, ctx: &LoadContext<'_>) -> Result<Option<Contents>, ResolverError> {
    if let Some(location) = &src.repos {
        let path = if is_remote(location) {
            fetch_remote(location, ctx.cache_root, ctx.force_refresh, ctx.offline)?
        } else {
            let path = local_path(location, ctx.project_root);
            if !path.exists() {
                warn!(
                    "repos file not found: {} (source: {})",
                    path.display(),
                    src.name
                );
                return Ok(None);
            }
            path
        };
        let repos = ReposFile::parse(&path, &src.name)?;
        return Ok(Some(entries(&repos, ctx)));
    }
    if let Some(location) = &src.index {
        let index = if is_remote(location) || location.starts_with("file://") {
            location.clone()
        } else {
            ctx.project_root.join(location).display().to_string()
        };
        let distro = src.distro.as_deref().unwrap_or(ctx.distro);
        let cache = DistroCache::load_with(
            ctx.cache_root,
            distro,
            Some(&index),
            ctx.force_refresh,
            ctx.offline,
        )?;
        return Ok(Some(Contents::Index(cache)));
    }
    if let Some(url) = &src.git {
        let version = src
            .rev
            .as_deref()
            .or(src.tag.as_deref())
            .or(src.branch.as_deref())
            .unwrap_or("HEAD")
            .to_owned();
        // Discovered like a one-entry .repos file; the entry's path is the
        // source name, so a repository whose package.xml files cannot be
        // read still provides the package named like the source.
        let repos = ReposFile {
            name: src.name.clone(),
            repos: vec![RepoEntry {
                path: src.name.clone(),
                url: url.clone(),
                version,
            }],
        };
        return Ok(Some(entries(&repos, ctx)));
    }
    Ok(None)
}

fn entries(repos: &ReposFile, ctx: &LoadContext<'_>) -> Contents {
    let index = repos_file::build_package_index(repos, ctx.rosdistro_urls, Some(ctx.git_cache));
    Contents::Entries(
        index
            .into_iter()
            .map(|(pkg, entry)| (pkg, entry.clone()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Serve `body` (or 500 once `fail_after` requests were answered) on a
    /// local port; returns the URL and the request counter.
    fn server(body: &'static str, fail_after: usize) -> (String, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/ports.repos", listener.local_addr().unwrap());
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let n = counter.fetch_add(1, Ordering::SeqCst);
                let reply = if n < fail_after {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                } else {
                    "HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_owned()
                };
                let _ = stream.write_all(reply.as_bytes());
            }
        });
        (url, count)
    }

    #[test]
    fn remote_file_is_cached_refreshed_and_kept_when_refresh_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let (url, count) = server("repositories: {}\n", 1);

        let path = fetch_remote(&url, tmp.path(), false, false).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "repositories: {}\n"
        );
        assert_eq!(count.load(Ordering::SeqCst), 1);

        // Fresh: no request.
        fetch_remote(&url, tmp.path(), false, false).unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 1);

        // Forced refresh fails on the server: the cached copy is used.
        let again = fetch_remote(&url, tmp.path(), true, false).unwrap();
        assert_eq!(again, path);
        assert_eq!(count.load(Ordering::SeqCst), 2);

        // Offline uses the copy without a request.
        fetch_remote(&url, tmp.path(), true, true).unwrap();
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn remote_file_without_copy_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let (url, _) = server("", 0);
        assert!(matches!(
            fetch_remote(&url, tmp.path(), false, false),
            Err(ResolverError::RemoteSource { .. })
        ));
        assert!(matches!(
            fetch_remote("https://example.invalid/x.repos", tmp.path(), false, true),
            Err(ResolverError::RemoteSource { .. })
        ));
    }
}
