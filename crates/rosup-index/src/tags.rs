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

pub fn run(c: &Common, today: &str, new_urls: Option<&std::path::Path>) -> eyre::Result<()> {
    let cache = crate::load_cache(&c.cache)?;
    let prefix = format!("release/{}/", c.distro);
    let mut changed_urls = Vec::new();
    let mut added_total = 0;
    for (repo, release, _) in cache.release_repos() {
        let remote = match ls_remote_tags(&release.url, &prefix) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("warning: {repo}: {e}");
                continue;
            }
        };
        let path = tag_record_path(&c.overlay, &c.distro, &repo);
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
