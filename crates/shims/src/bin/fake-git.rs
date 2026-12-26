//! Fake `git` shim for integration tests.
//!
//! Records invocations to `$SHIM_LOG_DIR/git-<pid>.json`.
//! Implements the minimal subset used by rosup:
//!   - `clone --bare <url> <dest>` → creates `<dest>/objects/`
//!   - `worktree add --detach <wt> <ref>` → creates `<wt>/` holding an `echo`
//!     package named after `<wt>`'s parent (version from
//!     `FAKE_CHECKOUT_VERSIONS`, default 1.0.0)
//!   - `worktree add --no-checkout --detach <wt> <ref>` → creates `<wt>/` (sparse)
//!   - `clone --branch <br> <url> <dest>` → creates `<dest>/` with stub package.xml
//!   - `rev-parse <ref>` → prints a deterministic fake commit SHA for the ref
//!   - `fetch`, `reset`, `config`, `read-tree` → no-op or stub
//!   - `sparse-checkout` → no-op (sparse config managed via files in real code)
//!
//!   - `ls-remote <url> <version>` → `<fake sha of version>\trefs/tags/<version>`
//!   - `init`, `remote add origin <url>`, `fetch`, `checkout <commit>` (the
//!     `.repos` scan) → `checkout` writes the packages of `<url>`
//!
//! `FAKE_GIT_REPOS` (a JSON file path or inline JSON) maps repository URLs
//! (`.git` optional) to their packages:
//! `{"<url>": [{"name": "pkg", "path": "dir/pkg", "deps": ["other"]}]}`.
//! The scan checkout and worktrees of bare clones of a listed URL hold
//! those packages (`echo` build type). An unlisted URL holds one package at
//! the root named after the URL's last segment (scan) or the checkout
//! (worktrees, as before).
//!
//! `FAKE_GIT_FAIL_URLS=<url>,...` makes any call naming one of the URLs fail.
//!
//! For regular clones, sets `FAKE_GIT_PKG_XMLS=pkg_a,pkg_b` to create
//! subdirectory package.xml files (workspace layout).  Without that env var a
//! single `package.xml` is written at the repo root (package layout).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let args_ref: Vec<&str> = args.iter().map(String::as_str).collect();

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();

    if let Ok(log_dir) = env::var("SHIM_LOG_DIR") {
        let record = serde_json::json!({ "tool": "git", "args": &args });
        let path = PathBuf::from(&log_dir).join(format!("git-{pid}-{nanos}.json"));
        let _ = fs::write(&path, record.to_string());
    }

    // FAKE_GIT_FAIL_URLS=<a>,<b>: any network call naming one of these URLs
    // fails like an unreachable remote (`remote set-url` is local), and so
    // does a fetch in a scan repository whose origin is one of them.
    if let Ok(fail) = env::var("FAKE_GIT_FAIL_URLS") {
        let fail: Vec<&str> = fail.split(',').filter(|s| !s.is_empty()).collect();
        let local = args.iter().any(|a| a == "set-url" || a == "add");
        let origin = scan_origin(&env::current_dir().unwrap_or_default());
        let fetching_failed_origin = args.iter().any(|a| a == "fetch")
            && origin.as_deref().is_some_and(|o| fail.contains(&o));
        if (!local && args.iter().any(|a| fail.iter().any(|f| a == f))) || fetching_failed_origin {
            eprintln!("fatal: could not read from remote repository");
            std::process::exit(128);
        }
    }

    // Determine subcommand (skip leading -C <dir> pairs).
    let mut i = 0usize;
    while i < args_ref.len() && args_ref[i] == "-C" {
        i += 2; // skip -C <dir>
    }
    let subcommand = args_ref.get(i).copied().unwrap_or("");
    let rest = if i + 1 < args_ref.len() {
        &args_ref[i + 1..]
    } else {
        &[]
    };

    match subcommand {
        "clone" => {
            let is_bare = rest.contains(&"--bare");
            // Last non-flag argument is the destination path.
            // Skip --filter=... values as they look like non-flag args.
            let dest = rest
                .iter()
                .rfind(|a| !a.starts_with('-') && !a.starts_with("--filter"))
                .copied();

            if let Some(dest) = dest {
                let dest_path = PathBuf::from(dest);
                if is_bare {
                    // Bare clone stub: just needs the directory to exist,
                    // plus its URL for worktrees of listed repositories.
                    let _ = fs::create_dir_all(dest_path.join("objects"));
                    if let Some(url) = rest.iter().find(|a| a.contains("://")) {
                        let _ = fs::write(dest_path.join("fake-url"), url);
                    }
                } else {
                    // Regular clone: create package.xml file(s).
                    let _ = fs::create_dir_all(&dest_path);
                    let pkg_xmls = env::var("FAKE_GIT_PKG_XMLS").unwrap_or_default();
                    if pkg_xmls.is_empty() {
                        // Single-package repo: package.xml at root.
                        write_package_xml(&dest_path, "cloned_pkg");
                    } else {
                        // Multi-package repo: one subdir per package.
                        for pkg in pkg_xmls.split(',').map(str::trim).filter(|s| !s.is_empty()) {
                            let pkg_dir = dest_path.join(pkg);
                            let _ = fs::create_dir_all(&pkg_dir);
                            write_package_xml(&pkg_dir, pkg);
                        }
                    }
                }
            }
        }
        "worktree" => {
            // git worktree add [--quiet] [--detach] [--no-checkout] <wt_path> <ref>
            if rest.first().copied() == Some("add") {
                let wt = rest[1..].iter().find(|a| !a.starts_with('-')).copied();
                if let Some(wt) = wt {
                    let _ = fs::create_dir_all(wt);
                    // Create a fake .git file so the worktree is recognised.
                    // In sparse mode, source_pull will write sparse-checkout
                    // config into this directory.
                    let git_file = PathBuf::from(wt).join(".git");
                    let gitdir = PathBuf::from(wt).join(".gitdir");
                    let _ = fs::create_dir_all(gitdir.join("info"));
                    let _ = fs::write(&git_file, format!("gitdir: {}", gitdir.display()));
                    // A full checkout holds one package named after the
                    // checkout (`<cache>/src/<name>/<commit>`), built with
                    // the `echo` test plugin. Sparse checkouts stay empty.
                    let cwd = env::current_dir().unwrap_or_default();
                    let listed = fs::read_to_string(cwd.join("fake-url"))
                        .ok()
                        .and_then(|url| repo_packages(&url));
                    if let Some(packages) = listed {
                        write_repo(Path::new(wt), &packages);
                    } else if !rest.contains(&"--no-checkout")
                        && let Some(name) = PathBuf::from(wt)
                            .parent()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                    {
                        write_echo_package(Path::new(wt), name);
                    }
                }
            }
        }
        "rev-parse" => {
            // git rev-parse --git-dir → print the .gitdir path.
            if rest.contains(&"--git-dir") {
                let cwd = env::current_dir().unwrap_or_default();
                let gitdir = cwd.join(".gitdir");
                if gitdir.exists() {
                    println!("{}", gitdir.display());
                } else {
                    println!(".git");
                }
            } else if let Some(target) = rest.iter().rfind(|a| !a.starts_with('-')) {
                // git rev-parse [--verify --quiet] <ref>^{commit} → a stable
                // fake commit SHA derived from the ref name; a commit is
                // itself.
                let name = target.trim_end_matches("^{commit}");
                if name.len() == 40 && name.bytes().all(|b| b.is_ascii_hexdigit()) {
                    println!("{name}");
                } else {
                    println!("{}", fake_sha(name));
                }
            }
        }
        "apply" => {
            // Patches are applied for real (no network involved).
            let real = ["/usr/bin/git", "/bin/git", "/usr/local/bin/git"]
                .into_iter()
                .find(|p| std::path::Path::new(p).exists())
                .expect("a real git for `git apply`");
            let status = std::process::Command::new(real)
                .arg("apply")
                .args(rest)
                .status()
                .expect("run git apply");
            std::process::exit(status.code().unwrap_or(1));
        }
        "ls-remote" => {
            if let [_url, version, ..] = rest {
                println!("{}\trefs/tags/{version}", fake_sha(version));
            }
        }
        "init" => {
            let cwd = env::current_dir().unwrap_or_default();
            let _ = fs::create_dir_all(cwd.join(".git/info"));
        }
        "remote" => {
            // remote add origin <url> (scan repositories)
            if let ["add", "origin", url] = rest {
                let cwd = env::current_dir().unwrap_or_default();
                let _ = fs::write(cwd.join(".git/fake-url"), url);
            }
        }
        "checkout" => {
            let cwd = env::current_dir().unwrap_or_default();
            if let Some(url) = scan_origin(&cwd) {
                let packages = repo_packages(&url).unwrap_or_else(|| {
                    let name = url
                        .trim_end_matches('/')
                        .trim_end_matches(".git")
                        .rsplit('/')
                        .next()
                        .unwrap_or("pkg")
                        .to_owned();
                    vec![FakePackage {
                        name,
                        path: String::new(),
                        deps: Vec::new(),
                    }]
                });
                write_repo(&cwd, &packages);
            }
        }
        "config" | "read-tree" | "sparse-checkout" => {
            // No-op stubs for sparse checkout operations.
        }
        // fetch, reset, init → no-op
        _ => {}
    }

    let exit_code: i32 = env::var("FAKE_GIT_EXIT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    std::process::exit(exit_code);
}

