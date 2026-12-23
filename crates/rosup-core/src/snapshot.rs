//! Replaying locked ROS binary versions from the ROS snapshot repository
//! (Phase 11.3, `docs/dev/design/reproducible-locks.md`).
//!
//! `snapshots.ros.org/<distro>/<date>/ubuntu` keeps the ROS apt repository
//! as it was just after each sync (Ubuntu LTS targets only). A lock records
//! the sync (`<distro>/<date>`) and the exact version of every ROS binary;
//! with `--locked`, a binary whose version has moved on is installed as
//! `<pkg>=<version>` from the snapshot of the sync date, or the first later
//! snapshot that still has that version. The snapshot is added as a second
//! apt source with its own key (fingerprint checked); `ros2-apt-source` and
//! apt priorities are left alone, so other projects keep following the main
//! repository.

use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::distro::{DistroError, Platform};
use crate::resolver::rosdistro::read_location;

/// Overrides the snapshot server (a URL or a directory laid out like it).
/// Used by tests.
pub const SNAPSHOT_URL_ENV: &str = "ROSUP_ROS_SNAPSHOT_URL";
/// Overrides where the snapshot signing key is downloaded from. Used by
/// tests.
pub const KEY_URL_ENV: &str = "ROSUP_ROS_SNAPSHOT_KEY_URL";

const SNAPSHOT_URL: &str = "http://snapshots.ros.org";
const KEY_URL: &str = "https://keyserver.ubuntu.com/pks/lookup?op=get&search=0x4B63CF8FDE49746E98FA01DDAD19BAB3CBF125EA";
/// The fingerprint the ROS documentation gives for the snapshot key.
pub const KEY_FINGERPRINT: &str = "4B63CF8FDE49746E98FA01DDAD19BAB3CBF125EA";
const KEYRING: &str = "keyrings/ros-snapshots-archive-keyring.gpg";

fn base() -> String {
    std::env::var(SNAPSHOT_URL_ENV).unwrap_or_else(|_| SNAPSHOT_URL.to_owned())
}

fn is_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && s.chars().filter(char::is_ascii_digit).count() == 8
}

/// The snapshot dates published for `distro`, oldest first.
pub fn dates(distro: &str) -> Vec<String> {
    let location = format!("{}/{distro}/", base());
    let mut out: Vec<String> = if Path::new(&location).is_dir() {
        std::fs::read_dir(&location)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| is_date(n))
            .collect()
    } else {
        let Ok(bytes) = read_location(&location) else {
            return Vec::new();
        };
        let text = String::from_utf8_lossy(&bytes);
        text.split("href=\"")
            .skip(1)
            .filter_map(|rest| rest.split('"').next())
            .map(|h| h.trim_end_matches('/').to_owned())
            .filter(|h| is_date(h))
            .collect()
    };
    out.sort();
    out.dedup();
    out
}

/// Every version of every package in one snapshot (`Packages` index of
/// `<codename>` / `<arch>`).
fn package_versions(
    distro: &str,
    date: &str,
    codename: &str,
    arch: &str,
) -> HashMap<String, Vec<String>> {
    let dir = format!(
        "{}/{distro}/{date}/ubuntu/dists/{codename}/main/binary-{arch}",
        base()
    );
    let text = read_location(&format!("{dir}/Packages.gz"))
        .ok()
        .and_then(|gz| {
            let mut s = String::new();
            flate2::read::GzDecoder::new(gz.as_slice())
                .read_to_string(&mut s)
                .ok()
                .map(|_| s)
        })
        .or_else(|| {
            read_location(&format!("{dir}/Packages"))
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
        })
        .unwrap_or_default();
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut name = None;
    for line in text.lines() {
        if let Some(n) = line.strip_prefix("Package: ") {
            name = Some(n.trim().to_owned());
        } else if let (Some(v), Some(n)) = (line.strip_prefix("Version: "), &name) {
            out.entry(n.clone()).or_default().push(v.trim().to_owned());
        }
    }
    out
}

