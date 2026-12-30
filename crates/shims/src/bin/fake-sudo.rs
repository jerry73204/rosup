//! Fake `sudo` shim for integration tests.
//!
//! Records invocations to `$SHIM_LOG_DIR/sudo-<pid>-<nanos>.json` and never
//! runs the wrapped command, so tests can assert on `sudo apt-get install ...`
//! without touching the host.
//!
//! Exits with `FAKE_SUDO_EXIT` (default 0), or with 100 when an argument
//! is listed in `FAKE_SUDO_FAIL_WITH` (`a,b`): apt failing on a package.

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
        let record = serde_json::json!({ "tool": "sudo", "args": &args });
        let path = PathBuf::from(&log_dir).join(format!("sudo-{pid}-{nanos}.json"));
        let _ = fs::write(&path, record.to_string());
    }

    if let Ok(fail) = env::var("FAKE_SUDO_FAIL_WITH")
        && args.iter().any(|a| fail.split(',').any(|f| f == a))
    {
        std::process::exit(100);
    }
    let code = env::var("FAKE_SUDO_EXIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::process::exit(code);
}
