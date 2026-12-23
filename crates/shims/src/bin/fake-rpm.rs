//! Fake `rpm` shim. `-q <pkg>` succeeds when the package is listed in
//! `$FAKE_RPM_INSTALLED` (comma-separated), else fails like rpm does for a
//! package that is not installed.

#[path = "../log.rs"]
mod log;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log::record("rpm", &args);
    let pkg = args.last().cloned().unwrap_or_default();
    let installed = std::env::var("FAKE_RPM_INSTALLED")
        .is_ok_and(|v| v.split(',').map(str::trim).any(|p| p == pkg));
    if installed {
        println!("{pkg}-1.0.0-1.noarch");
    } else {
        println!("package {pkg} is not installed");
        std::process::exit(1);
    }
}
