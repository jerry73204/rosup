//! Helpers for locating shim binaries.

use std::path::PathBuf;

/// Directory containing the shim binaries (`target/debug/`).
///
/// Nextest only sets `CARGO_BIN_EXE_*` for packages it compiles as test
/// targets. The `shims` crate has no tests, so we derive the path from
/// `CARGO_MANIFEST_DIR` instead.
pub fn shim_dir() -> PathBuf {
    // CARGO_MANIFEST_DIR is crates/rosup-tests; go up two levels to the
    // workspace root, then into target/debug/.
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest
        .ancestors()
        .nth(2)
        .expect("workspace root not found");
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| workspace.join("target"));
    target.join("debug")
}

/// The `rosup` binary under test, built by `cargo build -p rosup`.
///
/// Found from the running test binary by walking up to the first directory
/// that holds it, which works for `target/<profile>/deps/` and for the
/// `target/<profile>/build/<pkg>/<hash>/` layout of newer Cargo versions
/// (`assert_cmd::cargo_bin` knows only the first).
pub fn rosup_bin() -> PathBuf {
    let exe = std::env::current_exe().expect("path of the test binary");
    let name = format!("rosup{}", std::env::consts::EXE_SUFFIX);
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(&name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| shim_dir().join(name))
}
