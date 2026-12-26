//! Test build plugin for the `echo` build type (Phase 3.4).
//!
//! Records the verb, the JSON request read from stdin, and
//! `AMENT_PREFIX_PATH` to `$SHIM_LOG_DIR/rosup-task-echo-<pid>.json`, then
//! creates `<install_base>/share/<package>/echo_built`. Exits 1 when the
//! package is listed in `$FAKE_TASK_FAIL` (comma-separated), else 0.
//! `$FAKE_TASK_STDERR` is written to stderr by every run (a warning).

use std::env;
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let mut request: serde_json::Value = serde_json::from_str(&input).unwrap_or_default();
    let package = request["package"].as_str().unwrap_or("").to_owned();

    // Whether package scans skip the output directories while this runs.
    let ignored = ["build_base", "install_base"].iter().all(|key| {
        let dir = PathBuf::from(request[*key].as_str().unwrap_or(""));
        dir.parent()
            .is_some_and(|p| p.join("COLCON_IGNORE").exists())
    });
    if request.is_object() {
        request["outputs_ignored"] = ignored.into();
    }

    let log_dir = env::var("SHIM_LOG_DIR").unwrap_or_default();
    if !log_dir.is_empty() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let record = serde_json::json!({
            "tool": "rosup-task-echo",
            "args": &args,
            "request": request,
            "env": {
                "AMENT_PREFIX_PATH": env::var("AMENT_PREFIX_PATH").unwrap_or_default(),
            }
        });
        let path = PathBuf::from(&log_dir).join(format!(
            "rosup-task-echo-{nanos}-{}.json",
            std::process::id()
        ));
        let _ = fs::write(path, record.to_string());
    }

    if let Ok(text) = env::var("FAKE_TASK_STDERR") {
        eprintln!("{text}");
    }
    let fail = env::var("FAKE_TASK_FAIL").unwrap_or_default();
    if fail.split(',').any(|p| p == package) {
        eprintln!("rosup-task-echo: failing {package} on request");
        std::process::exit(1);
    }
    if args.first().map(String::as_str) == Some("build")
        && let Some(install) = request["install_base"].as_str()
    {
        let share = PathBuf::from(install).join("share").join(&package);
        let _ = fs::create_dir_all(&share);
        let _ = fs::write(share.join("echo_built"), "");
    }
}
