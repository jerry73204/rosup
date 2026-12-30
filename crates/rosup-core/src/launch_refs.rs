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
    /// Inside a part of the launch that an argument turns on or off
    /// (`if=` / `unless=`, `<xacro:if>`, `condition=IfCondition(…)`): needed
    /// only when that part runs.
    pub conditional: bool,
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
        let conditional = conditional_lines(&text, &ext);
        for (i, line) in text.lines().enumerate() {
            for package in references_in_line(line, python) {
                refs.push(Reference {
                    package,
                    file: rel.clone(),
                    line: i + 1,
                    conditional: conditional.get(i).copied().unwrap_or(false),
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
            // Tests, examples, samples and deprecated files are not what a
            // launch of the package runs.
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "test"
                        | "tests"
                        | "build"
                        | "example"
                        | "examples"
                        | "sample"
                        | "samples"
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
        // `example.launch.py` and the like are examples, wherever they sit.
        if name.starts_with("example") {
            continue;
        }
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

/// For each line of `text` (comments already blanked), whether it lies in a
/// part of the launch that an argument turns on or off.
fn conditional_lines(text: &str, ext: &str) -> Vec<bool> {
    let n = text.lines().count();
    let mut marks = vec![false; n];
    let line_of = |offset: usize| text[..offset].matches('\n').count();
    let mut mark = |from: usize, to: usize| {
        for m in marks
            .iter_mut()
            .take((line_of(to) + 1).min(n))
            .skip(line_of(from))
        {
            *m = true;
        }
    };
    match ext {
        "py" => {
            // The call that has `condition=…`: `Node(…, condition=IfCondition(…))`,
            // `GroupAction([…], condition=…)`.
            let bytes = text.as_bytes();
            let mut from = 0;
            while let Some(i) = text[from..].find("condition") {
                let at = from + i;
                from = at + "condition".len();
                let rest = text[from..].trim_start();
                if !rest.starts_with('=') || rest.starts_with("==") {
                    continue;
                }
                // The innermost open parenthesis before it, and its match.
                let mut depth = 0i32;
                let mut open = None;
                for j in (0..at).rev() {
                    match bytes[j] {
                        b')' | b']' => depth += 1,
                        b'(' | b'[' if depth == 0 => {
                            open = Some(j);
                            break;
                        }
                        b'(' | b'[' => depth -= 1,
                        _ => {}
                    }
                }
                let Some(open) = open else { continue };
                let mut depth = 0i32;
                let mut close = text.len();
                for (j, b) in bytes.iter().enumerate().skip(open) {
                    match b {
                        b'(' | b'[' => depth += 1,
                        b')' | b']' => {
                            depth -= 1;
                            if depth == 0 {
                                close = j;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                mark(open, close);
            }
        }
        "yaml" | "yml" => {
            // `if:` / `unless:` makes the mapping it sits in conditional.
            let lines: Vec<&str> = text.lines().collect();
            let indent = |l: &str| l.len() - l.trim_start_matches([' ', '-']).len();
            for (i, l) in lines.iter().enumerate() {
                let t = l.trim_start_matches([' ', '-']);
                if !(t.starts_with("if:") || t.starts_with("unless:")) {
                    continue;
                }
                let level = indent(l);
                let mut start = i;
                while start > 0 && (lines[start].trim().is_empty() || indent(lines[start]) >= level)
                {
                    if lines[start].trim_start().starts_with('-') && indent(lines[start]) <= level {
                        break;
                    }
                    start -= 1;
                }
                let mut end = i;
                while end + 1 < lines.len()
                    && (lines[end + 1].trim().is_empty() || indent(lines[end + 1]) >= level)
                    && !lines[end + 1].trim_start().starts_with('-')
                {
                    end += 1;
                }
                for m in marks.iter_mut().take(end + 1).skip(start) {
                    *m = true;
                }
            }
        }
        _ => {
            // XML: elements with `if=` / `unless=` (launch) and
            // `<xacro:if>` / `<xacro:unless>`, from their start tag to their
            // end tag.
            let mut stack: Vec<(String, bool, usize)> = Vec::new();
            let mut from = 0;
            while let Some(i) = text[from..].find('<') {
                let start = from + i;
                let Some(len) = text[start..].find('>') else {
                    break;
                };
                let end = start + len;
                from = end + 1;
                let tag = &text[start + 1..end];
                if tag.starts_with('?') || tag.starts_with('!') {
                    continue;
                }
                if let Some(name) = tag.strip_prefix('/') {
                    let name = name.trim();
                    if let Some(pos) = stack.iter().rposition(|(n, _, _)| n == name) {
                        for (_, own, open) in stack.drain(pos..) {
                            if own {
                                mark(open, end);
                            }
                        }
                    }
                    continue;
                }
                let name: String = tag
                    .chars()
                    .take_while(|c| !c.is_whitespace() && *c != '/')
                    .collect();
                let has_attr = |attr: &str| {
                    tag.split_whitespace()
                        .any(|w| w.starts_with(&format!("{attr}=")))
                };
                let own = has_attr("if")
                    || has_attr("unless")
                    || name == "xacro:if"
                    || name == "xacro:unless";
                if tag.trim_end().ends_with('/') {
                    if own {
                        mark(start, end);
                    }
                } else {
                    stack.push((name, own, start));
                }
            }
            // An element left open runs to the end of the file.
            for (_, own, open) in stack {
                if own {
                    mark(open, text.len());
                }
            }
        }
    }
    marks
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
        let found: Vec<(String, String, bool)> = scan_package(&dir)
            .into_iter()
            .map(|r| (r.package, r.file.display().to_string(), r.conditional))
            .collect();
        let expect = |pkg: &str, file: &str, cond: bool| (pkg.to_owned(), file.to_owned(), cond);
        let xml = "launch/planning.launch.xml";
        let py = "launch/sensing.launch.py";
        assert_eq!(
            found,
            vec![
                expect("planning_launch", xml, false),
                expect("declared_pkg", xml, false),
                expect("rclcpp_components", xml, false),
                expect("path_smoother", xml, false),
                expect("sim_pkg", xml, true),
                expect("optional_launch", xml, true),
                expect("sensor_config", py, false),
                expect("lidar_driver", py, false),
                expect("lidar_description", py, false),
                expect("camera_driver", py, true),
                expect("rviz2", "launch/tools.launch.yaml", false),
                expect("plotjuggler", "launch/tools.launch.yaml", true),
                expect("imu_description", "urdf/vehicle.xacro", false),
                expect("gnss_description", "urdf/vehicle.xacro", true),
            ]
        );
    }
}
