//! Shared invocation logging for the small shims.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

/// Environment variables recorded with each invocation.
const RECORDED_ENV: &[&str] = &["ROSDEP_SOURCE_PATH", "ROS_HOME", "ROSDISTRO_INDEX_URL"];

/// Record `tool` and its arguments to `$SHIM_LOG_DIR/<tool>-<pid>-<nanos>.json`.
pub fn record(tool: &str, args: &[String]) {
    let Ok(log_dir) = std::env::var("SHIM_LOG_DIR") else {
        return;
    };
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let env: serde_json::Map<String, serde_json::Value> = RECORDED_ENV
        .iter()
        .filter_map(|k| std::env::var(k).ok().map(|v| ((*k).to_owned(), v.into())))
        .collect();
    let cwd = std::env::current_dir().unwrap_or_default();
    let record = serde_json::json!({ "tool": tool, "args": args, "env": env, "cwd": cwd });
    let path = PathBuf::from(log_dir).join(format!("{tool}-{}-{nanos}.json", std::process::id()));
    let _ = std::fs::write(path, record.to_string());
}
