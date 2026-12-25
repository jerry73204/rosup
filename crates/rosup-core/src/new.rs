//! Package scaffolding — `rosup new`.
//!
//! Creates a new ROS 2 package directory with build-system files, a valid
//! `package.xml`, and a `rosup.toml`.

use std::path::{Path, PathBuf};
use thiserror::Error;

// ── BuildType ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BuildType {
    #[default]
    AmentCmake,
    AmentPython,
}

impl std::str::FromStr for BuildType {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "ament_cmake" => Ok(Self::AmentCmake),
            "ament_python" => Ok(Self::AmentPython),
            other => Err(format!(
                "unknown build type `{other}`; expected ament_cmake or ament_python"
            )),
        }
    }
}

impl std::fmt::Display for BuildType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AmentCmake => f.write_str("ament_cmake"),
            Self::AmentPython => f.write_str("ament_python"),
        }
    }
}

// ── Error ─────────────────────────────────────────────────────────────────────

#[derive(Debug, Error)]
pub enum NewError {
    #[error("destination `{0}` already exists")]
    AlreadyExists(PathBuf),
    #[error("failed to create {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

// ── Options ───────────────────────────────────────────────────────────────────

pub struct NewOptions<'a> {
    /// Package name (also the new directory name).
    pub name: &'a str,
    /// Build system to use.
    pub build_type: BuildType,
    /// ROS distribution (e.g. "humble"). Written into `[resolve]` in `rosup.toml`.
    pub ros_distro: &'a str,
    /// Additional `<depend>` entries for `package.xml`.
    pub deps: &'a [String],
    /// If `Some`, generate a starter node file with this name.
    pub node_name: Option<&'a str>,
    /// Parent directory in which `<name>/` is created.
    pub destination: &'a Path,
}

// ── Public API ────────────────────────────────────────────────────────────────

/// Scaffold a new ROS 2 package directory and return its path.
///
/// Creates `<destination>/<name>/` with `package.xml`, build-system files, and
/// a `rosup.toml`.  Fails if the directory already exists.
pub fn scaffold(opts: &NewOptions<'_>) -> Result<PathBuf, NewError> {
    let pkg_dir = opts.destination.join(opts.name);
    if pkg_dir.exists() {
        return Err(NewError::AlreadyExists(pkg_dir));
    }

    fs_create_dir(&pkg_dir)?;
    fs_write(&pkg_dir.join("package.xml"), render_package_xml(opts))?;

    match opts.build_type {
        BuildType::AmentCmake => scaffold_ament_cmake(&pkg_dir, opts)?,
        BuildType::AmentPython => scaffold_ament_python(&pkg_dir, opts)?,
    }

    // Write rosup.toml directly — we know it's a single package.
    fs_write(
        &pkg_dir.join("rosup.toml"),
        format!(
            "[package]\nname = \"{}\"\n\n[resolve]\nros-distro = \"{}\"\n\n[build]\nprofile-dirs = true\n",
            opts.name, opts.ros_distro
        ),
    )?;

    // Add .rosup/ to .gitignore (new package won't have one yet).
    fs_write(&pkg_dir.join(".gitignore"), ".rosup/\n")?;

    Ok(pkg_dir)
}

/// The `<depend>` entries: those asked for, plus the client library a
/// starter node includes (`rclcpp` or `rclpy`) when it is not listed.
fn effective_deps(opts: &NewOptions<'_>) -> Vec<String> {
    let mut deps = opts.deps.to_vec();
    if opts.node_name.is_some() {
        let client = match opts.build_type {
            BuildType::AmentCmake => "rclcpp",
            BuildType::AmentPython => "rclpy",
        };
        if !deps.iter().any(|d| d == client) {
            deps.insert(0, client.to_owned());
        }
    }
    deps
}

// ── ament_cmake ───────────────────────────────────────────────────────────────

fn scaffold_ament_cmake(pkg_dir: &Path, opts: &NewOptions<'_>) -> Result<(), NewError> {
    fs_create_dir(&pkg_dir.join("src"))?;
    fs_create_dir(&pkg_dir.join("include").join(opts.name))?;
    fs_write(&pkg_dir.join("CMakeLists.txt"), render_cmake(opts))?;

    if let Some(node) = opts.node_name {
        fs_write(
            &pkg_dir.join("src").join(format!("{node}.cpp")),
            render_cpp_node(node),
        )?;
    }

    Ok(())
}

