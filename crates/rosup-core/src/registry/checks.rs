//! Checks of a resolution plan and a lockfile against the overlay: yanks
//! and advisories.

use crate::lockfile::Lockfile;
use crate::resolver::ResolutionPlan;
use crate::version::Version;

use super::osv::Finding;
use super::{Registry, Yank};

/// A planned dep whose version is yanked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YankHit {
    pub name: String,
    pub version: String,
    pub yank: Yank,
    /// The version is the one `rosup.lock` pins: a warning, not an error.
    pub locked: bool,
}

/// Every planned dep with a known version that the overlay yanks.
pub fn yanked(
    registry: &Registry,
    distro: &str,
    plan: &ResolutionPlan,
    lock: Option<&Lockfile>,
) -> Vec<YankHit> {
    plan.resolved
        .iter()
        .filter_map(|dep| {
            let version = dep.version.as_deref()?;
            let yank = registry.yank(distro, &dep.name, version)?;
            let locked = lock
                .and_then(|l| l.dependencies.iter().find(|d| d.name == dep.name))
                .and_then(|d| d.version.as_deref())
                .is_some_and(|v| Version::parse(v) == Version::parse(version));
            Some(YankHit {
                name: dep.name.clone(),
                version: version.to_owned(),
                yank,
                locked,
            })
        })
        .collect()
}

/// Advisories that match a locked dependency's version.
pub fn audit(registry: &Registry, lock: &Lockfile) -> Vec<Finding> {
    let advisories = registry.advisories();
    let mut out = Vec::new();
    for dep in &lock.dependencies {
        let Some(version) = dep.version.as_deref() else {
            continue;
        };
        for adv in &advisories {
            if let Some(f) = adv.check(&lock.ros_distro, &dep.name, version) {
                out.push(f);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lockfile::{LockedDep, LockedSource};
    use crate::resolver::{ResolutionMethod, ResolvedDep};
    use crate::test_helpers::fixture_path;

    fn reg() -> Registry {
        Registry::open(&fixture_path("registry_overlay")).unwrap()
    }

    fn dep(name: &str, version: &str) -> ResolvedDep {
        ResolvedDep {
            name: name.into(),
            method: ResolutionMethod::Ament,
            version: Some(version.into()),
            locked_commit: None,
            repository: None,
        }
    }

    fn lock(entries: &[(&str, &str)]) -> Lockfile {
        Lockfile {
            sources: vec![],
            version: 1,
            ros_distro: "humble".into(),
            packages: vec![],
            dependencies: entries
                .iter()
                .map(|(n, v)| LockedDep {
                    name: (*n).into(),
                    source: LockedSource::Release,
                    url: None,
                    git_ref: None,
                    commit: None,
                    version: Some((*v).into()),
                    repository: None,
                })
                .collect(),
            sync: None,
            binaries: Default::default(),
            platform: "ubuntu-jammy-amd64".into(),
            platform_recorded: true,
        }
    }

    #[test]
    fn yank_hits_locked_or_not() {
        let plan = ResolutionPlan {
            resolved: vec![dep("foo_driver", "1.4.0-1"), dep("bar", "1.0.0")],
            unresolved: vec![],
            ..ResolutionPlan::default()
        };
        let hits = yanked(&reg(), "humble", &plan, None);
        assert_eq!(hits.len(), 1);
        assert!(!hits[0].locked);
        let hits = yanked(
            &reg(),
            "humble",
            &plan,
            Some(&lock(&[("foo_driver", "1.4.0-1")])),
        );
        assert!(hits[0].locked);
    }

    #[test]
    fn audit_matches_locked_versions() {
        let findings = audit(
            &reg(),
            &lock(&[("foo_bridge", "2.3.0-1"), ("foo_driver", "1.4.1-1")]),
        );
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].id, "ROS-2026-0001");
        assert_eq!(findings[0].fixed.as_deref(), Some("2.3.1"));
        assert!(audit(&reg(), &lock(&[("foo_bridge", "2.3.1-1")])).is_empty());
    }
}
