//! Fake `dnf` shim. `repoquery --available <pkg>` prints the package when it
//! is listed in `$FAKE_DNF_AVAILABLE` (comma-separated), or in
//! `$FAKE_DNF_AVAILABLE_AFTER_SETUP` once the sudo shim recorded the install
//! of the `ros2-release` RPM. Everything else succeeds silently.

#[path = "../log.rs"]
mod log;

fn listed(var: &str, pkg: &str) -> bool {
    std::env::var(var).is_ok_and(|v| v.split(',').map(str::trim).any(|p| p == pkg))
}

/// Whether the sudo shim recorded `dnf install … ros2-release-….rpm`.
fn repo_set_up() -> bool {
    let Ok(dir) = std::env::var("SHIM_LOG_DIR") else {
        return false;
    };
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            e.file_name().to_string_lossy().starts_with("sudo-")
                && std::fs::read_to_string(e.path()).is_ok_and(|t| t.contains("ros2-release-"))
        })
    })
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log::record("dnf", &args);
    if args.iter().any(|a| a == "repoquery") {
        let pkg = args.last().cloned().unwrap_or_default();
        if listed("FAKE_DNF_AVAILABLE", &pkg)
            || (repo_set_up() && listed("FAKE_DNF_AVAILABLE_AFTER_SETUP", &pkg))
        {
            println!("{pkg}-0:1.0.0-1.el9.x86_64");
        }
    }
}