fn render_cmake(opts: &NewOptions<'_>) -> String {
    let name = opts.name;
    let deps = effective_deps(opts);

    let mut lines: Vec<String> = vec!["find_package(ament_cmake REQUIRED)".to_owned()];
    for dep in &deps {
        lines.push(format!("find_package({dep} REQUIRED)"));
    }

    if let Some(node) = opts.node_name {
        // `<dep>_TARGETS` is what ament_export_targets and rosidl export;
        // `ament_target_dependencies` was removed in Lyrical and Rolling.
        let dep_list: String = deps
            .iter()
            .map(|d| format!("\n  ${{{d}_TARGETS}}"))
            .collect();
        lines.push(String::new());
        lines.push(format!(
            "add_executable({node} src/{node}.cpp)\n\
             target_link_libraries({node} PUBLIC{dep_list})\n\
             install(TARGETS {node} DESTINATION lib/${{PROJECT_NAME}})"
        ));
    }

    let body = lines.join("\n");

    format!(
        r#"cmake_minimum_required(VERSION 3.8)
project({name})

if(CMAKE_COMPILER_IS_GNUCXX OR CMAKE_CXX_COMPILER_ID MATCHES "Clang")
  add_compile_options(-Wall -Wextra -Wpedantic)
endif()

{body}

if(BUILD_TESTING)
  find_package(ament_lint_auto REQUIRED)
  ament_lint_auto_find_test_dependencies()
endif()

ament_package()
"#
    )
}

fn render_cpp_node(node: &str) -> String {
    let class_name = to_pascal_case(node);
    format!(
        r#"#include "rclcpp/rclcpp.hpp"

class {class_name} : public rclcpp::Node
{{
public:
  {class_name}()
  : Node("{node}")
  {{}}
}};

int main(int argc, char * argv[])
{{
  rclcpp::init(argc, argv);
  rclcpp::spin(std::make_shared<{class_name}>());
  rclcpp::shutdown();
  return 0;
}}
"#
    )
}

// ── ament_python ──────────────────────────────────────────────────────────────

fn scaffold_ament_python(pkg_dir: &Path, opts: &NewOptions<'_>) -> Result<(), NewError> {
    let name = opts.name;

    // resource/<name> — ament resource index marker.
    let resource_dir = pkg_dir.join("resource");
    fs_create_dir(&resource_dir)?;
    fs_write(&resource_dir.join(name), "")?;

    // Python package directory.
    let py_pkg = pkg_dir.join(name);
    fs_create_dir(&py_pkg)?;
    fs_write(&py_pkg.join("__init__.py"), "")?;

    if let Some(node) = opts.node_name {
        fs_write(&py_pkg.join(format!("{node}.py")), render_py_node(node))?;
    }

    fs_write(&pkg_dir.join("setup.py"), render_setup_py(opts))?;
    fs_write(&pkg_dir.join("setup.cfg"), render_setup_cfg(name))?;

    Ok(())
}

fn render_setup_py(opts: &NewOptions<'_>) -> String {
    let name = opts.name;
    let entry_points = match opts.node_name {
        Some(node) => format!("'{node} = {name}.{node}:main',\n        "),
        None => String::new(),
    };
    format!(
        r#"from setuptools import find_packages, setup

package_name = '{name}'

setup(
    name=package_name,
    version='0.0.0',
    packages=find_packages(exclude=['test']),
    data_files=[
        ('share/ament_index/resource_index/packages',
            ['resource/' + package_name]),
        ('share/' + package_name, ['package.xml']),
    ],
    install_requires=['setuptools'],
    zip_safe=True,
    maintainer='user',
    maintainer_email='user@todo.todo',
    description='TODO: Package description',
    license='TODO: License declaration',
    tests_require=['pytest'],
    entry_points={{
        'console_scripts': [
            {entry_points}
        ],
    }},
)
"#
    )
}

fn render_setup_cfg(name: &str) -> String {
    format!("[develop]\nscript_dir=$base/lib/{name}\n[install]\ninstall_scripts=$base/lib/{name}\n")
}

fn render_py_node(node: &str) -> String {
    let class_name = to_pascal_case(node);
    format!(
        r#"import rclpy
from rclpy.node import Node


class {class_name}(Node):
    def __init__(self):
        super().__init__('{node}')


def main(args=None):
    rclpy.init(args=args)
    node = {class_name}()
    rclpy.spin(node)
    node.destroy_node()
    rclpy.shutdown()


if __name__ == '__main__':
    main()
"#
    )
}

// ── package.xml ───────────────────────────────────────────────────────────────

