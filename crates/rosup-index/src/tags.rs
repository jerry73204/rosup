//! `recorded/tags/<distro>/<repo>.toml`: the commit each release tag
//! pointed to when first seen. Append-only: an existing entry is never
//! changed, so a moved tag shows up as a mismatch in rosup.

use std::collections::BTreeMap;

use rosup_core::registry::{TagEntry, TagRecord, tag_record_path};

use crate::Common;

/// `tag → commit` of `refs/tags/<prefix>*` on `url` (annotated tags
/// resolved to their commit).
pub fn ls_remote_tags(url: &str, prefix: &str) -> eyre::Result<BTreeMap<String, String>> {
    let pattern = format!("refs/tags/{prefix}*");
    let out = crate::git(
        &std::env::temp_dir(),
        &["ls-remote", "--tags", url, &pattern],
    )?;
    let mut tags = BTreeMap::new();
    let mut peeled = BTreeMap::new();
    for line in out.lines() {
        let Some((sha, r)) = line.split_once('\t') else {
            continue;
        };
        let Some(tag) = r.strip_prefix("refs/tags/") else {
            continue;
        };
        if let Some(base) = tag.strip_suffix("^{}") {
            peeled.insert(base.to_owned(), sha.to_owned());
        } else {
            tags.insert(tag.to_owned(), sha.to_owned());
        }
    }
    tags.extend(peeled);
    Ok(tags)
}

/// Parallel `git ls-remote` calls: they are network round trips, and a
/// distro has hundreds of release repositories.
const JOBS: usize = 8;

type Tags = eyre::Result<BTreeMap<String, String>>;

/// [`ls_remote_tags`] of every URL, `jobs` at a time, in input order.
fn ls_remote_all(urls: &[&str], prefix: &str, jobs: usize) -> Vec<Tags> {
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: Vec<std::sync::Mutex<Option<Tags>>> =
        urls.iter().map(|_| std::sync::Mutex::new(None)).collect();
    std::thread::scope(|scope| {
        for _ in 0..jobs.max(1) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(url) = urls.get(i) else { break };
                    // Retry transient failures (DNS, resets) with backoff:
                    // `ROSUP_INDEX_RETRY_WAIT` seconds (default 2), then 4x.
                    let base: u64 = std::env::var("ROSUP_INDEX_RETRY_WAIT")
                        .ok()
                        .and_then(|v| v.parse().ok())
                        .unwrap_or(2);
                    let mut result = ls_remote_tags(url, prefix);
                    for wait in [base, 4 * base] {
                        if result.is_ok() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(wait));
                        result = ls_remote_tags(url, prefix);
                    }
                    *results[i].lock().unwrap() = Some(result);
                }
            });
        }
    });
    results
        .into_iter()
        .map(|m| m.into_inner().unwrap().expect("every index is visited"))
        .collect()
}

pub fn run(c: &Common, today: &str, new_urls: Option<&std::path::Path>) -> eyre::Result<()> {
    let cache = crate::load_cache(&c.cache)?;
    let prefix = format!("release/{}/", c.distro);
    let mut changed_urls = Vec::new();
    let mut added_total = 0;
    let repos = cache.release_repos();
    let urls: Vec<&str> = repos.iter().map(|(_, r, _)| r.url.as_str()).collect();
    let listed = ls_remote_all(&urls, &prefix, JOBS);
    for ((repo, release, _), remote) in repos.iter().zip(listed) {
        let remote = match remote {
            Ok(t) => t,
            Err(e) => {
                eprintln!("warning: {repo}: {e}");
                continue;
            }
        };
        let path = tag_record_path(&c.overlay, &c.distro, repo);
        let mut record: TagRecord = if path.exists() {
            toml::from_str(&std::fs::read_to_string(&path)?)?
        } else {
            TagRecord {
                url: release.url.clone(),
                tags: BTreeMap::new(),
            }
        };
        let mut added = 0;
        for (tag, commit) in remote {
            if record.tags.contains_key(&tag) {
                continue;
            }
            record.tags.insert(
                tag,
                TagEntry {
                    commit,
                    seen: today.to_owned(),
                },
            );
            added += 1;
        }
        if added > 0 {
            crate::write(&path, &toml::to_string(&record)?)?;
            changed_urls.push(release.url.clone());
            added_total += added;
        }
    }
    println!(
        "{added_total} new tag(s) in {} repositories",
        changed_urls.len()
    );
    if let Some(out) = new_urls {
        crate::write(out, &changed_urls.join("\n"))?;
    }
    Ok(())
}
