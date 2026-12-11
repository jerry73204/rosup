//! Fake `bloom-release` shim: records the call, exits `FAKE_BLOOM_EXIT`
//! (default 0).

#[path = "../log.rs"]
mod log;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log::record("bloom-release", &args);
    let code = std::env::var("FAKE_BLOOM_EXIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    std::process::exit(code);
}
