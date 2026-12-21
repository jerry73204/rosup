//! Releasing packages: `rosup publish` (preflight + bloom-release) and
//! `rosup package` (a `.deb` per package via bloom-generate).
//!
//! Both delegate to bloom, the standard ROS release tool; rosup only checks
//! the preconditions and drives it. See `docs/dev/design/registry.md`.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use thiserror::Error;

use crate::{package_xml::PackageManifest, resolver::rosdistro::DistroCache, version::Version};

#[derive(Debug, Error)]
pub enum ReleaseError {
    #[error("{tool} not found on PATH\nhint: {hint}")]
    ToolMissing { tool: String, hint: String },
    #[error("{0} failed with {1}")]
    Command(String, std::process::ExitStatus),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

/// Install hint for the bloom tool chain.
pub const BLOOM_HINT: &str = "sudo apt install python3-bloom fakeroot dpkg-dev debhelper";

/// One preflight check of one package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub package: String,
    pub name: &'static str,
    pub ok: bool,
    pub detail: String,
}

/// Preflight of `rosup publish` for the packages of one repository.
///
/// - `package.xml` parsed (the caller passes parsed manifests);
/// - all packages share one version (bloom releases a repository at once);
/// - the version is newer than the one released in `cache` (if any);
/// - `CHANGELOG.rst` has a section for the version
///   (`catkin_generate_changelog` format: `X.Y.Z (YYYY-MM-DD)`);
/// - the git tree is clean;
/// - a tag named after the version exists.
pub fn preflight(
    packages: &[(PathBuf, PackageManifest)],
    cache: Option<&DistroCache>,
) -> Vec<Check> {
    let mut checks = Vec::new();
    let versions: std::collections::BTreeSet<&str> =
        packages.iter().map(|(_, m)| m.version.as_str()).collect();
    if versions.len() > 1 {
        checks.push(Check {
            package: "*".into(),
            name: "same version",
            ok: false,
            detail: format!(
                "packages of one repository must share a version, found {}",
                versions.into_iter().collect::<Vec<_>>().join(", ")
            ),
        });
    }
    for (dir, manifest) in packages {
        let pkg = manifest.name.clone();
        let version = manifest.version.as_str();
        checks.push(Check {
            package: pkg.clone(),
            name: "package.xml",
            ok: !version.is_empty(),
            detail: if version.is_empty() {
                "no <version>".into()
            } else {
                format!("version {version}")
            },
        });
        let released = cache
            .and_then(|c| c.lookup(&pkg))
            .and_then(|s| s.release.as_ref())
            .map(|r| r.version.clone())
            .filter(|v| !v.is_empty());
        checks.push(match released {
            Some(rel) => {
                let newer = Version::parse(version) > Version::parse(&rel);
                Check {
                    package: pkg.clone(),
                    name: "version bumped",
                    ok: newer,
                    detail: if newer {
                        format!("{version} > released {rel}")
                    } else {
                        format!("{version} is not newer than released {rel}")
                    },
                }
            }
            None => Check {
                package: pkg.clone(),
                name: "version bumped",
                ok: true,
                detail: "not released yet".into(),
            },
        });
        checks.push(changelog_check(&pkg, dir, version));
        checks.push(git_clean_check(&pkg, dir));
        checks.push(tag_check(&pkg, dir, version));
    }
    checks
}

fn changelog_check(pkg: &str, dir: &Path, version: &str) -> Check {
    let path = dir.join("CHANGELOG.rst");
    let (ok, detail) = match std::fs::read_to_string(&path) {
        Err(_) => (
            false,
            "no CHANGELOG.rst (generate one with catkin_generate_changelog)".to_owned(),
        ),
        Ok(text) => {
            let heading = format!("{version} (");
            if text.lines().any(|l| l.trim_start().starts_with(&heading)) {
                (true, format!("has a {version} section"))
            } else {
                (
                    false,
                    format!(
                        "CHANGELOG.rst has no `{version} (YYYY-MM-DD)` section \
                         (catkin_prepare_release adds it)"
                    ),
                )
            }
        }
    };
    Check {
        package: pkg.to_owned(),
        name: "changelog",
        ok,
        detail,
    }
}

fn git(dir: &Path, args: &[&str]) -> Option<std::process::Output> {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .ok()
}

fn git_clean_check(pkg: &str, dir: &Path) -> Check {
    let (ok, detail) = match git(dir, &["status", "--porcelain", "--", "."]) {
        Some(out) if out.status.success() => {
            let dirty = String::from_utf8_lossy(&out.stdout).lines().count();
            if dirty == 0 {
                (true, "clean".to_owned())
            } else {
                (false, format!("{dirty} uncommitted change(s)"))
            }
        }
        _ => (false, "not a git repository".to_owned()),
    };
    Check {
        package: pkg.to_owned(),
        name: "git clean",
        ok,
        detail,
    }
}

fn tag_check(pkg: &str, dir: &Path, version: &str) -> Check {
    let exists = git(
        dir,
        &[
            "rev-parse",
            "-q",
            "--verify",
            &format!("refs/tags/{version}"),
        ],
    )
    .is_some_and(|o| o.status.success());
    Check {
        package: pkg.to_owned(),
        name: "tag",
        ok: exists,
        detail: if exists {
            format!("tag {version} exists")
        } else {
            format!("no tag {version} (catkin_prepare_release creates it)")
        },
    }
}

