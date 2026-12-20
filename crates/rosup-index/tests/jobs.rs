//! The overlay jobs on local git repositories (no network): release
//! repositories are reached through `url.<file>.insteadOf` for
//! `https://example.test/`.

use std::path::{Path, PathBuf};
use std::process::Command;

use assert_cmd::Command as Cmd;
use predicates::prelude::*;
use tempfile::TempDir;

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
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

struct World {
    tmp: TempDir,
}

impl World {
    /// An upstream release repository `acme/demo-release` with the tag
    /// `release/humble/demo/1.0.0-1`, a cache listing it, and an overlay.
    fn new() -> Self {
        let tmp = TempDir::new().unwrap();
        let up = tmp.path().join("hosts/acme/demo-release.git");
        std::fs::create_dir_all(&up).unwrap();
        git(&up, &["init", "-q"]);
        std::fs::write(up.join("package.xml"), "<package/>").unwrap();
        git(&up, &["add", "."]);
        git(&up, &["commit", "-qm", "one"]);
        git(&up, &["tag", "release/humble/demo/1.0.0-1"]);
        std::fs::create_dir_all(tmp.path().join("overlay")).unwrap();
        std::fs::write(tmp.path().join("overlay/config.toml"), "schema = 1\n").unwrap();
        let pkg_xml = "<?xml version=\"1.0\"?><package format=\"3\"><name>demo</name><version>1.0.0</version>\
            <description>d</description><maintainer email=\"ann@example.com\">Ann</maintainer>\
            <license>MIT</license><export><rosup><keyword>lidar</keyword><category>sensors</category></rosup></export></package>";
        let cache = format!(
            "distribution_file:\n- repositories:\n    demo:\n      release:\n        packages: [demo]\n\
             \x20       tags:\n          release: release/humble/{{package}}/{{version}}\n\
             \x20       url: https://example.test/acme/demo-release.git\n        version: 1.0.0-1\n\
             \x20     source:\n        type: git\n        url: https://example.test/acme/demo.git\n        version: main\n\
             \x20   core:\n      release:\n        packages: [core]\n\
             \x20       tags:\n          release: release/humble/{{package}}/{{version}}\n\
             \x20       url: https://github.com/ros2-gbp/core-release.git\n        version: 2.0.0-1\n\
             \x20     source:\n        type: git\n        url: https://github.com/ros2/core.git\n        version: main\n\
             \x20 type: distribution\n  version: 2\nrelease_package_xmls:\n  demo: '{pkg_xml}'\n"
        );
        std::fs::write(tmp.path().join("humble-cache.yaml"), cache).unwrap();
        Self { tmp }
    }

    fn p(&self, rel: &str) -> PathBuf {
        self.tmp.path().join(rel)
    }

    fn upstream(&self) -> PathBuf {
        self.p("hosts/acme/demo-release.git")
    }

    fn cmd(&self, args: &[&str]) -> Cmd {
        let mut c = Cmd::cargo_bin("rosup-index").unwrap();
        c.current_dir(self.tmp.path())
            .env("GIT_CONFIG_COUNT", "1")
            .env(
                "GIT_CONFIG_KEY_0",
                format!("url.file://{}/.insteadOf", self.p("hosts").display()),
            )
            .env("GIT_CONFIG_VALUE_0", "https://example.test/")
            // Unreachable fixture repositories fail at once.
            .env("ROSUP_INDEX_RETRY_WAIT", "0")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .args(args);
        c
    }

    fn common(&self) -> Vec<String> {
        vec![
            "--overlay".into(),
            self.p("overlay").display().to_string(),
            "--cache".into(),
            self.p("humble-cache.yaml").display().to_string(),
            "--distro".into(),
            "humble".into(),
        ]
    }

    fn job(&self, name: &str, extra: &[&str]) -> Cmd {
        let mut args: Vec<String> = vec![name.into()];
        args.extend(self.common());
        args.extend(extra.iter().map(|s| (*s).to_owned()));
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.cmd(&refs)
    }

    /// Move the upstream tag to a new commit.
    fn move_tag(&self) -> String {
        let up = self.upstream();
        std::fs::write(up.join("package.xml"), "<package>2</package>").unwrap();
        git(&up, &["commit", "-qam", "two"]);
        git(&up, &["tag", "-f", "release/humble/demo/1.0.0-1"]);
        git(&up, &["rev-parse", "HEAD"])
    }
}

#[test]
fn keywords_are_indexed() {
    let w = World::new();
    w.job("keywords", &[]).assert().success();
    let text = std::fs::read_to_string(w.p("overlay/derived/keywords/humble.toml")).unwrap();
    let r = rosup_core::registry::Registry::open(&w.p("overlay")).unwrap();
    assert_eq!(
        r.keywords("humble")["demo"].keywords,
        vec!["lidar"],
        "{text}"
    );
    assert_eq!(r.keywords("humble")["demo"].categories, vec!["sensors"]);
}

