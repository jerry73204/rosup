//! Packages referenced at launch time (`rosup check`).
//!
//! A package can build and still fail at launch when a launch file, xacro
//! or URDF names a package no `package.xml` declares: Autoware's
//! `tier4_*_launch` packages load components they do not depend on. This
//! module finds the static references without running anything:
//!
//! - `$(find pkg)`, `$(find-pkg-share pkg)`, `$(find-pkg-prefix pkg)` in any
//!   scanned file;
//! - `pkg="…"` / `package="…"` attributes (launch XML: `<node>`,
//!   `<composable_node>`, …) and `pkg:` / `package:` keys (launch YAML);
//! - `FindPackageShare('pkg')`, `FindPackagePrefix('pkg')`,
//!   `get_package_share_directory('pkg')`, `get_package_prefix('pkg')` and
//!   `package='pkg'` in launch Python files.
//!
//! Values built from substitutions (`$(var …)`, `LaunchConfiguration`) are
//! not package names and are skipped. Plugin class names in parameter files
//! cannot be mapped to packages without an install and are not reported.

use std::path::{Path, PathBuf};

/// One reference to a package from a file of another package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub package: String,
    /// The file, relative to the referencing package's directory.
    pub file: PathBuf,
    /// 1-based line number.
    pub line: usize,
}

/// The package references in the launch, xacro and URDF files of the
/// package in `dir`, in file and line order. Tests (`test/` directories)
/// are skipped.
pub fn scan_package(dir: &Path) -> Vec<Reference> {
    let mut files = Vec::new();
    collect_files(dir, dir, false, &mut files);
    files.sort();
    let mut refs = Vec::new();
    for rel in files {
        let Ok(text) = std::fs::read_to_string(dir.join(&rel)) else {
            continue;
        };
        let ext = rel
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        let python = ext == "py";
        let text = strip_comments(&text, &ext);
        for (i, line) in text.lines().enumerate() {
            for package in references_in_line(line, python) {
                refs.push(Reference {
                    package,
                    file: rel.clone(),
                    line: i + 1,
                });
            }
        }
    }
    refs
}

/// Files worth scanning under `dir`: launch files (anything under a
/// `launch/` directory, or named `*.launch*`) and xacro / URDF files.
fn collect_files(root: &Path, dir: &Path, in_launch: bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            // Tests, examples and deprecated files are not what a launch
            // of the package runs.
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "test"
                        | "tests"
                        | "build"
                        | "example"
                        | "examples"
                        | "deprecated"
                        | "doc"
                        | "docs"
                )
            {
                continue;
            }
            collect_files(root, &path, in_launch || name == "launch", out);
            continue;
        }
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().into_owned())
            .unwrap_or_default();
        let launch_file = (in_launch
            && matches!(ext.as_str(), "py" | "xml" | "yaml" | "yml" | "launch")
            && name != "__init__.py")
            || name.contains(".launch");
        if (launch_file || matches!(ext.as_str(), "xacro" | "urdf"))
            && let Ok(rel) = path.strip_prefix(root)
        {
            out.push(rel.to_path_buf());
        }
    }
}

/// `text` with comments blanked out, keeping line numbers: `<!-- … -->` in
/// XML files, `#` comments and docstrings in Python, `#` comments in YAML.
fn strip_comments(text: &str, ext: &str) -> String {
    match ext {
        "py" => {
            let text = strip_between(&strip_between(text, "\"\"\"", "\"\"\""), "'''", "'''");
            text.lines()
                .map(|l| cut_hash_comment(l, true))
                .collect::<Vec<_>>()
                .join("\n")
        }
        "yaml" | "yml" => text
            .lines()
            .map(|l| cut_hash_comment(l, false))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => strip_between(text, "<!--", "-->"),
    }
}

/// Blank everything from each `open` to the next `close` (inclusive),
/// keeping newlines.
fn strip_between(text: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find(open) {
        out.push_str(&rest[..i]);
        let after = &rest[i + open.len()..];
        let end = after.find(close).map_or(after.len(), |j| j + close.len());
        out.extend(after[..end].chars().filter(|c| *c == '\n'));
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// `line` up to a `#` comment that is not inside quotes. YAML needs
/// whitespace (or the line start) before the `#`.
fn cut_hash_comment(line: &str, python: bool) -> &str {
    let mut quote: Option<char> = None;
    for (i, c) in line.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '#') if python || i == 0 || line[..i].ends_with([' ', '\t']) => {
                return &line[..i];
            }
            _ => {}
        }
    }
    line
}

