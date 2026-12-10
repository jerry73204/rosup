use std::path::Path;

/// Check whether `pkg_name` is installed in any prefix on `AMENT_PREFIX_PATH`.
pub fn is_installed(pkg_name: &str) -> bool {
    let prefix_path = std::env::var("AMENT_PREFIX_PATH").unwrap_or_default();
    is_installed_in(&prefix_path, pkg_name)
}

/// Version of `pkg_name` from the first prefix on `AMENT_PREFIX_PATH` that
/// has it (`<prefix>/share/<pkg>/package.xml`).
pub fn installed_version(pkg_name: &str) -> Option<String> {
    let prefix_path = std::env::var("AMENT_PREFIX_PATH").unwrap_or_default();
    installed_version_in(&prefix_path, pkg_name)
}

/// Inner function of [`installed_version`] for testability.
pub fn installed_version_in(prefix_path: &str, pkg_name: &str) -> Option<String> {
    prefix_path
        .split(':')
        .filter(|p| !p.is_empty())
        .map(|prefix| {
            Path::new(prefix)
                .join("share")
                .join(pkg_name)
                .join("package.xml")
        })
        .find(|xml| xml.exists())
        .and_then(|xml| crate::package_xml::parse_file(&xml).ok())
        .map(|m| m.version)
}

/// Inner function that takes the prefix path string for testability.
pub fn is_installed_in(prefix_path: &str, pkg_name: &str) -> bool {
    if prefix_path.is_empty() {
        return false;
    }
    prefix_path.split(':').any(|prefix| {
        Path::new(prefix)
            .join("share/ament_index/resource_index/packages")
            .join(pkg_name)
            .exists()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    #[test]
    fn installed_version_reads_share_package_xml() {
        let empty = TempDir::new().unwrap();
        let prefix = TempDir::new().unwrap();
        let share = prefix.path().join("share/my_robot_nav");
        fs::create_dir_all(&share).unwrap();
        fs::copy(
            crate::test_helpers::fixture_path("package_xml/basic.xml"),
            share.join("package.xml"),
        )
        .unwrap();
        let path = format!("{}:{}", empty.path().display(), prefix.path().display());
        assert_eq!(
            installed_version_in(&path, "my_robot_nav").as_deref(),
            Some("0.1.0")
        );
        assert_eq!(installed_version_in(&path, "other"), None);
    }

    fn make_ament_prefix(pkg_name: &str) -> TempDir {
        let tmp = TempDir::new().unwrap();
        let pkg_dir = tmp.path().join("share/ament_index/resource_index/packages");
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::write(pkg_dir.join(pkg_name), "").unwrap();
        tmp
    }

    #[test]
    fn detects_installed_package() {
        let prefix = make_ament_prefix("rclcpp");
        assert!(is_installed_in(
            &prefix.path().display().to_string(),
            "rclcpp"
        ));
    }

    #[test]
    fn returns_false_for_missing_package() {
        let prefix = make_ament_prefix("rclcpp");
        assert!(!is_installed_in(
            &prefix.path().display().to_string(),
            "sensor_msgs"
        ));
    }

    #[test]
    fn checks_multiple_prefixes() {
        let p1 = make_ament_prefix("rclcpp");
        let p2 = make_ament_prefix("sensor_msgs");
        let prefix_path = format!("{}:{}", p1.path().display(), p2.path().display());
        assert!(is_installed_in(&prefix_path, "rclcpp"));
        assert!(is_installed_in(&prefix_path, "sensor_msgs"));
        assert!(!is_installed_in(&prefix_path, "nav2_core"));
    }

    #[test]
    fn returns_false_for_empty_prefix_path() {
        assert!(!is_installed_in("", "rclcpp"));
    }

    #[test]
    fn detects_real_humble_packages() {
        // Verify against the actual humble install if present.
        let humble = "/opt/ros/humble";
        if !std::path::Path::new(humble).exists() {
            return;
        }
        assert!(is_installed_in(humble, "rclcpp"));
        assert!(is_installed_in(humble, "ament_cmake"));
        assert!(!is_installed_in(humble, "nonexistent_package_xyz"));
    }
}
