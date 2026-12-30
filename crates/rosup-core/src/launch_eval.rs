//! Evaluating a launch tree with play_launch (`rosup check --launch`).
//!
//! The text scan of [`crate::launch_refs`] cannot evaluate launch
//! arguments, conditions across includes or Python. play_launch can: its
//! `resolve --missing-packages collect` (play_launch#386) runs the launch
//! tree as `ros2 launch` would, records every package it locates that is
//! not installed (with where), and writes either the SystemModel (nothing
//! missing) or a report `<out>.unresolved.yaml` (exit status 1).
//!
//! What is read:
//! - the report: `version` (1), `unresolved_packages[].package` and
//!   `referenced_by[].{origin.file, origin.line, skipped}`;
//! - the model: `meta.version` (7 or 8) and `structure.nodes.<fqn>.pkg`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

/// Newest report format understood.
const REPORT_VERSION: u64 = 1;
/// Newest SystemModel schema understood.
const MODEL_VERSION: u64 = 8;

#[derive(Debug, Error)]
pub enum LaunchEvalError {
    #[error(
        "no launch resolver found: install play_launch (`pipx install play_launch`, or \
         `pip install play_launch` in a virtual environment) or put ros-launch-resolve on \
         PATH, or set ROSUP_LAUNCH_RESOLVER"
    )]
    NoResolver,
    #[error("failed to run {}: {source}", tool.display())]
    Spawn {
        tool: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(
        "{} does not support --missing-packages collect; upgrade play_launch \
         (`pip install --upgrade play_launch`, a version with play_launch#386)",
        tool.display()
    )]
    TooOld { tool: PathBuf },
    #[error("evaluating the launch tree failed:\n{0}")]
    Failed(String),
    #[error("{what} has version {found}, newer than this rosup understands ({known})")]
    Version {
        what: &'static str,
        found: u64,
        known: u64,
    },
    #[error("cannot read {}: {detail}", path.display())]
    Read { path: PathBuf, detail: String },
}

/// One place a missing package was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingRef {
    pub file: String,
    pub line: Option<u64>,
    /// `include` (a subtree was not evaluated) or `value`.
    pub skipped: String,
}

/// A node of the evaluated launch.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NodePackage {
    pub package: String,
    pub fqn: String,
    /// `<package>/<path in the package>:<line>` of the action that starts
    /// it, when the model says (`origin` and the scope's package).
    pub started_by: Option<String>,
    /// The package whose launch file starts it.
    pub started_by_package: Option<String>,
}

/// What evaluating a launch tree found.
#[derive(Debug, Default)]
pub struct LaunchEval {
    /// Packages the launch located that are not installed, in the order
    /// they were first asked for.
    pub missing: Vec<(String, Vec<MissingRef>)>,
    /// Each node's package and fully qualified name, and the launch file
    /// and line that start it (complete trees only; a partial tree writes no
    /// model).
    pub node_packages: Vec<NodePackage>,
    /// The evaluation stopped at the (one) missing package in `missing`:
    /// a command substitution such as `$(command xacro …)` failed on it, which
    /// play_launch cannot collect past. What follows it was not evaluated.
    pub stopped: bool,
}

