//! Git mirrors of release repositories outside `ros2-gbp`. Never prunes:
//! deleted upstream refs stay, and a tag that upstream moved keeps its old
//! commit as `refs/rosup/moved/<tag>/<date>`.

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
        if let Some(pattern) = push {
            let target = mirror_url(pattern, url).expect("third-party URL");
            if let Some(local) = target.strip_prefix("file://")
                && !Path::new(local).exists()
            {
                std::fs::create_dir_all(local)?;
                crate::git(Path::new(local), &["init", "--quiet", "--bare"])?;
            }
            if let Err(e) = crate::git(&dir, &["push", "--quiet", "--mirror", &target]) {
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
