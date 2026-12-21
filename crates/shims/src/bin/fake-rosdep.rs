//! Fake `rosdep` shim for integration tests.
//!
//! Records invocations to `$SHIM_LOG_DIR/rosdep-<pid>.json`.
//!
//! `resolve <pkg>... --rosdistro <distro>` (several keys print one
//! `#ROSDEP[key]` block each, like rosdep):
//!   - If `FAKE_ROSDEP_PACKAGES` is unset or empty → succeeds for any package.
//!   - If `FAKE_ROSDEP_UNINITIALISED` is set → fails like a rosdep without a
//!     database.
//!   - If `FAKE_ROSDEP_PACKAGES=a,b,c` → succeeds only for those packages.
//!
//! `install --default-yes ...` → always succeeds.

use std::env;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let args_ref: Vec<&str> = args.iter().map(String::as_str).collect();

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos();

    if let Ok(log_dir) = env::var("SHIM_LOG_DIR") {
        let env: serde_json::Map<String, serde_json::Value> = ["ROSDEP_SOURCE_PATH", "ROS_HOME"]
            .iter()
            .filter_map(|k| env::var(k).ok().map(|v| ((*k).to_owned(), v.into())))
            .collect();
        let record = serde_json::json!({ "tool": "rosdep", "args": &args, "env": env });
        let path = PathBuf::from(&log_dir).join(format!("rosdep-{pid}-{nanos}.json"));
        let _ = fs::write(&path, record.to_string());
    }

    let subcommand = args_ref.first().copied().unwrap_or("");

    match subcommand {
        "resolve" if env::var_os("FAKE_ROSDEP_UNINITIALISED").is_some() => {
            eprintln!(
                "ERROR: your rosdep installation has not been initialized yet.  Please run:\n\n\
                 \x20   sudo rosdep init\n    rosdep update"
            );
            std::process::exit(1);
        }
        "resolve" => {
            // Keys are the arguments before the first option.
            let keys: Vec<&str> = args_ref[1..]
                .iter()
                .copied()
                .take_while(|a| !a.starts_with("--"))
                .collect();
            let distro = args_ref
                .iter()
                .position(|a| *a == "--rosdistro")
                .and_then(|i| args_ref.get(i + 1).copied())
                .unwrap_or("humble");

            let whitelist = env::var("FAKE_ROSDEP_PACKAGES").unwrap_or_default();
            let resolvable: Vec<&str> = whitelist
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let resolves = |pkg: &str| resolvable.is_empty() || resolvable.contains(&pkg);

            if let [pkg] = keys.as_slice() {
                if resolves(pkg) {
                    let dashed = pkg.replace('_', "-");
                    println!("#apt\nros-{distro}-{dashed}");
                    std::process::exit(0);
                }
                eprintln!("ERROR: No definition for [{pkg}]");
                std::process::exit(1);
            }
            // Several keys: one #ROSDEP[key] block each, like rosdep.
            let mut failed = false;
            for pkg in &keys {
                println!("#ROSDEP[{pkg}]");
                if resolves(pkg) {
                    let dashed = pkg.replace('_', "-");
                    println!("#apt\nros-{distro}-{dashed}");
                } else {
                    eprintln!("ERROR: no rosdep rule for '{pkg}'");
                    failed = true;
                }
            }
            std::process::exit(i32::from(failed));
        }
        "update" => {
            println!(
                "updated cache in {}",
                env::var("ROS_HOME").unwrap_or_default()
            );
            std::process::exit(0);
        }
        "install" => {
            println!("Installing packages: done.");
            std::process::exit(0);
        }
        _ => {
            std::process::exit(1);
        }
    }
}