/// The resolver to run: `$ROSUP_LAUNCH_RESOLVER`, else `play_launch`, else
/// `ros-launch-resolve` on `path` (a `PATH` value).
pub fn find_resolver(path: &str) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("ROSUP_LAUNCH_RESOLVER") {
        return Some(PathBuf::from(p));
    }
    for name in ["play_launch", "ros-launch-resolve"] {
        for dir in std::env::split_paths(path) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Evaluate the launch tree `launch` (package and file, or a path, then
/// `KEY:=VALUE` arguments) with `tool` in environment `env`, using `work`
/// for the output files.
pub fn evaluate(
    tool: &Path,
    launch: &[String],
    env: &HashMap<String, String>,
    work: &Path,
) -> Result<LaunchEval, LaunchEvalError> {
    let model = work.join("system_model.yaml");
    let report = work.join("system_model.unresolved.yaml");
    let out = Command::new(tool)
        .arg("resolve")
        .args(["--missing-packages", "collect", "-o"])
        .arg(&model)
        .args(launch)
        .env_clear()
        .envs(env)
        .output()
        .map_err(|source| LaunchEvalError::Spawn {
            tool: tool.to_owned(),
            source,
        })?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if report.is_file() {
        return read_report(&report);
    }
    if model.is_file() {
        // A complete run exits 0; a partial model (newer play_launch) comes
        // with exit 1 and lists what was missing.
        let eval = read_model(&model)?;
        if out.status.success() || !eval.missing.is_empty() {
            return Ok(eval);
        }
    }
    if stderr.contains("--missing-packages") && stderr.contains("unexpected argument") {
        return Err(LaunchEvalError::TooOld {
            tool: tool.to_owned(),
        });
    }
    if let Some(stopped) = stopped_at_missing_package(&stderr) {
        return Ok(stopped);
    }
    let tail: Vec<&str> = stderr.lines().rev().take(20).collect();
    let tail: Vec<&str> = tail.into_iter().rev().collect();
    Err(LaunchEvalError::Failed(tail.join("\n")))
}

/// A run that stopped on a missing package inside a command substitution:
/// xacro reports `PackageNotFoundError: "package 'x' not found, …"`, then
/// `when instantiating macro: m (file)` / `in file: file`.
fn stopped_at_missing_package(stderr: &str) -> Option<LaunchEval> {
    let marker = "package '";
    let start = stderr.find("PackageNotFoundError")?;
    let rest = &stderr[start..];
    let i = rest.find(marker)? + marker.len();
    let package = rest[i..].split('\'').next()?.to_owned();
    if package.is_empty() || package.contains(char::is_whitespace) {
        return None;
    }
    let file = rest
        .lines()
        .find_map(|l| {
            let l = l.trim();
            l.strip_prefix("when instantiating macro:")
                .and_then(|m| m.rsplit_once('(').map(|(_, f)| f.trim_end_matches(')')))
                .or_else(|| l.strip_prefix("in file:"))
        })
        .unwrap_or("")
        .trim()
        .to_owned();
    Some(LaunchEval {
        missing: vec![(
            package,
            vec![MissingRef {
                file,
                line: None,
                skipped: "command".to_owned(),
            }],
        )],
        node_packages: Vec::new(),
        stopped: true,
    })
}

/// Where a node is started: the package of its scope and the file inside
/// that package (`tier4_control_launch/launch/control.launch.xml:249`): the
/// part of the origin after `share/<package>/` when the origin is an
/// installed path, else the origin as recorded.
fn started_by(
    node: &serde_yaml::Value,
    scopes: &serde_yaml::Value,
) -> (Option<String>, Option<String>) {
    let origin = &node["origin"];
    let line = origin["line"]
        .as_u64()
        .map(|l| format!(":{l}"))
        .unwrap_or_default();
    let file = origin["file"].as_str();
    let package = node["scope"]
        .as_str()
        .and_then(|k| scopes[k]["package"].as_str())
        .map(str::to_owned);
    let shown = match (&package, file) {
        (Some(pkg), Some(f)) => {
            // An installed path (`…/share/<pkg>/…`), else a source tree
            // (symlink install resolves into it: `…/src/…/<pkg>/…`).
            let share = format!("share/{pkg}/");
            let dir = format!("/{pkg}/");
            if let Some(i) = f.find(&share) {
                Some(format!("{pkg}/{}{line}", &f[i + share.len()..]))
            } else if !f.starts_with('/') {
                Some(format!("{pkg}/{f}{line}"))
            } else if let Some(i) = f.rfind(&dir) {
                Some(format!("{pkg}/{}{line}", &f[i + dir.len()..]))
            } else {
                Some(format!("{f}{line}"))
            }
        }
        (None, Some(f)) => Some(format!("{f}{line}")),
        (Some(pkg), None) => Some(pkg.clone()),
        (None, None) => None,
    };
    (shown, package)
}

fn load_yaml(path: &Path) -> Result<serde_yaml::Value, LaunchEvalError> {
    let read_err = |detail: String| LaunchEvalError::Read {
        path: path.to_owned(),
        detail,
    };
    let text = std::fs::read_to_string(path).map_err(|e| read_err(e.to_string()))?;
    serde_yaml::from_str(&text).map_err(|e| read_err(e.to_string()))
}

fn read_report(path: &Path) -> Result<LaunchEval, LaunchEvalError> {
    let doc = load_yaml(path)?;
    let version = doc["version"].as_u64().unwrap_or(0);
    if version > REPORT_VERSION {
        return Err(LaunchEvalError::Version {
            what: "the missing-package report",
            found: version,
            known: REPORT_VERSION,
        });
    }
    Ok(LaunchEval {
        missing: unresolved_packages(&doc["unresolved_packages"]),
        node_packages: Vec::new(),
        stopped: false,
    })
}

/// `unresolved_packages` entries, in the sidecar report (version 1) and in a
/// partial model's `meta` (schema 8): `{package, referenced_by: [{origin:
/// {file, line}, scope, skipped}]}`.
fn unresolved_packages(list: &serde_yaml::Value) -> Vec<(String, Vec<MissingRef>)> {
    let mut missing = Vec::new();
    for entry in list.as_sequence().into_iter().flatten() {
        let Some(package) = entry["package"].as_str() else {
            continue;
        };
        let refs = entry["referenced_by"]
            .as_sequence()
            .into_iter()
            .flatten()
            .map(|r| MissingRef {
                file: r["origin"]["file"].as_str().unwrap_or("").to_owned(),
                line: r["origin"]["line"].as_u64(),
                skipped: r["skipped"].as_str().unwrap_or("").to_owned(),
            })
            .collect();
        missing.push((package.to_owned(), refs));
    }
    missing
}

fn read_model(path: &Path) -> Result<LaunchEval, LaunchEvalError> {
    let doc = load_yaml(path)?;
    let version = doc["meta"]["version"].as_u64().unwrap_or(0);
    if version > MODEL_VERSION {
        return Err(LaunchEvalError::Version {
            what: "the SystemModel",
            found: version,
            known: MODEL_VERSION,
        });
    }
    // A partial model (play_launch #406) lists what was missing in `meta`;
    // node packages are checked only once nothing is missing, as with the
    // sidecar report.
    if doc["meta"]["partial"].as_bool() == Some(true) {
        return Ok(LaunchEval {
            missing: unresolved_packages(&doc["meta"]["unresolved_packages"]),
            node_packages: Vec::new(),
            stopped: false,
        });
    }
    let scopes = &doc["structure"]["scopes"];
    let mut node_packages: Vec<NodePackage> = doc["structure"]["nodes"]
        .as_mapping()
        .into_iter()
        .flatten()
        .filter_map(|(fqn, node)| {
            let (started_by, started_by_package) = started_by(node, scopes);
            Some(NodePackage {
                package: node["pkg"].as_str()?.to_owned(),
                fqn: fqn.as_str()?.to_owned(),
                started_by,
                started_by_package,
            })
        })
        .collect();
    node_packages.sort();
    Ok(LaunchEval {
        missing: Vec::new(),
        node_packages,
        stopped: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::fixture_path;

    #[test]
    fn reads_the_missing_package_report() {
        let eval = read_report(&fixture_path("launch_eval/report.unresolved.yaml")).unwrap();
        assert_eq!(eval.missing.len(), 2);
        assert_eq!(eval.missing[0].0, "planning_launch");
        assert_eq!(
            eval.missing[0].1,
            vec![MissingRef {
                file: "launch/bringup.launch.xml".into(),
                line: Some(4),
                skipped: "include".into(),
            }]
        );
        assert_eq!(eval.missing[1].1[0].line, None);
    }

    #[test]
    fn reads_node_packages_from_the_model() {
        let eval = read_model(&fixture_path("launch_eval/system_model.yaml")).unwrap();
        let node = |package: &str, fqn: &str, by: &str, by_pkg: Option<&str>| NodePackage {
            package: package.into(),
            fqn: fqn.into(),
            started_by: Some(by.into()),
            started_by_package: by_pkg.map(Into::into),
        };
        assert_eq!(
            eval.node_packages,
            vec![
                node(
                    "lidar_driver",
                    "/sensing/lidar",
                    "launch/bringup.launch.xml:7",
                    None
                ),
                node(
                    "map_visualizer",
                    "/map/viz",
                    "my_launch/launch/components/map.launch.xml:41",
                    Some("my_launch")
                ),
                node(
                    "path_smoother",
                    "/planning/smoother",
                    "tier4_planning_launch/launch/scenario/planning.launch.xml:249",
                    Some("tier4_planning_launch")
                ),
            ]
        );
    }

    #[test]
    fn reads_the_missing_packages_of_a_partial_model() {
        let eval = read_model(&fixture_path("launch_eval/partial_model.yaml")).unwrap();
        assert!(eval.node_packages.is_empty());
        let names: Vec<&str> = eval.missing.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(names, ["planning_launch", "vehicle_description"]);
        let r = &eval.missing[0].1[0];
        assert_eq!(
            (r.file.as_str(), r.line, r.skipped.as_str()),
            ("launch/bringup.launch.xml", Some(4), "include")
        );
    }

    #[test]
    fn a_missing_package_in_xacro_stops_the_evaluation() {
        let stderr = std::fs::read_to_string(fixture_path("launch_eval/xacro_stderr.txt")).unwrap();
        let eval = stopped_at_missing_package(&stderr).unwrap();
        assert!(eval.stopped);
        assert_eq!(eval.missing[0].0, "imu_description");
        assert_eq!(
            eval.missing[0].1[0].file,
            "/ws/install/kit_description/share/kit_description/urdf/sensor_kit.xacro"
        );
        assert!(stopped_at_missing_package("Error: unexpected element").is_none());
    }

    #[test]
    fn refuses_newer_formats() {
        assert!(matches!(
            read_model(&fixture_path("launch_eval/model_v9.yaml")),
            Err(LaunchEvalError::Version { found: 9, .. })
        ));
    }
}