#[test]
fn tags_are_recorded_append_only() {
    let w = World::new();
    let first = git(&w.upstream(), &["rev-parse", "HEAD"]);
    w.job("tags", &["--today", "2026-12-01", "--new-urls", "new.txt"])
        .assert()
        .success()
        .stdout(predicate::str::contains("1 new tag(s) in 1 repositories"));
    assert_eq!(
        std::fs::read_to_string(w.p("new.txt")).unwrap(),
        "https://example.test/acme/demo-release.git"
    );
    let r = rosup_core::registry::Registry::open(&w.p("overlay")).unwrap();
    let rec = r.tag_record("humble", "demo").unwrap();
    assert_eq!(rec.tags["release/humble/demo/1.0.0-1"].commit, first);

    // The tag moves and a new one appears: only the new one is added.
    w.move_tag();
    git(&w.upstream(), &["tag", "release/humble/demo/1.0.1-1"]);
    w.job("tags", &["--today", "2026-12-02"]).assert().success();
    let rec = r.tag_record("humble", "demo").unwrap();
    assert_eq!(
        rec.tags["release/humble/demo/1.0.0-1"].commit, first,
        "first seen kept"
    );
    assert_eq!(rec.tags["release/humble/demo/1.0.0-1"].seen, "2026-12-01");
    assert_eq!(rec.tags["release/humble/demo/1.0.1-1"].seen, "2026-12-02");
}

#[test]
fn mirror_pushes_and_keeps_moved_tags() {
    let w = World::new();
    let push = format!(
        "file://{}/mirrors/{{host}}--{{org}}--{{repo}}.git",
        w.tmp.path().display()
    );
    let cache = w.p("humble-cache.yaml").display().to_string();
    let work = w.p("work").display().to_string();
    // Every run gets a fresh work directory, as on a CI runner: the
    // mirror itself must carry the state.
    let args = |today: &'static str| {
        vec![
            "mirror".to_owned(),
            "--cache".into(),
            cache.clone(),
            "--work".into(),
            w.p(&format!("work-{today}")).display().to_string(),
            "--push".into(),
            push.clone(),
            "--today".into(),
            today.into(),
        ]
    };
    let run = |a: Vec<String>| {
        let refs: Vec<&str> = a.iter().map(String::as_str).collect();
        w.cmd(&refs).assert().success()
    };
    // ros2-gbp is not mirrored.
    w.cmd(&["mirror", "--cache", &cache, "--work", &work, "--list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("example.test--acme--demo-release"))
        .stdout(predicate::str::contains("core-release").not());

    run(args("2026-12-01"));
    let target = w.p("mirrors/example.test--acme--demo-release.git");
    let first = git(&w.upstream(), &["rev-parse", "release/humble/demo/1.0.0-1"]);
    assert_eq!(
        git(&target, &["rev-parse", "release/humble/demo/1.0.0-1"]),
        first
    );

    let second = w.move_tag();
    run(args("2026-12-02")).stdout(predicate::str::contains(
        "tag release/humble/demo/1.0.0-1 moved upstream",
    ));
    assert_eq!(
        git(&target, &["rev-parse", "release/humble/demo/1.0.0-1"]),
        second
    );
    assert_eq!(
        git(
            &target,
            &[
                "rev-parse",
                "refs/rosup/moved/release/humble/demo/1.0.0-1/2026-12-02"
            ]
        ),
        first
    );

    // A tag deleted upstream stays in the mirror.
    git(&w.upstream(), &["tag", "-d", "release/humble/demo/1.0.0-1"]);
    run(args("2026-12-03"));
    assert_eq!(
        git(&target, &["rev-parse", "release/humble/demo/1.0.0-1"]),
        second
    );
}

#[test]
fn yank_authority() {
    let w = World::new();
    let file = "curated/yanks/humble/demo.toml";
    std::fs::create_dir_all(w.p("overlay/curated/yanks/humble")).unwrap();
    std::fs::write(
        w.p(&format!("overlay/{file}")),
        "[[yank]]\nversion = \"1.0.0\"\nreason = \"broken\"\n",
    )
    .unwrap();
    w.job(
        "check-yank",
        &[
            "--file",
            file,
            "--author-email",
            "ANN@example.com",
            "--push-access",
        ],
    )
    .assert()
    .success();
    w.job(
        "check-yank",
        &[
            "--file",
            file,
            "--author-email",
            "eve@example.com",
            "--push-access",
        ],
    )
    .assert()
    .failure()
    .stderr(predicate::str::contains("not a maintainer of demo"));
    w.job(
        "check-yank",
        &["--file", file, "--author-email", "ann@example.com"],
    )
    .assert()
    .failure()
    .stderr(predicate::str::contains("no push access"));
}

#[test]
fn github_advisories_become_osv() {
    let w = World::new();
    std::fs::create_dir_all(w.p("ghsa")).unwrap();
    std::fs::write(
        w.p("ghsa/example.test--acme--demo.json"),
        r#"[{"ghsa_id":"GHSA-1111-2222-3333","cve_id":"CVE-2026-1","summary":"Overflow",
            "description":"d","state":"published","html_url":"https://example.test/a",
            "vulnerabilities":[{"package":{"ecosystem":"other","name":"demo"},
              "vulnerable_version_range":">= 0.9, < 1.0.1","patched_versions":"1.0.1"}]}]"#,
    )
    .unwrap();
    w.job("advisories", &["--input", "ghsa"]).assert().success();
    let r = rosup_core::registry::Registry::open(&w.p("overlay")).unwrap();
    let advs = r.advisories();
    assert_eq!(advs.len(), 1);
    assert_eq!(advs[0].aliases, vec!["CVE-2026-1"]);
    let hit = advs[0].check("humble", "demo", "1.0.0-1").unwrap();
    assert_eq!(hit.fixed.as_deref(), Some("1.0.1"));
    assert!(advs[0].check("humble", "demo", "1.0.1-1").is_none());
}

