//! Fake `apt-cache` shim. `policy <pkg>` prints a candidate of
//! `$FAKE_APT_CANDIDATE` (default `(none)`, i.e. not installable). Once a
//! `sudo apt-get update` has been recorded, `$FAKE_APT_CANDIDATE_AFTER_UPDATE`
//! (when set) replaces it. With `$FAKE_APT_MISSING=a,b`, the listed
//! packages have no candidate and every other one has `1.0`.

#[path = "../log.rs"]
mod log;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log::record("apt-cache", &args);
    if args.first().map(String::as_str) == Some("policy") {
        let pkg = args.get(1).cloned().unwrap_or_default();
        let after = std::env::var("FAKE_APT_CANDIDATE_AFTER_UPDATE")
            .ok()
            .filter(|_| apt_updated());
        if let Ok(missing) = std::env::var("FAKE_APT_MISSING") {
            let candidate = if missing.split(',').any(|m| m == pkg) {
                "(none)"
            } else {
                "1.0"
            };
            println!("{pkg}:\n  Installed: (none)\n  Candidate: {candidate}");
            return;
        }
        let candidate = after.unwrap_or_else(|| {
            std::env::var("FAKE_APT_CANDIDATE").unwrap_or_else(|_| "(none)".into())
        });
        println!("{pkg}:\n  Installed: (none)\n  Candidate: {candidate}");
    }
}

/// Whether the sudo shim recorded an `apt-get update`.
fn apt_updated() -> bool {
    let Ok(dir) = std::env::var("SHIM_LOG_DIR") else {
        return false;
    };
    std::fs::read_dir(dir).is_ok_and(|entries| {
        entries.flatten().any(|e| {
            e.file_name().to_string_lossy().starts_with("sudo-")
                && std::fs::read_to_string(e.path())
                    .is_ok_and(|t| t.contains("\"apt-get\",\"update\""))
        })
    })
}
