//! Fake `dpkg-buildpackage`: writes `../<Package>_0.0.0-0_amd64.deb` (plus a
//! `.buildinfo`) for the `Package:` of `./debian/control`.

#[path = "../log.rs"]
mod log;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log::record("dpkg-buildpackage", &args);
    let control = std::fs::read_to_string("debian/control").expect("debian/control");
    let pkg = control
        .lines()
        .find_map(|l| l.strip_prefix("Package: "))
        .expect("Package: line")
        .trim()
        .to_owned();
    std::fs::write(format!("../{pkg}_0.0.0-0_amd64.deb"), "deb").unwrap();
    std::fs::write(format!("../{pkg}_0.0.0-0_amd64.buildinfo"), "info").unwrap();
}