/// Whether `s` can be a ROS package name.
fn is_package_name(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && s.starts_with(|c: char| c.is_ascii_alphabetic())
}

/// The package names referenced on one line.
fn references_in_line(line: &str, python: bool) -> Vec<String> {
    let mut out = Vec::new();
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') || trimmed.starts_with("<!--") {
        return out;
    }
    // $(find pkg), $(find-pkg-share pkg), $(find-pkg-prefix pkg)
    for sub in ["$(find ", "$(find-pkg-share ", "$(find-pkg-prefix "] {
        let mut rest = line;
        while let Some(i) = rest.find(sub) {
            rest = &rest[i + sub.len()..];
            let name: String = rest
                .trim_start()
                .chars()
                .take_while(|c| !matches!(c, ')' | ' ' | '/' | '"' | '\''))
                .collect();
            let after = rest.trim_start()[name.len()..].chars().next();
            // `$(find-pkg-share $(var x)_description)` is not a name.
            if is_package_name(&name) && matches!(after, Some(')')) {
                out.push(name);
            }
        }
    }
    if python {
        for call in [
            "FindPackageShare(",
            "FindPackagePrefix(",
            "get_package_share_directory(",
            "get_package_prefix(",
        ] {
            let mut rest = line;
            while let Some(i) = rest.find(call) {
                rest = &rest[i + call.len()..];
                let arg = rest.trim_start();
                let arg = arg.strip_prefix("package").map_or(arg, |a| {
                    a.trim_start().strip_prefix('=').unwrap_or(a).trim_start()
                });
                if let Some(name) = quoted(arg) {
                    out.push(name);
                }
            }
        }
        out.extend(keyword_values(line, "package="));
    } else {
        // XML attributes and YAML keys.
        for key in [" pkg=", " package=", "\tpkg=", "\tpackage="] {
            out.extend(keyword_values(line, key));
        }
        for key in ["pkg:", "package:"] {
            if let Some(v) = trimmed
                .trim_start_matches("- ")
                .strip_prefix(key)
                .map(str::trim)
            {
                let v = v.trim_matches(|c| c == '"' || c == '\'');
                if is_package_name(v) {
                    out.push(v.to_owned());
                }
            }
        }
    }
    out.dedup();
    out
}

/// The quoted package names after each `key` on the line.
fn keyword_values(line: &str, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(i) = rest.find(key) {
        rest = &rest[i + key.len()..];
        if let Some(name) = quoted(rest.trim_start()) {
            out.push(name);
        }
    }
    out
}

/// The package name in a leading `"…"` or `'…'`.
fn quoted(s: &str) -> Option<String> {
    let q = s.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let end = s[1..].find(q)?;
    let name = &s[1..1 + end];
    is_package_name(name).then(|| name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::fixture_path;

    #[test]
    fn finds_references_in_launch_xacro_and_python() {
        let dir = fixture_path("workspaces/launch_refs/my_launch");
        let found: Vec<(String, String)> = scan_package(&dir)
            .into_iter()
            .map(|r| (r.package, r.file.display().to_string()))
            .collect();
        let expect = |pkg: &str, file: &str| (pkg.to_owned(), file.to_owned());
        assert_eq!(
            found,
            vec![
                expect("planning_launch", "launch/planning.launch.xml"),
                expect("declared_pkg", "launch/planning.launch.xml"),
                expect("rclcpp_components", "launch/planning.launch.xml"),
                expect("path_smoother", "launch/planning.launch.xml"),
                expect("sensor_config", "launch/sensing.launch.py"),
                expect("lidar_driver", "launch/sensing.launch.py"),
                expect("lidar_description", "launch/sensing.launch.py"),
                expect("rviz2", "launch/tools.launch.yaml"),
                expect("imu_description", "urdf/vehicle.xacro"),
            ]
        );
    }
}
