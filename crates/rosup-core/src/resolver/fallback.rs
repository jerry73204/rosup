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

/// Restore the single commit `commit` from Software Heritage into a new
/// shallow bare repository under `work`, verified against its hash.
/// Returns the repository; its branch `main` points at `commit`.
///
/// The vault's whole-history export (`git-bare`) is not used: it fails on
/// every bloom release repository, whose orphan branches start with an
/// empty-tree commit that the archive does not export. Instead:
///
/// 1. the revision's directory (`/revision/<commit>/`) is cooked as a
///    tarball (`/vault/flat/swh:1:dir:<dir>/`) and unpacked;
/// 2. its files are written as a git tree, which must hash to that
///    directory;
/// 3. the raw commit object (`/raw/swh:1:rev:<commit>/`) is written, which
///    must hash to `commit`; its parents are marked shallow.
///
/// Waiting for the vault is bounded by `ROSUP_SWH_TIMEOUT` seconds
/// (default 600), polling every `ROSUP_SWH_POLL` seconds (default 5).
pub fn swh_bare_repo(commit: &str, work: &Path) -> Result<PathBuf, String> {
    let _ = std::fs::remove_dir_all(work);
    let api = swh_api();
    let client = reqwest::blocking::Client::builder()
        .user_agent("rosup")
        .build()
        .map_err(|e| e.to_string())?;
    let get = |url: &str| {
        client
            .get(url)
            .send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::bytes)
            .map_err(|e| format!("Software Heritage request {url} failed: {e}"))
    };

    #[derive(serde::Deserialize)]
    struct Revision {
        directory: String,
    }
    let revision: Revision = serde_json::from_slice(&get(&format!("{api}/revision/{commit}/"))?)
        .map_err(|e| format!("Software Heritage revision {commit}: {e}"))?;
    let dir = revision.directory;

    // Files of the commit.
    let tarball = cook(&client, &api, &format!("swh:1:dir:{dir}"))?;
    let files = work.join("files");
    std::fs::create_dir_all(&files).map_err(|e| e.to_string())?;
    std::fs::write(work.join("flat.tar.gz"), &get(&tarball)?).map_err(|e| e.to_string())?;
    run(work, "tar", &["-xzf", "flat.tar.gz", "-C", "files"])?;
    let root = files.join(format!("swh:1:dir:{dir}"));

    // A scratch repository; info/attributes overrides any in-tree
    // .gitattributes so files are stored byte for byte.
    let repo = work.join("rev.git");
    let repo_s = repo.display().to_string();
    run(work, "git", &["init", "--quiet", "--bare", &repo_s])?;
    std::fs::write(
        repo.join("info/attributes"),
        "* -text -filter -ident -eol\n",
    )
    .map_err(|e| e.to_string())?;
    let index = work.join("index").display().to_string();
    let git_dir = format!("--git-dir={repo_s}");
    let tree_dir = format!("--work-tree={}", root.display());
    let with_index = |args: &[&str]| -> Result<String, String> {
        let mut full = vec![
            "-c",
            "core.autocrlf=false",
            git_dir.as_str(),
            tree_dir.as_str(),
        ];
        full.extend_from_slice(args);
        let out = std::process::Command::new("git")
            .args(&full)
            .env("GIT_INDEX_FILE", &index)
            .output()
            .map_err(|e| format!("git: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    with_index(&["add", "--all", "--force", "."])?;
    let tree = with_index(&["write-tree"])?;
    if tree != dir {
        return Err(format!(
            "the files Software Heritage returned for {commit} hash to tree {tree}, not {dir}"
        ));
    }

    // The commit object itself: `commit <size>\0<body>`.
    let raw = get(&format!("{api}/raw/swh:1:rev:{commit}/"))?;
    let body = raw
        .iter()
        .position(|&b| b == 0)
        .map_or(&raw[..], |i| &raw[i + 1..]);
    let body_file = work.join("commit");
    std::fs::write(&body_file, body).map_err(|e| e.to_string())?;
    let written = with_index(&[
        "hash-object",
        "-t",
        "commit",
        "-w",
        &body_file.display().to_string(),
    ])?;
    if written != commit {
        return Err(format!(
            "the commit Software Heritage returned hashes to {written}, not {commit}"
        ));
    }
    std::fs::write(repo.join("shallow"), format!("{commit}\n")).map_err(|e| e.to_string())?;
    with_index(&["update-ref", "refs/heads/main", commit])?;
    Ok(repo)
}

/// Cook `swhid` as a flat tarball in the vault; returns its download URL.
fn cook(client: &reqwest::blocking::Client, api: &str, swhid: &str) -> Result<String, String> {
    let secs = |var: &str, default: u64| {
        std::env::var(var)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let timeout = Duration::from_secs(secs("ROSUP_SWH_TIMEOUT", 600));
    let poll = Duration::from_secs(secs("ROSUP_SWH_POLL", 5));
    let url = format!("{api}/vault/flat/{swhid}/");
    let status = |req: reqwest::blocking::RequestBuilder| -> Result<VaultStatus, String> {
        req.send()
            .and_then(reqwest::blocking::Response::error_for_status)
            .and_then(reqwest::blocking::Response::text)
            .map_err(|e| format!("Software Heritage vault request failed: {e}"))
            .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
    };
    let started = Instant::now();
    let mut st = status(client.post(&url))?;
    while st.status != "done" {
        if st.status == "failed" {
            return Err(format!(
                "Software Heritage could not provide {swhid}: {}",
                st.progress_message.unwrap_or_default()
            ));
        }
        if started.elapsed() > timeout {
            return Err(format!(
                "Software Heritage did not provide {swhid} within {}s",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(poll);
        st = status(client.get(&url))?;
    }
    let fetch = st.fetch_url.unwrap_or_else(|| format!("{url}raw/"));
    Ok(if fetch.starts_with('/') {
        // Relative to the API host.
        let host_end = api
            .find("://")
            .and_then(|i| api[i + 3..].find('/').map(|j| i + 3 + j))
            .unwrap_or(api.len());
        format!("{}{fetch}", &api[..host_end])
    } else {
        fetch
    })
}

fn run(cwd: &Path, cmd: &str, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(cmd)
        .args(args)
        .current_dir(cwd)
        .output()
        .map_err(|e| format!("{cmd}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "{cmd} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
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
    fn commit_is_restored_from_its_files_and_raw_object() {
        let tmp = tempfile::TempDir::new().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        git(&src, &["init", "-q"]);
        std::fs::write(src.join("f"), "x").unwrap();
        // In-tree attributes that would rewrite content on `git add`.
        std::fs::write(src.join(".gitattributes"), "*.txt text eol=crlf\n").unwrap();
        std::fs::write(src.join("sub/a.txt"), "line\n").unwrap();
        git(&src, &["add", "."]);
        git(&src, &["commit", "-qm", "first"]);
        std::fs::write(src.join("f"), "y").unwrap();
        git(&src, &["commit", "-qam", "second"]);
        let sha = git(&src, &["rev-parse", "HEAD"]);
        let dir = git(&src, &["rev-parse", "HEAD^{tree}"]);

        // The flat tarball: the files under `swh:1:dir:<dir>/`.
        let flat = tmp.path().join("flat");
        let top = flat.join(format!("swh:1:dir:{dir}"));
        // Raw bytes, as the archive stores them (no checkout conversion).
        std::fs::create_dir_all(top.join("sub")).unwrap();
        for f in ["f", ".gitattributes", "sub/a.txt"] {
            std::fs::copy(src.join(f), top.join(f)).unwrap();
        }
        let tgz = tmp.path().join("flat.tar.gz");
        assert!(
            Command::new("tar")
                .args(["-czf", tgz.to_str().unwrap(), &format!("swh:1:dir:{dir}")])
                .current_dir(&flat)
                .status()
                .unwrap()
                .success()
        );
        let body = Command::new("git")
            .args(["cat-file", "commit", &sha])
            .current_dir(&src)
            .output()
            .unwrap()
            .stdout;
        let mut raw = format!("commit {}\0", body.len()).into_bytes();
        raw.extend_from_slice(&body);

        let api = serve(vec![
            (
                "GET /api/1/revision/",
                200,
                format!(r#"{{"directory":"{dir}"}}"#).into_bytes(),
            ),
            (
                "POST /api/1/vault/flat/",
                200,
                br#"{"status":"pending"}"#.to_vec(),
            ),
            (
                "GET /api/1/vault/flat/",
                200,
                format!(
                    r#"{{"status":"done","fetch_url":"/api/1/vault/flat/swh:1:dir:{dir}/raw/"}}"#
                )
                .into_bytes(),
            ),
            ("GET /api/1/vault/flat/", 200, std::fs::read(&tgz).unwrap()),
            ("GET /api/1/raw/swh:1:rev:", 200, raw),
        ]);
        // SAFETY: tests in this module do not read these variables
        // concurrently.
        unsafe {
            std::env::set_var("ROSUP_SWH_API", &api);
            std::env::set_var("ROSUP_SWH_POLL", "0");
        }
        let repo = swh_bare_repo(&sha, &tmp.path().join("work")).unwrap();
        assert_eq!(git(&repo, &["rev-parse", "main"]), sha);
        assert_eq!(git(&repo, &["show", "main:sub/a.txt"]), "line");

        // A rosup cache clone of it checks out the exact commit.
        let clone = tmp.path().join("clone.git");
        git(
            tmp.path(),
            &[
                "clone",
                "--bare",
                "--quiet",
                repo.to_str().unwrap(),
                "clone.git",
            ],
        );
        assert_eq!(
            git(&clone, &["rev-parse", &format!("{sha}^{{commit}}")]),
            sha
        );
    }
}
