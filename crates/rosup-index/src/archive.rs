//! Software Heritage "Save Code Now" requests, so every released version
//! has a copy outside GitHub. `SWH_TOKEN` (optional) raises the rate limit.

use std::path::Path;

pub fn run(urls: &Path) -> eyre::Result<()> {
    let api = rosup_core::resolver::fallback::swh_api();
    let client = reqwest::blocking::Client::builder()
        .user_agent("rosup-index")
        .build()?;
    let token = std::env::var("SWH_TOKEN").ok().filter(|t| !t.is_empty());
    let mut ok = 0;
    let mut failed = 0;
    for url in std::fs::read_to_string(urls)?
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
    {
        let mut req = client.post(format!("{api}/origin/save/git/url/{url}/"));
        if let Some(t) = &token {
            req = req.bearer_auth(t);
        }
        match req
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
        {
            Ok(_) => ok += 1,
            Err(e) => {
                eprintln!("warning: {url}: {e}");
                failed += 1;
            }
        }
    }
    println!("{ok} save request(s) sent, {failed} failed");
    Ok(())
}
