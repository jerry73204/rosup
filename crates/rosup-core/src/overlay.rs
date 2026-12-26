//! Ament overlay environment activation.
//!
//! Sources `setup.bash` (with `bash`) from each configured overlay prefix in
//! underlay→overlay order and captures the resulting environment. Overlays
//! may ship shell hooks the DSV interpreter in `ros_env` cannot model, so
//! they are sourced with a real shell; the result is cached (see
//! [`source_overlays`]).

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum OverlayError {
    #[error("overlay prefix `{0}` has no setup.bash")]
    NoSetupScript(PathBuf),
    #[error("failed to run shell to source overlays: {0}")]
    Io(#[from] std::io::Error),
    #[error("shell exited with error while sourcing overlays:\n{0}")]
    Shell(String),
}

/// Source `overlays` on top of `base` (instead of the process environment)
/// and return the resulting environment.
///
/// With `cache_dir`, the result is stored under `cache_dir/<key>.env`, keyed
/// by the base environment and the overlays' modification times
/// ([`crate::ros_env::overlay_cache_key`]), so a large overlay is sourced
/// once rather than on every command.
pub fn source_overlays(
    overlays: &[PathBuf],
    base: &BTreeMap<String, String>,
    cache_dir: Option<&Path>,
) -> Result<BTreeMap<String, String>, OverlayError> {
    for prefix in overlays {
        if !prefix.join("setup.bash").exists() {
            return Err(OverlayError::NoSetupScript(prefix.clone()));
        }
    }
    let cache_file = cache_dir.map(|dir| {
        dir.join(format!(
            "{}.env",
            crate::ros_env::overlay_cache_key(overlays, base)
        ))
    });
    if let Some(file) = &cache_file
        && let Ok(bytes) = std::fs::read(file)
    {
        tracing::debug!("overlay environment from cache {}", file.display());
        return Ok(parse_env0(&bytes).into_iter().collect());
    }

    let script = (1..=overlays.len())
        .map(|i| format!("source \"${i}/setup.bash\""))
        .collect::<Vec<_>>()
        .join(" && ");
    // Setup scripts may print (Autoware's says "environment loaded"): send
    // their output to stderr so stdout carries only the environment.
    let mut cmd = std::process::Command::new("bash");
    cmd.arg("-c")
        .arg(format!("{{ {script}; }} >&2 && env -0"))
        .arg("--")
        .args(overlays)
        .env_clear()
        .envs(base);
    let output = cmd.output()?;
    if !output.status.success() {
        return Err(OverlayError::Shell(
            String::from_utf8_lossy(&output.stderr).into_owned(),
        ));
    }
    let mut env: BTreeMap<String, String> = parse_env0(&output.stdout).into_iter().collect();
    // Shell bookkeeping, not part of the overlay environment.
    for key in ["_", "SHLVL", "PWD", "OLDPWD"] {
        match base.get(key) {
            Some(v) => env.insert(key.to_owned(), v.clone()),
            None => env.remove(key),
        };
    }

    if let Some(file) = &cache_file {
        let mut bytes = Vec::new();
        for (k, v) in &env {
            bytes.extend_from_slice(format!("{k}={v}\0").as_bytes());
        }
        // A failed cache write only costs time on the next run.
        let _ = std::fs::create_dir_all(file.parent().unwrap_or(Path::new(".")))
            .and_then(|()| std::fs::write(file, bytes));
    }
    Ok(env)
}

fn parse_env0(bytes: &[u8]) -> HashMap<String, String> {
    String::from_utf8_lossy(bytes)
        .split('\0')
        .filter_map(|entry| entry.split_once('='))
        .filter(|(k, _)| is_env_name(k))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// Whether `name` can be exported by a shell (letters, digits and `_`, not
/// starting with a digit).
fn is_env_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Extract `AMENT_PREFIX_PATH` from an environment map, falling back to the
/// current process env when the map is empty (no project).
pub fn ament_prefix_path(overlay_env: &HashMap<String, String>) -> String {
    if overlay_env.is_empty() {
        std::env::var("AMENT_PREFIX_PATH").unwrap_or_default()
    } else {
        overlay_env
            .get("AMENT_PREFIX_PATH")
            .cloned()
            .unwrap_or_default()
    }
}