fn render_package_xml(opts: &NewOptions<'_>) -> String {
    let name = opts.name;
    let build_type = opts.build_type;
    // ament_python is a build type, not a package: `ros2 pkg create` gives
    // Python packages no buildtool dependency.
    let buildtool = match build_type {
        BuildType::AmentCmake => "  <buildtool_depend>ament_cmake</buildtool_depend>\n\n",
        BuildType::AmentPython => "",
    };

    let deps = effective_deps(opts);
    let dep_section = if deps.is_empty() {
        String::new()
    } else {
        let lines: String = deps
            .iter()
            .map(|d| format!("  <depend>{d}</depend>\n"))
            .collect();
        format!("{lines}\n")
    };

    let test_deps: String = match build_type {
        BuildType::AmentCmake => &["ament_lint_auto", "ament_lint_common"][..],
        BuildType::AmentPython => &[
            "ament_copyright",
            "ament_flake8",
            "ament_pep257",
            "python3-pytest",
        ][..],
    }
    .iter()
    .map(|d| format!("  <test_depend>{d}</test_depend>\n"))
    .collect();

    format!(
        r#"<?xml version="1.0"?>
<?xml-model href="http://download.ros.org/schema/package_format3.xsd" schematypens="http://www.w3.org/2001/XMLSchema"?>
<package format="3">
  <name>{name}</name>
  <version>0.0.0</version>
  <description>TODO: Package description</description>
  <maintainer email="user@todo.todo">user</maintainer>
  <license>TODO: License declaration</license>

{buildtool}{dep_section}{test_deps}
  <export>
    <build_type>{build_type}</build_type>
  </export>
</package>
"#
    )
}

// ── utilities ─────────────────────────────────────────────────────────────────

fn fs_create_dir(path: &Path) -> Result<(), NewError> {
    std::fs::create_dir_all(path).map_err(|e| NewError::Io {
        path: path.to_owned(),
        source: e,
    })
}

fn fs_write(path: &Path, content: impl AsRef<[u8]>) -> Result<(), NewError> {
    std::fs::write(path, content).map_err(|e| NewError::Io {
        path: path.to_owned(),
        source: e,
    })
}

