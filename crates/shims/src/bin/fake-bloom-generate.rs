//! Fake `bloom-generate rosdebian --ros-distro <d>`: writes a minimal
//! `debian/control` naming `ros-<d>-<package>` from `./package.xml`.

#[path = "../log.rs"]
mod log;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    log::record("bloom-generate", &args);
    let distro = args
        .iter()
        .position(|a| a == "--ros-distro")
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| "humble".into());
    let xml = std::fs::read_to_string("package.xml").expect("package.xml in cwd");
    let name = xml
        .split("<name>")
        .nth(1)
        .and_then(|s| s.split("</name>").next())
        .expect("<name> in package.xml")
        .trim()
        .replace('_', "-");
    std::fs::create_dir_all("debian").unwrap();
    std::fs::write("debian/control", format!("Package: ros-{distro}-{name}\n")).unwrap();
}
