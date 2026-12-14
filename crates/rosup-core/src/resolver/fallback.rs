//! Where else a source repository can be fetched from when its own URL
//! fails (`registry-overlay.md`, "Source availability"): the registry
//! overlay's mirror of third-party release repositories, then Software
//! Heritage by commit. Git commit hashes verify the content, so a fallback
//! cannot substitute different code for a pinned commit.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Alternatives for one repository.
#[derive(Debug, Clone, Default)]
pub struct Fallback {
    /// Mirror URLs, tried in order.
    pub mirrors: Vec<String>,
    /// Commit to restore from Software Heritage when every URL fails
    /// (only known for pinned commits).
    pub commit: Option<String>,
}

/// Software Heritage API root: `ROSUP_SWH_API`, else the public archive.
pub fn swh_api() -> String {
    std::env::var("ROSUP_SWH_API")
        .unwrap_or_else(|_| "https://archive.softwareheritage.org/api/1".to_owned())
}

#[derive(Debug, serde::Deserialize)]
struct VaultStatus {
    status: String,
    #[serde(default)]
    fetch_url: Option<String>,
    #[serde(default)]
    progress_message: Option<String>,
}

/// Ask the Software Heritage vault for a bare git repository holding
/// `commit` (`swh:1:rev:<commit>`), wait until it is ready, download and
/// unpack it under `work`. Returns the unpacked bare repository.
///
/// Waiting is bounded by `ROSUP_SWH_TIMEOUT` seconds (default 600), polling
/// every `ROSUP_SWH_POLL` seconds (default 5).
pub fn swh_bare_repo(commit: &str, work: &Path) -> Result<PathBuf, String> {
    let secs = |var: &str, default: u64| {
        std::env::var(var)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let timeout = Duration::from_secs(secs("ROSUP_SWH_TIMEOUT", 600));
    let poll = Duration::from_secs(secs("ROSUP_SWH_POLL", 5));
    let api = swh_api();
    let url = format!("{api}/vault/git-bare/swh:1:rev:{commit}/");
    let client = reqwest::blocking::Client::builder()
        .user_agent("rosup")
        .build()
        .map_err(|e| e.to_string())?;

    let started = Instant::now();
    let mut status: VaultStatus = client
        .post(&url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .and_then(reqwest::blocking::Response::text)
        .map_err(|e| format!("Software Heritage vault request failed: {e}"))
        .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))?;
    while status.status != "done" {
        if status.status == "failed" {
            return Err(format!(
                "Software Heritage could not provide {commit}: {}",
                status.progress_message.unwrap_or_default()
            ));
        }
        if started.elapsed() > timeout {
            return Err(format!(
                "Software Heritage did not provide {commit} within {}s",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(poll);
        status = client
            .get(&url)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::text)
            .map_err(|e| format!("Software Heritage vault status failed: {e}"))
            .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))?;
    }
    let fetch = status
        .fetch_url
        .unwrap_or_else(|| format!("{api}/vault/git-bare/swh:1:rev:{commit}/raw/"));
    let fetch = if fetch.starts_with('/') {
        // Relative to the API host.
        let host_end = api
            .find("://")
            .and_then(|i| api[i + 3..].find('/').map(|j| i + 3 + j))
            .unwrap_or(api.len());
        format!("{}{fetch}", &api[..host_end])
    } else {
        fetch
    };
    let bytes = client
        .get(&fetch)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .and_then(reqwest::blocking::Response::bytes)
        .map_err(|e| format!("Software Heritage download failed: {e}"))?;

    std::fs::create_dir_all(work).map_err(|e| e.to_string())?;
    let archive = work.join("swh.tar.gz");
    std::fs::write(&archive, &bytes).map_err(|e| e.to_string())?;
    let status = std::process::Command::new("tar")
        .args(["-xzf", "swh.tar.gz"])
        .current_dir(work)
        .status()
        .map_err(|e| format!("tar: {e}"))?;
    if !status.success() {
        return Err("could not unpack the Software Heritage archive".to_owned());
    }
    std::fs::read_dir(work)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir() && p.extension().is_some_and(|e| e == "git"))
        .ok_or_else(|| "the Software Heritage archive holds no bare repository".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::process::Command;

    /// A tiny HTTP server answering the vault endpoints from a script of
    /// (method+path prefix, status, body) responses. Returns the base URL.
    fn serve(responses: Vec<(&'static str, u16, Vec<u8>)>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut queue = responses.into_iter();
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                // Drain headers.
                let mut len = 0usize;
                loop {
                    let mut h = String::new();
                    reader.read_line(&mut h).unwrap();
                    if let Some(v) = h.to_lowercase().strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap_or(0);
                    }
                    if h == "\r\n" || h.is_empty() {
                        break;
                    }
                }
                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();
                let Some((expect, code, payload)) = queue.next() else {
                    break;
                };
                assert!(line.starts_with(expect), "{line} vs {expect}");
                let head = format!(
                    "HTTP/1.1 {code} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                stream.write_all(head.as_bytes()).unwrap();
                stream.write_all(&payload).unwrap();
            }
        });
        format!("http://{addr}/api/1")
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[test]
    fn vault_cook_poll_download_unpack() {
        let tmp = tempfile::TempDir::new().unwrap();
        // A bare repo with one commit, packed like the vault does.
        let src = tmp.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        git(&src, &["init", "-q"]);
        std::fs::write(src.join("f"), "x").unwrap();
        git(&src, &["add", "."]);
        git(&src, &["commit", "-qm", "c"]);
        let sha = git(&src, &["rev-parse", "HEAD"]);
        let packdir = tmp.path().join("pack");
        std::fs::create_dir_all(&packdir).unwrap();
        let bare_name = format!("swh:1:rev:{sha}.git");
        git(
            tmp.path(),
            &["clone", "-q", "--bare", "src", &format!("pack/{bare_name}")],
        );
        let tgz = tmp.path().join("bundle.tar.gz");
        assert!(
            Command::new("tar")
                .args(["-czf", tgz.to_str().unwrap(), &bare_name])
                .current_dir(&packdir)
                .status()
                .unwrap()
                .success()
        );
        let tar_bytes = std::fs::read(&tgz).unwrap();

        let path = format!("/api/1/vault/git-bare/swh:1:rev:{sha}/");
        let api = serve(vec![
            (
                "POST /api/1/vault/git-bare/",
                200,
                br#"{"status":"pending"}"#.to_vec(),
            ),
            (
                "GET /api/1/vault/git-bare/",
                200,
                format!(r#"{{"status":"done","fetch_url":"{path}raw/"}}"#).into_bytes(),
            ),
            ("GET /api/1/vault/git-bare/", 200, tar_bytes),
        ]);
        // SAFETY: tests in this module do not read these variables
        // concurrently.
        unsafe {
            std::env::set_var("ROSUP_SWH_API", &api);
            std::env::set_var("ROSUP_SWH_POLL", "0");
        }
        let bare = swh_bare_repo(&sha, &tmp.path().join("work")).unwrap();
        assert!(bare.ends_with(&bare_name));
        assert_eq!(
            git(&bare, &["rev-parse", &format!("{sha}^{{commit}}")]),
            sha
        );
    }
}