/// Convert `snake_case` or `kebab-case` to `PascalCase`.
fn to_pascal_case(s: &str) -> String {
    s.split(['_', '-'])
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut chars = p.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            }
        })
        .collect()
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn opts<'a>(
        name: &'a str,
        build_type: BuildType,
        deps: &'a [String],
        node_name: Option<&'a str>,
        destination: &'a Path,
    ) -> NewOptions<'a> {
        NewOptions {
            name,
            ros_distro: "humble",
            build_type,
            deps,
            node_name,
            destination,
        }
    }

    #[test]
    fn scaffold_ament_cmake_creates_expected_files() {
        let tmp = TempDir::new().unwrap();
        let pkg = scaffold(&opts(
            "my_pkg",
            BuildType::AmentCmake,
            &[],
            None,
            tmp.path(),
        ))
        .unwrap();
        assert!(pkg.join("package.xml").exists());
        assert!(pkg.join("CMakeLists.txt").exists());
        assert!(pkg.join("rosup.toml").exists());
        assert!(pkg.join("src").is_dir());
        assert!(pkg.join("include/my_pkg").is_dir());
        // No node file by default.
        assert!(!pkg.join("src/my_pkg.cpp").exists());
    }

    #[test]
    fn scaffold_ament_python_creates_expected_files() {
        let tmp = TempDir::new().unwrap();
        let pkg = scaffold(&opts(
            "my_py_pkg",
            BuildType::AmentPython,
            &[],
            None,
            tmp.path(),
        ))
        .unwrap();
        assert!(pkg.join("package.xml").exists());
        assert!(pkg.join("setup.py").exists());
        assert!(pkg.join("setup.cfg").exists());
        assert!(pkg.join("resource/my_py_pkg").exists());
        assert!(pkg.join("my_py_pkg/__init__.py").exists());
        assert!(pkg.join("rosup.toml").exists());
    }

    #[test]
    fn scaffold_cmake_with_node_creates_cpp_file() {
        let tmp = TempDir::new().unwrap();
        let pkg = scaffold(&opts(
            "my_pkg",
            BuildType::AmentCmake,
            &[],
            Some("talker"),
            tmp.path(),
        ))
        .unwrap();
        assert!(pkg.join("src/talker.cpp").exists());
        let cmake = std::fs::read_to_string(pkg.join("CMakeLists.txt")).unwrap();
        assert!(cmake.contains("add_executable(talker"));
    }

    #[test]
    fn starter_node_declares_its_client_library() {
        let tmp = TempDir::new().unwrap();
        let pkg = scaffold(&opts(
            "cpp_pkg",
            BuildType::AmentCmake,
            &[],
            Some("talker"),
            tmp.path(),
        ))
        .unwrap();
        let xml = std::fs::read_to_string(pkg.join("package.xml")).unwrap();
        assert!(xml.contains("  <depend>rclcpp</depend>\n"), "{xml}");
        let cmake = std::fs::read_to_string(pkg.join("CMakeLists.txt")).unwrap();
        assert!(cmake.contains("find_package(rclcpp REQUIRED)"), "{cmake}");
        assert!(
            cmake.contains("target_link_libraries(talker PUBLIC\n  ${rclcpp_TARGETS})"),
            "{cmake}"
        );

        let deps = vec!["rclpy".to_owned()];
        let pkg = scaffold(&opts(
            "py_pkg",
            BuildType::AmentPython,
            &deps,
            Some("listener"),
            tmp.path(),
        ))
        .unwrap();
        let xml = std::fs::read_to_string(pkg.join("package.xml")).unwrap();
        assert_eq!(xml.matches("<depend>rclpy</depend>").count(), 1, "{xml}");
        // ament_python is not a package; rosdep cannot resolve it.
        assert!(!xml.contains("buildtool_depend"), "{xml}");
    }

    #[test]
    fn generated_package_xml_parses_with_even_indentation() {
        let tmp = TempDir::new().unwrap();
        for build_type in [BuildType::AmentCmake, BuildType::AmentPython] {
            let pkg = scaffold(&opts(
                &format!("pkg_{build_type}"),
                build_type,
                &[],
                Some("node"),
                tmp.path(),
            ))
            .unwrap();
            let path = pkg.join("package.xml");
            let xml = std::fs::read_to_string(&path).unwrap();
            for line in xml.lines().filter(|l| l.contains("_depend>")) {
                assert!(
                    line.starts_with("  <") && !line.starts_with("   "),
                    "{line:?}"
                );
            }
            let parsed = crate::package_xml::parse_file(&path).unwrap();
            assert!(!parsed.deps.test_depend.is_empty());
            assert_eq!(parsed.deps.depend.len(), 1);
        }
    }

    #[test]
    fn scaffold_python_with_node_creates_py_file() {
        let tmp = TempDir::new().unwrap();
        let pkg = scaffold(&opts(
            "my_py_pkg",
            BuildType::AmentPython,
            &[],
            Some("listener"),
            tmp.path(),
        ))
        .unwrap();
        assert!(pkg.join("my_py_pkg/listener.py").exists());
        let setup = std::fs::read_to_string(pkg.join("setup.py")).unwrap();
        assert!(setup.contains("listener = my_py_pkg.listener:main"));
    }

    #[test]
    fn scaffold_errors_if_directory_already_exists() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir_all(tmp.path().join("my_pkg")).unwrap();
        let err = scaffold(&opts(
            "my_pkg",
            BuildType::AmentCmake,
            &[],
            None,
            tmp.path(),
        ))
        .unwrap_err();
        assert!(matches!(err, NewError::AlreadyExists(_)));
    }

    #[test]
    fn package_xml_contains_deps() {
        let tmp = TempDir::new().unwrap();
        let deps = vec!["rclcpp".to_owned(), "std_msgs".to_owned()];
        let pkg = scaffold(&opts(
            "my_pkg",
            BuildType::AmentCmake,
            &deps,
            None,
            tmp.path(),
        ))
        .unwrap();
        let xml = std::fs::read_to_string(pkg.join("package.xml")).unwrap();
        assert!(xml.contains("<depend>rclcpp</depend>"));
        assert!(xml.contains("<depend>std_msgs</depend>"));
    }

    #[test]
    fn rosup_toml_has_package_and_resolve_sections() {
        let tmp = TempDir::new().unwrap();
        let pkg = scaffold(&opts(
            "my_pkg",
            BuildType::AmentCmake,
            &[],
            None,
            tmp.path(),
        ))
        .unwrap();
        let toml = std::fs::read_to_string(pkg.join("rosup.toml")).unwrap();
        assert!(toml.contains("[package]"));
        assert!(toml.contains("name = \"my_pkg\""));
        assert!(toml.contains("[resolve]"));
        assert!(toml.contains("ros-distro = \"humble\""));
        assert!(toml.contains("profile-dirs = true"));
    }

    #[test]
    fn to_pascal_case_converts_correctly() {
        assert_eq!(to_pascal_case("my_node"), "MyNode");
        assert_eq!(to_pascal_case("talker"), "Talker");
        assert_eq!(to_pascal_case("my-node"), "MyNode");
        assert_eq!(to_pascal_case(""), "");
    }
}