/// Fail with an install hint when `tool` is not on `PATH`.
pub fn require_tool(tool: &str) -> Result<(), ReleaseError> {
    let found = std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(tool).is_file()));
    if found {
        Ok(())
    } else {
        Err(ReleaseError::ToolMissing {
            tool: tool.to_owned(),
            hint: BLOOM_HINT.to_owned(),
        })
    }
}

/// The `bloom-release` invocation publishing `repo` into `distro`.
pub fn bloom_release_command(
    repo: &str,
    distro: &str,
    new_track: bool,
    index: Option<&str>,
) -> Command {
    let mut cmd = Command::new("bloom-release");
    cmd.args(["--rosdistro", distro, "--track", distro]);
    if new_track {
        cmd.arg("--new-track");
    }
    cmd.arg(repo);
    if let Some(index) = index {
        cmd.env("ROSDISTRO_INDEX_URL", index);
    }
    cmd
}

/// Build a binary `.deb` of the package in `src`: copy it to
/// `work/<name>/`, run `bloom-generate rosdebian` and
/// `dpkg-buildpackage -b -us -uc` there, and move the resulting `.deb`
/// files into `out`. Returns the `.deb` paths. `env` is added to both
/// commands (private rosdep sources).
pub fn build_deb(
    src: &Path,
    name: &str,
    distro: &str,
    work: &Path,
    out: &Path,
    env: &[(String, String)],
) -> Result<Vec<PathBuf>, ReleaseError> {
    let pkg_work = work.join(name);
    if pkg_work.exists() {
        std::fs::remove_dir_all(&pkg_work)?;
    }
    copy_source(src, &pkg_work)?;
    run(
        Command::new("bloom-generate")
            .args(["rosdebian", "--ros-distro", distro])
            .current_dir(&pkg_work)
            .envs(env.iter().map(|(k, v)| (k, v))),
        "bloom-generate",
    )?;
    run(
        Command::new("dpkg-buildpackage")
            .args(["-b", "-us", "-uc"])
            .current_dir(&pkg_work)
            .envs(env.iter().map(|(k, v)| (k, v))),
        "dpkg-buildpackage",
    )?;
    std::fs::create_dir_all(out)?;
    let mut debs = Vec::new();
    for entry in std::fs::read_dir(work)?.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "deb" || e == "ddeb") {
            let dest = out.join(entry.file_name());
            std::fs::rename(&path, &dest)?;
            debs.push(dest);
        } else if path.is_file() {
            // .buildinfo / .changes of this build.
            let _ = std::fs::remove_file(&path);
        }
    }
    debs.sort();
    Ok(debs)
}

fn run(cmd: &mut Command, what: &str) -> Result<(), ReleaseError> {
    let status = cmd.status().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ReleaseError::ToolMissing {
                tool: what.to_owned(),
                hint: BLOOM_HINT.to_owned(),
            }
        } else {
            ReleaseError::Io(e)
        }
    })?;
    if status.success() {
        Ok(())
    } else {
        Err(ReleaseError::Command(what.to_owned(), status))
    }
}

/// Copy a package source tree, skipping VCS metadata and colcon output.
fn copy_source(src: &Path, dst: &Path) -> Result<(), ReleaseError> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)?.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            ".git" | "build" | "install" | "log" | "debian" | ".obj-x86_64-linux-gnu"
        ) || name_str.starts_with(".obj-")
        {
            continue;
        }
        let ty = entry.file_type()?;
        let target = dst.join(&name);
        if ty.is_dir() {
            copy_source(&entry.path(), &target)?;
        } else if ty.is_symlink() {
            let link = std::fs::read_link(entry.path())?;
            std::os::unix::fs::symlink(link, &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{copy_fixture_dir, fixture_path};
    use tempfile::TempDir;

    fn manifest(dir: &Path) -> PackageManifest {
        crate::package_xml::parse_file(&dir.join("package.xml")).unwrap()
    }

    #[test]
    fn changelog_needs_a_section_for_the_version() {
        let dir = fixture_path("release/pkg");
        let m = manifest(&dir);
        assert!(changelog_check(&m.name, &dir, "1.2.0").ok);
        let missing = changelog_check(&m.name, &dir, "1.3.0");
        assert!(!missing.ok);
        assert!(missing.detail.contains("1.3.0"), "{}", missing.detail);
    }

    #[test]
    fn preflight_flags_mixed_versions_and_outside_git() {
        let tmp = TempDir::new().unwrap();
        copy_fixture_dir("release", tmp.path());
        let packages = vec![
            (tmp.path().join("pkg"), manifest(&tmp.path().join("pkg"))),
            (
                tmp.path().join("other"),
                manifest(&tmp.path().join("other")),
            ),
        ];
        let checks = preflight(&packages, None);
        let same = checks.iter().find(|c| c.name == "same version").unwrap();
        assert!(!same.ok);
        assert!(
            checks
                .iter()
                .filter(|c| c.name == "version bumped")
                .all(|c| c.ok)
        );
    }

    #[test]
    fn copy_source_skips_build_output() {
        let tmp = TempDir::new().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("build/x")).unwrap();
        std::fs::create_dir_all(src.join("include")).unwrap();
        std::fs::write(src.join("include/a.h"), "").unwrap();
        std::fs::write(src.join("build/x/junk"), "").unwrap();
        let dst = tmp.path().join("dst");
        copy_source(&src, &dst).unwrap();
        assert!(dst.join("include/a.h").exists());
        assert!(!dst.join("build").exists());
    }
}
