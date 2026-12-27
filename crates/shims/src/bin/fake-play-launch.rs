//! Fake `play_launch` for integration tests of `rosup check --launch`.
//!
//! Records the invocation (with `AMENT_PREFIX_PATH` in the log file
//! `play_launch-env-<pid>.txt`), then acts like
//! `play_launch resolve --missing-packages collect -o <out> ...`:
//!
//! - `$FAKE_PLAY_LAUNCH_MODEL`: written to `<out>`, exit 0;
//! - `$FAKE_PLAY_LAUNCH_PARTIAL_MODEL`: written to `<out>`, exit 1 (a partial
//!   model at schema 8, play_launch #406);
//! - `$FAKE_PLAY_LAUNCH_REPORT`: written to `<out>` with `.yaml` replaced by
//!   `.unresolved.yaml`, exit 1;
//! - `$FAKE_PLAY_LAUNCH_OLD`: an old version without the flag (clap's
//!   error, exit 2);
//! - `$FAKE_PLAY_LAUNCH_STDERR_FILE`: that file on stderr, exit 1;
//! - otherwise a parse error on stderr, exit 1.

#[path = "../log.rs"]
mod log;

use std::env;
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    log::record("play_launch", &args);
    if let Ok(dir) = env::var("SHIM_LOG_DIR") {
        let _ = std::fs::write(
            PathBuf::from(dir).join(format!("play_launch-env-{}.txt", std::process::id())),
            env::var("AMENT_PREFIX_PATH").unwrap_or_default(),
        );
    }
    if env::var_os("FAKE_PLAY_LAUNCH_OLD").is_some() {
        eprintln!("error: unexpected argument '--missing-packages' found");
        std::process::exit(2);
    }
    let out = args
        .iter()
        .position(|a| a == "-o")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let Some(out) = out else {
        eprintln!("fake play_launch: no -o");
        std::process::exit(2);
    };
    if let Ok(model) = env::var("FAKE_PLAY_LAUNCH_MODEL") {
        std::fs::write(&out, model).unwrap();
        return;
    }
    if let Ok(model) = env::var("FAKE_PLAY_LAUNCH_PARTIAL_MODEL") {
        std::fs::write(&out, model).unwrap();
        eprintln!("Error: the launch tree is partial");
        std::process::exit(1);
    }
    if let Ok(report) = env::var("FAKE_PLAY_LAUNCH_REPORT") {
        let name = out.file_name().unwrap().to_string_lossy();
        let stem = name.strip_suffix(".yaml").unwrap_or(&name);
        std::fs::write(
            out.with_file_name(format!("{stem}.unresolved.yaml")),
            report,
        )
        .unwrap();
        eprintln!("Error: the launch tree is partial");
        std::process::exit(1);
    }
    if let Ok(file) = env::var("FAKE_PLAY_LAUNCH_STDERR_FILE") {
        eprint!("{}", std::fs::read_to_string(file).unwrap());
        std::process::exit(1);
    }
    eprintln!("Error: Rust parser error while parsing x.launch.xml: unexpected element");
    std::process::exit(1);
}
