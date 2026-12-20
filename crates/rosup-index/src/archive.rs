//! Software Heritage "Save Code Now" requests, so every released version
//! has a copy outside GitHub. `SWH_TOKEN` (optional) raises the rate limit.
//!
//! Each URL is sent once per run. At the first `429 Too Many Requests` the
//! job stops sending; with `--pending`, what was not sent is kept in that
//! file and sent first on the next run.

use std::collections::BTreeSet;
use std::path::Path;

fn read_urls(path: &Path) -> eyre::Result<Vec<String>> {
    Ok(std::fs::read_to_string(path)?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect())
}

pub fn run(urls: &Path, pending: Option<&Path>) -> eyre::Result<()> {
    let api = rosup_core::resolver::fallback::swh_api();
    let client = reqwest::blocking::Client::builder()
        .user_agent("rosup-index")
        .build()?;
    let token = std::env::var("SWH_TOKEN").ok().filter(|t| !t.is_empty());

    // Queued URLs first, then today's, each once.
    let mut seen = BTreeSet::new();
    let mut queue = Vec::new();
    let queued = match pending {
        Some(p) if p.exists() => read_urls(p)?,
        _ => Vec::new(),
    };
    for url in queued.into_iter().chain(read_urls(urls)?) {
        if seen.insert(url.clone()) {
            queue.push(url);
        }
    }

    let (mut ok, mut failed) = (0, 0);
    let mut sent = 0;
    for url in &queue {
        let mut req = client.post(format!("{api}/origin/save/git/url/{url}/"));
        if let Some(t) = &token {
            req = req.bearer_auth(t);
        }
        match req.send() {
            Ok(resp) if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS => {
                eprintln!("warning: rate limited by Software Heritage; stopping");
                break;
            }
            Ok(resp) if resp.status().is_success() => ok += 1,
            Ok(resp) => {
                eprintln!("warning: {url}: HTTP {}", resp.status());
                failed += 1;
            }
            Err(e) => {
                eprintln!("warning: {url}: {e}");
                failed += 1;
            }
        }
        sent += 1;
    }
    let left = &queue[sent..];
    if let Some(p) = pending {
        if left.is_empty() {
            if p.exists() {
                std::fs::remove_file(p)?;
            }
        } else {
            if let Some(dir) = p.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(p, left.join("\n") + "\n")?;
        }
    }
    println!(
        "{ok} save request(s) sent, {failed} failed, {} left for the next run",
        left.len()
    );
    Ok(())
}
