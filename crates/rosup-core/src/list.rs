//! Static introspection of a project's packages (`rosup list`, design
//! `docs/dev/features/list.md`).
//!
//! Executables and launch files are found without building: executables
//! from `CMakeLists.txt` (`add_executable`, `ament_auto_add_executable`,
//! `rclcpp_components_register_node(... EXECUTABLE <name>)`) and Python
//! `console_scripts` entry points (`setup.py`, `setup.cfg`); launch files
//! from the package's `launch/` directory.

use std::collections::HashMap;
use std::path::Path;

use serde::Serialize;

use crate::project::{Project, ProjectError};

/// One package of the project with what static analysis finds in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PackageInfo {
    #[serde(rename = "package")]
    pub name: String,
    pub version: String,
    pub build_type: Option<String>,
    /// Source directory relative to the project root (`.` for a
    /// single-package project).
    pub path: String,
    /// Executables (`ros2 run` targets), sorted.
    pub nodes: Vec<String>,
    /// Launch file names (what `ros2 launch <pkg> <file>` takes), sorted.
    pub launches: Vec<String>,
}

/// The project's packages (workspace members, or the single package),
/// sorted by name. With `package`, only that one; an unknown name is an
/// error.
pub fn packages(project: &Project, package: Option<&str>) -> Result<Vec<PackageInfo>, ListError> {
    let mut out = Vec::new();
    for (dir, manifest) in project.package_dirs()? {
        if package.is_some_and(|p| p != manifest.name) {
            continue;
        }
        let rel = dir.strip_prefix(&project.root).unwrap_or(&dir);
        let path = if rel.as_os_str().is_empty() {
            ".".to_owned()
        } else {
            rel.display().to_string()
        };
        out.push(PackageInfo {
            nodes: executables(&dir),
            launches: launch_files(&dir),
            name: manifest.name,
            version: manifest.version,
            build_type: manifest.build_type,
            path,
        });
    }
    if let Some(p) = package
        && out.is_empty()
    {
        return Err(ListError::UnknownPackage(p.to_owned()));
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

#[derive(Debug, thiserror::Error)]
pub enum ListError {
    #[error(transparent)]
    Project(#[from] ProjectError),
    #[error("package `{0}` not found in the project")]
    UnknownPackage(String),
}

/// Executables a package provides, from its build files. Sorted, unique.
pub fn executables(pkg_dir: &Path) -> Vec<String> {
    let read = |name: &str| std::fs::read_to_string(pkg_dir.join(name)).ok();
    let mut names = Vec::new();
    if let Some(cmake) = read("CMakeLists.txt") {
        names.extend(cmake_executables(&cmake));
    }
    if let Some(setup_py) = read("setup.py") {
        names.extend(setup_py_console_scripts(&setup_py));
    }
    if let Some(setup_cfg) = read("setup.cfg") {
        names.extend(setup_cfg_console_scripts(&setup_cfg));
    }
    if let Some(cargo) = read("Cargo.toml") {
        names.extend(cargo_binaries(pkg_dir, &cargo));
    }
    names.sort();
    names.dedup();
    names
}

/// The binaries of a Rust package, as cargo names them: each `[[bin]]`,
/// the package name for `src/main.rs`, and each `src/bin/<name>.rs` or
/// `src/bin/<name>/main.rs` (ament_cargo installs them as executables).
pub fn cargo_binaries(pkg_dir: &Path, cargo_toml: &str) -> Vec<String> {
    let Ok(doc) = cargo_toml.parse::<toml::Table>() else {
        return Vec::new();
    };
    let mut names: Vec<String> = doc
        .get("bin")
        .and_then(|b| b.as_array())
        .into_iter()
        .flatten()
        .filter_map(|b| b.get("name")?.as_str().map(str::to_owned))
        .collect();
    let autobins = doc
        .get("package")
        .and_then(|p| p.get("autobins"))
        .and_then(toml::Value::as_bool)
        != Some(false);
    if autobins {
        if pkg_dir.join("src/main.rs").is_file()
            && let Some(name) = doc
                .get("package")
                .and_then(|p| p.get("name"))
                .and_then(|n| n.as_str())
        {
            names.push(name.to_owned());
        }
        for e in std::fs::read_dir(pkg_dir.join("src/bin"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = e.path();
            let name = if path.extension().is_some_and(|x| x == "rs") {
                path.file_stem()
            } else if path.join("main.rs").is_file() {
                path.file_name()
            } else {
                None
            };
            if let Some(n) = name.and_then(|n| n.to_str()) {
                names.push(n.to_owned());
            }
        }
    }
    names
}

/// Names of the launch files under `<pkg>/launch/` (recursively): Python,
/// XML, and YAML files and `*.launch`. `ros2 launch` finds a launch file
/// by name anywhere in the package's share directory, so the name is what
/// it takes. Sorted, unique.
pub fn launch_files(pkg_dir: &Path) -> Vec<String> {
    fn walk(dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if path.is_dir() {
                if name != "__pycache__" && !name.starts_with('.') {
                    walk(&path, out);
                }
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if matches!(ext, "py" | "xml" | "yaml" | "yml" | "launch") && name != "__init__.py" {
                out.push(name);
            }
        }
    }
    let mut out = Vec::new();
    walk(&pkg_dir.join("launch"), &mut out);
    out.sort();
    out.dedup();
    out
}

// ── CMake ─────────────────────────────────────────────────────────────────────

/// A CMake command invocation: lowercased name and its arguments (quotes
/// removed).
struct CmakeCall {
    name: String,
    args: Vec<String>,
}

/// Split CMake source into command invocations. Handles `#` line comments,
/// quoted arguments, and nested parentheses; bracket arguments and
/// comments are not supported.
fn cmake_calls(src: &str) -> Vec<CmakeCall> {
    let chars: Vec<char> = src.chars().collect();
    let mut calls = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if !(c.is_ascii_alphabetic() || c == '_') {
            i += 1;
            continue;
        }
        let start = i;
        while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
            i += 1;
        }
        let name: String = chars[start..i].iter().collect();
        let mut j = i;
        while j < chars.len() && (chars[j] == ' ' || chars[j] == '\t') {
            j += 1;
        }
        if j >= chars.len() || chars[j] != '(' {
            continue;
        }
        // Arguments up to the matching parenthesis.
        let mut args = Vec::new();
        let mut cur = String::new();
        let mut depth = 0usize;
        j += 1;
        while j < chars.len() {
            let c = chars[j];
            match c {
                '"' => {
                    j += 1;
                    while j < chars.len() && chars[j] != '"' {
                        if chars[j] == '\\' && j + 1 < chars.len() {
                            j += 1;
                        }
                        cur.push(chars[j]);
                        j += 1;
                    }
                }
                '#' => {
                    while j < chars.len() && chars[j] != '\n' {
                        j += 1;
                    }
                    continue;
                }
                '(' => {
                    depth += 1;
                    cur.push(c);
                }
                ')' if depth == 0 => {
                    j += 1;
                    break;
                }
                ')' => {
                    depth -= 1;
                    cur.push(c);
                }
                c if c.is_whitespace() => {
                    if !cur.is_empty() {
                        args.push(std::mem::take(&mut cur));
                    }
                }
                c => cur.push(c),
            }
            j += 1;
        }
        if !cur.is_empty() {
            args.push(cur);
        }
        calls.push(CmakeCall {
            name: name.to_ascii_lowercase(),
            args,
        });
        i = j;
    }
    calls
}

/// Substitute `${VAR}` references from `vars`; `None` when a reference
/// cannot be resolved.
fn expand(value: &str, vars: &HashMap<String, String>) -> Option<String> {
    let mut out = String::new();
    let mut rest = value;
    while let Some(pos) = rest.find("${") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 2..];
        let end = after.find('}')?;
        out.push_str(vars.get(&after[..end])?);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// Executable targets declared in a `CMakeLists.txt`: `add_executable`,
/// `ament_auto_add_executable` (not `IMPORTED` / `ALIAS`), and the
/// `EXECUTABLE` of `rclcpp_components_register_node`. `${PROJECT_NAME}`
/// and single-value `set()` variables are expanded; names that still
/// reference unknown variables are skipped.
pub fn cmake_executables(src: &str) -> Vec<String> {
    let mut vars: HashMap<String, String> = HashMap::new();
    let mut names = Vec::new();
    for call in cmake_calls(src) {
        let args = &call.args;
        let name = match call.name.as_str() {
            "project" => {
                if let Some(p) = args.first() {
                    vars.insert("PROJECT_NAME".to_owned(), p.clone());
                }
                None
            }
            "set" if args.len() == 2 => {
                if let Some(v) = expand(&args[1], &vars) {
                    vars.insert(args[0].clone(), v);
                }
                None
            }
            "add_executable" | "ament_auto_add_executable" => {
                let special = args.get(1).is_some_and(|a| a == "IMPORTED" || a == "ALIAS");
                if special { None } else { args.first() }
            }
            "rclcpp_components_register_node" => args
                .iter()
                .position(|a| a == "EXECUTABLE")
                .and_then(|i| args.get(i + 1)),
            _ => None,
        };
        if let Some(n) = name.and_then(|n| expand(n, &vars)) {
            names.push(n);
        }
    }
    names
}

// ── Python ────────────────────────────────────────────────────────────────────

/// The name of a `name = module:function` entry point.
fn entry_point_name(spec: &str) -> Option<String> {
    let (name, target) = spec.split_once('=')?;
    let name = name.trim();
    let valid = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'));
    (valid && target.contains(':')).then(|| name.to_owned())
}

/// `console_scripts` entry points in a `setup.py`: the string literals of
/// the list following `'console_scripts'`.
pub fn setup_py_console_scripts(src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut rest = src;
    while let Some(pos) = rest.find("console_scripts") {
        rest = &rest[pos + "console_scripts".len()..];
        let Some(open) = rest.find('[') else {
            break;
        };
        // Only a list that directly follows the key (`': [` / `=[`).
        if rest[..open].chars().any(|c| c.is_alphanumeric()) {
            continue;
        }
        let list = &rest[open + 1..];
        let end = list.find(']').unwrap_or(list.len());
        let body = &list[..end];
        // Adjacent literals form one string, as in Python
        // (`'talker =' ' pkg.talker:main'`, the rclpy examples' style); a
        // comma ends an entry.
        let mut entry: Option<String> = None;
        let mut finish = |entry: &mut Option<String>| {
            if let Some(n) = entry.take().and_then(|e| entry_point_name(&e)) {
                names.push(n);
            }
        };
        let mut chars = body.char_indices();
        while let Some((i, c)) = chars.next() {
            if c == '#' {
                for (_, c) in chars.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
                continue;
            }
            if c == ',' {
                finish(&mut entry);
                continue;
            }
            if c != '\'' && c != '"' {
                continue;
            }
            let lit_start = i + 1;
            let mut lit_end = body.len();
            for (j, d) in chars.by_ref() {
                if d == c {
                    lit_end = j;
                    break;
                }
            }
            entry
                .get_or_insert_with(String::new)
                .push_str(&body[lit_start..lit_end]);
        }
        finish(&mut entry);
        rest = &list[end..];
    }
    names
}

/// `console_scripts` entry points in a `setup.cfg`
/// (`[options.entry_points]`).
pub fn setup_cfg_console_scripts(src: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_section = false;
    let mut in_key = false;
    for line in src.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_section = trimmed == "[options.entry_points]";
            in_key = false;
            continue;
        }
        if !in_section || trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            in_key = false;
            if let Some((key, value)) = trimmed.split_once('=') {
                in_key = key.trim() == "console_scripts";
                if in_key && let Some(n) = entry_point_name(value) {
                    names.push(n);
                }
            }
            continue;
        }
        if in_key && let Some(n) = entry_point_name(trimmed) {
            names.push(n);
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{copy_fixture_dir, fixture, fixture_path};

    #[test]
    fn cmake_add_executable_and_components() {
        let names = cmake_executables(&fixture("list/cmake_nodes.txt"));
        assert_eq!(
            names,
            vec![
                "talker",
                "demo_cpp_listener",
                "auto_node",
                "component_exe",
                "renamed_node",
            ]
        );
    }

    #[test]
    fn cmake_skips_imported_alias_comments_and_unknown_vars() {
        let names = cmake_executables(&fixture("list/cmake_skipped.txt"));
        assert_eq!(names, vec!["real_one"]);
    }

    #[test]
    fn setup_py_console_scripts_parsed() {
        let names = setup_py_console_scripts(&fixture("list/setup.py"));
        assert_eq!(names, vec!["talker", "listener", "dash-name", "split_name"]);
    }

    #[test]
    fn cargo_binaries_listed() {
        let dir = fixture_path("list/rust_pkg");
        let mut names = executables(&dir);
        names.sort();
        assert_eq!(
            names,
            vec!["extra", "minimal_pub_sub", "minimal_subscriber", "tool"]
        );
    }

    #[test]
    fn setup_cfg_console_scripts_parsed() {
        let names = setup_cfg_console_scripts(&fixture("list/setup.cfg"));
        assert_eq!(names, vec!["inline_node", "cfg_talker", "cfg_listener"]);
    }

    #[test]
    fn launch_files_recursive_and_filtered() {
        let dir = fixture_path("workspaces/list_ws/src/cpp_pkg");
        assert_eq!(
            launch_files(&dir),
            vec!["inner.launch.yaml", "robot.launch.py", "sensors.launch.xml"]
        );
    }

    #[test]
    fn packages_in_workspace() {
        let tmp = tempfile::TempDir::new().unwrap();
        copy_fixture_dir("workspaces/list_ws", tmp.path());
        let project = Project::load_at(tmp.path()).unwrap();
        let pkgs = packages(&project, None).unwrap();
        let names: Vec<&str> = pkgs.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["cpp_pkg", "py_pkg"]);
        assert_eq!(pkgs[0].nodes, vec!["cpp_node", "cpp_pkg_component"]);
        assert_eq!(pkgs[0].path, "src/cpp_pkg");
        assert_eq!(pkgs[1].nodes, vec!["py_listener", "py_talker"]);
        assert_eq!(pkgs[1].launches, vec!["py.launch.py"]);
        assert_eq!(pkgs[1].build_type.as_deref(), Some("ament_python"));

        let one = packages(&project, Some("py_pkg")).unwrap();
        assert_eq!(one.len(), 1);
        assert!(matches!(
            packages(&project, Some("nope")),
            Err(ListError::UnknownPackage(_))
        ));
    }
}