/// The origin URL of a scan repository (`init` + `remote add origin`).
fn scan_origin(dir: &Path) -> Option<String> {
    fs::read_to_string(dir.join(".git/fake-url")).ok()
}

struct FakePackage {
    name: String,
    path: String,
    deps: Vec<String>,
}

/// The packages `FAKE_GIT_REPOS` lists for `url`.
fn repo_packages(url: &str) -> Option<Vec<FakePackage>> {
    let spec = env::var("FAKE_GIT_REPOS").ok()?;
    let text = if spec.trim_start().starts_with('{') {
        spec
    } else {
        fs::read_to_string(&spec).ok()?
    };
    let table: serde_json::Value = serde_json::from_str(&text).ok()?;
    let norm = |u: &str| u.trim_end_matches('/').trim_end_matches(".git").to_owned();
    let list = table
        .as_object()?
        .iter()
        .find(|(k, _)| norm(k) == norm(url))?
        .1
        .as_array()?;
    Some(
        list.iter()
            .map(|p| FakePackage {
                name: p["name"].as_str().unwrap_or("pkg").to_owned(),
                path: p["path"].as_str().unwrap_or("").to_owned(),
                deps: p["deps"]
                    .as_array()
                    .map(|d| {
                        d.iter()
                            .filter_map(|x| x.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default(),
            })
            .collect(),
    )
}

/// Write `packages` into a checkout at `dir` (`echo` build type).
fn write_repo(dir: &Path, packages: &[FakePackage]) {
    for p in packages {
        let pkg_dir = dir.join(&p.path);
        let _ = fs::create_dir_all(&pkg_dir);
        let deps: String = p
            .deps
            .iter()
            .map(|d| format!("  <depend>{d}</depend>\n"))
            .collect();
        let xml = format!(
            r#"<?xml version="1.0"?>
<package format="3">
  <name>{name}</name>
  <version>{version}</version>
  <description>stub repository package</description>
  <maintainer email="test@example.com">test</maintainer>
  <license>MIT</license>
{deps}  <export>
    <build_type>echo</build_type>
  </export>
</package>
"#,
            name = p.name,
            version = checkout_version(&p.name),
        );
        let _ = fs::write(pkg_dir.join("package.xml"), xml);
    }
}

/// A deterministic 40-hex "commit" for a ref name (FNV-1a, repeated).
fn fake_sha(name: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}{hash:016x}{:08x}", hash as u32)
}

/// `FAKE_CHECKOUT_VERSIONS="pkg=1.2.3,other=4.5.6"`; default 1.0.0.
fn checkout_version(name: &str) -> String {
    env::var("FAKE_CHECKOUT_VERSIONS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == name)
        .map_or_else(|| "1.0.0".to_owned(), |(_, v)| v.to_owned())
}

fn write_echo_package(dir: &Path, name: &str) {
    let version = checkout_version(name);
    let xml = format!(
        r#"<?xml version="1.0"?>
<package format="3">
  <name>{name}</name>
  <version>{version}</version>
  <description>stub dependency</description>
  <maintainer email="test@example.com">test</maintainer>
  <license>MIT</license>
  <export>
    <build_type>echo</build_type>
  </export>
</package>
"#
    );
    let _ = fs::write(dir.join("package.xml"), xml);
}

fn write_package_xml(dir: &Path, name: &str) {
    let xml = format!(
        r#"<?xml version="1.0"?>
<package format="3">
  <name>{name}</name>
  <version>0.0.1</version>
  <description>stub</description>
  <maintainer email="test@example.com">test</maintainer>
  <license>MIT</license>
</package>
"#
    );
    let _ = fs::write(dir.join("package.xml"), xml);
}
