//! Git mirrors of release repositories outside `ros2-gbp`. Never prunes:
//! deleted upstream refs stay, and a tag that upstream moved keeps its old
//! commit as `refs/rosup/moved/<tag>/<date>`.
//!
//! The work directory is scratch (a CI runner starts empty), so the mirror
//! itself is the state: a missing local copy is cloned from the push target
//! first, then updated from upstream. Pushes send only the refs that differ
//! from the target, a batch at a time (GitHub rejects or times out on a
//! single push of thousands of refs), and never delete.

use std::collections::BTreeMap;
use std::path::Path;

use rosup_core::registry::{is_ros2_gbp, mirror_name, mirror_url};

/// `ref → commit` of the refs under `prefix` in the bare repo `dir`.
fn refs(dir: &Path, prefix: &str) -> eyre::Result<BTreeMap<String, String>> {
    let out = crate::git(
        dir,
        &["for-each-ref", "--format=%(objectname) %(refname)", prefix],
    )?;
    Ok(out
        .lines()
        .filter_map(|l| l.split_once(' '))
        .map(|(sha, r)| (r.to_owned(), sha.to_owned()))
        .collect())
}

/// Bring the mirror `dir` of `url` up to date. Returns the moved tags.
pub fn update(dir: &Path, url: &str, today: &str) -> eyre::Result<Vec<String>> {
    if !dir.exists() {
        let parent = dir.parent().unwrap_or(Path::new("."));
        std::fs::create_dir_all(parent)?;
        crate::git(
            parent,
            &[
                "clone",
                "--quiet",
                "--bare",
                url,
                &dir.display().to_string(),
            ],
        )?;
        // A bare clone fetches branches; take every tag too.
        crate::git(dir, &["fetch", "--quiet", url, "+refs/tags/*:refs/tags/*"])?;
        return Ok(Vec::new());
    }
    crate::git(
        dir,
        &[
            "fetch",
            "--quiet",
            url,
            "+refs/heads/*:refs/heads/*",
            "+refs/tags/*:refs/rosup/incoming/*",
        ],
    )?;
    let incoming = refs(dir, "refs/rosup/incoming/")?;
    let current = refs(dir, "refs/tags/")?;
    let mut moved = Vec::new();
    for (r, sha) in &incoming {
        let tag = r.trim_start_matches("refs/rosup/incoming/");
        let tag_ref = format!("refs/tags/{tag}");
        match current.get(&tag_ref) {
            Some(old) if old == sha => {}
            Some(old) => {
                crate::git(
                    dir,
                    &[
                        "update-ref",
                        &format!("refs/rosup/moved/{tag}/{today}"),
                        old,
                    ],
                )?;
                crate::git(dir, &["update-ref", &tag_ref, sha])?;
                moved.push(tag.to_owned());
            }
            None => {
                crate::git(dir, &["update-ref", &tag_ref, sha])?;
            }
        }
        crate::git(dir, &["update-ref", "-d", r])?;
    }
    Ok(moved)
}

/// Refs pushed per `git push`.
const PUSH_BATCH: usize = 200;

/// Seed the missing local copy `dir` from the mirror `target`, if it has
/// any refs. Returns whether it did.
fn seed_from_mirror(dir: &Path, target: &str) -> bool {
    let parent = dir.parent().unwrap_or(Path::new("."));
    if std::fs::create_dir_all(parent).is_err() {
        return false;
    }
    let ok = crate::git(
        parent,
        &[
            "clone",
            "--quiet",
            "--mirror",
            target,
            &dir.display().to_string(),
        ],
    )
    .is_ok()
        && refs(dir, "refs/").is_ok_and(|r| !r.is_empty());
    if !ok {
        let _ = std::fs::remove_dir_all(dir);
    }
    ok
}

/// Push every local ref that the target lacks or has at another commit.
fn push_changed(dir: &Path, target: &str) -> eyre::Result<usize> {
    let remote: BTreeMap<String, String> = crate::git(dir, &["ls-remote", target])?
        .lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(sha, r)| (r.to_owned(), sha.to_owned()))
        .collect();
    let mut changed: Vec<String> = refs(dir, "refs/")?
        .into_iter()
        .filter(|(r, sha)| !r.starts_with("refs/rosup/incoming/") && remote.get(r) != Some(sha))
        .map(|(r, _)| r)
        .collect();
    // Branches first, so the target gets a default branch early.
    changed.sort_by_key(|r| !r.starts_with("refs/heads/"));
    for batch in changed.chunks(PUSH_BATCH) {
        let mut args = vec!["push", "--quiet", "--force", target];
        let specs: Vec<String> = batch.iter().map(|r| format!("{r}:{r}")).collect();
        args.extend(specs.iter().map(String::as_str));
        crate::git(dir, &args)?;
    }
    Ok(changed.len())
}

pub fn run(
    caches: &[std::path::PathBuf],
    work: &Path,
    push: Option<&str>,
    today: &str,
    list: bool,
) -> eyre::Result<()> {
    let mut urls = std::collections::BTreeSet::new();
    for cache in caches {
        for (_, release, _) in crate::load_cache(cache)?.release_repos() {
            if !is_ros2_gbp(&release.url) && mirror_name(&release.url).is_some() {
                urls.insert(release.url.trim_end_matches('/').to_owned());
            }
        }
    }
    let mut failed = 0;
    for url in &urls {
        let name = mirror_name(url).expect("filtered above");
        if list {
            println!("{name} {url}");
            continue;
        }
        let dir = work.join(format!("{name}.git"));
        let target = push.map(|p| mirror_url(p, url).expect("third-party URL"));
        if let Some(target) = &target
            && !dir.exists()
        {
            seed_from_mirror(&dir, target);
        }
        match update(&dir, url, today) {
            Ok(moved) => {
                for tag in moved {
                    println!("{name}: tag {tag} moved upstream; old commit kept");
                }
            }
            Err(e) => {
                eprintln!("warning: {name}: {e}");
                failed += 1;
                continue;
            }
        }
        if let Some(target) = &target {
            if let Some(local) = target.strip_prefix("file://")
                && !Path::new(local).exists()
            {
                std::fs::create_dir_all(local)?;
                crate::git(Path::new(local), &["init", "--quiet", "--bare"])?;
            }
            if let Err(e) = push_changed(&dir, target) {
                eprintln!("warning: {name}: {e}");
                failed += 1;
            }
        }
    }
    if !list {
        println!(
            "{} repositories mirrored, {failed} failed",
            urls.len() - failed
        );
    }
    Ok(())
}