/// The first snapshot, from the sync date on, that has every `wanted`
/// package at its locked version.
pub fn find(
    distro: &str,
    sync: &str,
    platform: &Platform,
    wanted: &BTreeMap<String, String>,
) -> Option<String> {
    let date = sync.rsplit('/').next().unwrap_or(sync);
    dates(distro)
        .into_iter()
        .filter(|d| d.as_str() >= date)
        .find(|d| {
            let index = package_versions(distro, d, &platform.codename, &platform.arch);
            wanted
                .iter()
                .all(|(pkg, ver)| index.get(pkg).is_some_and(|vs| vs.contains(ver)))
        })
}

fn apt_dir() -> PathBuf {
    std::env::var_os(crate::distro::APT_DIR_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/etc/apt"))
}

/// The apt source file rosup writes for a snapshot.
pub fn source_file(distro: &str, date: &str) -> PathBuf {
    apt_dir()
        .join("sources.list.d")
        .join(format!("ros2-snapshot-{distro}-{date}.sources"))
}

fn sudo(args: &[&str], what: &str) -> Result<(), DistroError> {
    let status = Command::new("sudo")
        .args(args)
        .status()
        .map_err(|e| DistroError::Spawn("sudo".into(), e))?;
    if !status.success() {
        return Err(DistroError::Command(what.into(), status));
    }
    Ok(())
}

/// Add the snapshot of `date` as an apt source (its key first, checked
/// against [`KEY_FINGERPRINT`]) and update the package lists. Does nothing
/// when the source file exists.
pub fn add_source(distro: &str, date: &str, platform: &Platform) -> Result<(), DistroError> {
    let file = source_file(distro, date);
    if file.exists() {
        return Ok(());
    }
    let keyring = apt_dir().join(KEYRING);
    let work = tempfile::tempdir()?;
    if !keyring.exists() {
        let key = work.path().join("ros-snapshots.asc");
        let url = std::env::var(KEY_URL_ENV).unwrap_or_else(|_| KEY_URL.to_owned());
        let bytes = read_location(&url).map_err(|e| {
            DistroError::NotAvailable(format!("cannot download the ROS snapshot key: {e}"))
        })?;
        std::fs::write(&key, bytes)?;
        let out = Command::new("gpg")
            .args(["--show-keys", "--with-colons"])
            .arg(&key)
            .output()
            .map_err(|e| DistroError::Spawn("gpg".into(), e))?;
        let listing = String::from_utf8_lossy(&out.stdout);
        if !listing
            .lines()
            .any(|l| l.starts_with("fpr:") && l.contains(KEY_FINGERPRINT))
        {
            return Err(DistroError::NotAvailable(format!(
                "the downloaded ROS snapshot key does not have the fingerprint {KEY_FINGERPRINT}"
            )));
        }
        let keyring_dir = keyring.parent().unwrap_or(Path::new("/etc/apt/keyrings"));
        sudo(&["mkdir", "-p", &keyring_dir.to_string_lossy()], "mkdir")?;
        sudo(
            &[
                "gpg",
                "--batch",
                "--yes",
                "--dearmor",
                "-o",
                &keyring.to_string_lossy(),
                &key.to_string_lossy(),
            ],
            "gpg --dearmor",
        )?;
    }
    let text = format!(
        "# Added by rosup to replay a rosup.lock (the ROS {distro} sync of {date}).\n\
         Types: deb\n\
         URIs: {}/{distro}/{date}/ubuntu\n\
         Suites: {}\n\
         Components: main\n\
         Signed-By: {}\n",
        SNAPSHOT_URL,
        platform.codename,
        keyring.display()
    );
    let tmp = work.path().join("snapshot.sources");
    std::fs::write(&tmp, text)?;
    sudo(
        &[
            "install",
            "-m",
            "644",
            &tmp.to_string_lossy(),
            &file.to_string_lossy(),
        ],
        "install",
    )?;
    sudo(&["apt-get", "update"], "apt-get update")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_told_from_other_entries() {
        assert!(is_date("2026-11-16"));
        assert!(!is_date("final"));
        assert!(!is_date("2026-1-16"));
    }
}