#[test]
fn archive_posts_save_requests() {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().take(2) {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            log.lock().unwrap().push(line.trim().to_owned());
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .unwrap();
        }
    });
    let w = World::new();
    std::fs::write(
        w.p("urls.txt"),
        "https://github.com/acme/a-release.git\nhttps://github.com/acme/b-release.git\n",
    )
    .unwrap();
    w.cmd(&["archive", "--urls", "urls.txt"])
        .env("ROSUP_SWH_API", format!("http://{addr}/api/1"))
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "2 save request(s) sent, 0 failed, 0 left",
        ));
    let seen = seen.lock().unwrap();
    assert!(
        seen[0]
            .starts_with("POST /api/1/origin/save/git/url/https://github.com/acme/a-release.git/")
    );
}

#[test]
fn template_is_a_valid_overlay_and_lists_release_urls() {
    let template = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../index-template");
    let r = rosup_core::registry::Registry::open(&template).unwrap();
    assert!(r.config.mirror.is_some());
    let w = World::new();
    w.cmd(&[
        "release-url",
        "--cache",
        "humble-cache.yaml",
        "--package",
        "demo",
    ])
    .assert()
    .success()
    .stdout("https://example.test/acme/demo-release.git\n");
    w.cmd(&["repos", "--cache", "humble-cache.yaml"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "example.test--acme--demo https://example.test/acme/demo.git",
        ))
        .stdout(predicate::str::contains(
            "github.com--ros2-gbp--core-release",
        ));
}

/// Serve `statuses.len()` requests, answering each with the next status;
/// returns the request lines.
fn swh_server(
    statuses: Vec<u16>,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::Mutex<Vec<String>>>,
) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for (stream, status) in listener.incoming().zip(statuses) {
            let mut stream = stream.unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            log.lock().unwrap().push(line.trim().to_owned());
            let reply = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            );
            stream.write_all(reply.as_bytes()).unwrap();
        }
    });
    (addr, seen)
}

#[test]
fn archive_stops_at_the_rate_limit_and_queues_the_rest() {
    let w = World::new();
    std::fs::write(
        w.p("urls.txt"),
        "https://github.com/acme/a-release.git\nhttps://github.com/acme/a-release.git\n\
         https://github.com/acme/b-release.git\nhttps://github.com/acme/c-release.git\n",
    )
    .unwrap();
    let pending = "overlay/recorded/swh-pending.txt";

    // a is sent, b hits the rate limit: b and c wait; the duplicate a is
    // sent once.
    let (addr, seen) = swh_server(vec![200, 429]);
    w.cmd(&["archive", "--urls", "urls.txt", "--pending", pending])
        .env("ROSUP_SWH_API", format!("http://{addr}/api/1"))
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "1 save request(s) sent, 0 failed, 2 left for the next run",
        ));
    assert_eq!(seen.lock().unwrap().len(), 2);
    assert_eq!(
        std::fs::read_to_string(w.p(pending)).unwrap(),
        "https://github.com/acme/b-release.git\nhttps://github.com/acme/c-release.git\n"
    );

    // The next run sends the queue first, then its own URL; the queue empties.
    std::fs::write(w.p("urls.txt"), "https://github.com/acme/d-release.git\n").unwrap();
    let (addr, seen) = swh_server(vec![200, 200, 200]);
    w.cmd(&["archive", "--urls", "urls.txt", "--pending", pending])
        .env("ROSUP_SWH_API", format!("http://{addr}/api/1"))
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "3 save request(s) sent, 0 failed, 0 left",
        ));
    let seen = seen.lock().unwrap();
    assert!(seen[0].contains("b-release"));
    assert!(seen[2].contains("d-release"));
    assert!(!w.p(pending).exists());
}
