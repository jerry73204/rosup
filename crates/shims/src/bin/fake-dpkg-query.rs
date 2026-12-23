//! Fake `dpkg-query` shim for integration tests.
//!
//! Records invocations to `$SHIM_LOG_DIR/dpkg-query-<pid>-<nanos>.json`.
//!
//! `-W -f=${Version} <pkg>`: the version listed for `<pkg>` in
//! `FAKE_DPKG_VERSIONS=pkg=ver,...`, else "no packages found".
//!
//! `-W -f=${Status} <pkg>`:
//!   - `<pkg>` listed in `FAKE_DPKG_INSTALLED=a,b,c` → prints
//!     `install ok installed`, exits 0.
//!   - otherwise → prints a "no packages found" error, exits 1 (like the real
//!     tool for an unknown package).

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();

    if let Ok(log_dir) = env::var("SHIM_LOG_DIR") {
        let record = serde_json::json!({ "tool": "dpkg-query", "args": &args });
        let path = PathBuf::from(&log_dir).join(format!("dpkg-query-{pid}-{nanos}.json"));
        let _ = fs::write(&path, record.to_string());
    }

    let pkg = args
        .iter()
        .rfind(|a| !a.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("");

    // `-f=${Version}`: the version from `FAKE_DPKG_VERSIONS=pkg=ver,...`
    // (installed implicitly).
    if args.iter().any(|a| a.contains("${Version}")) {
        let versions = env::var("FAKE_DPKG_VERSIONS").unwrap_or_default();
        if let Some(v) = versions
            .split(',')
            .filter_map(|kv| kv.trim().split_once('='))
            .find_map(|(k, v)| (k == pkg).then_some(v))
        {
            print!("{v}");
            std::process::exit(0);
        }
        eprintln!("dpkg-query: no packages found matching {pkg}");
        std::process::exit(1);
    }
    let installed = env::var("FAKE_DPKG_INSTALLED").unwrap_or_default();
    if installed.split(',').map(str::trim).any(|p| p == pkg) {
        print!("install ok installed");
        std::process::exit(0);
    }
    eprintln!("dpkg-query: no packages found matching {pkg}");
    std::process::exit(1);
}
