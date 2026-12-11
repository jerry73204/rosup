//! Fake `apt-cache` shim. `policy <pkg>` prints a candidate of
//! `$FAKE_APT_CANDIDATE` (default `(none)`, i.e. not installable).

#[path = "../log.rs"]
mod log;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log::record("apt-cache", &args);
    if args.first().map(String::as_str) == Some("policy") {
        let pkg = args.get(1).cloned().unwrap_or_default();
        let candidate = std::env::var("FAKE_APT_CANDIDATE").unwrap_or_else(|_| "(none)".into());
        println!("{pkg}:\n  Installed: (none)\n  Candidate: {candidate}");
    }
}
