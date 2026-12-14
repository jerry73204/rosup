//! The subset of the OSV schema (<https://ossf.github.io/osv-schema/>) rosup
//! reads and writes. ROS packages use the ecosystem `ROS:<distro>` and
//! `ECOSYSTEM` ranges over REP-127 versions.

use serde::{Deserialize, Serialize};

use crate::version::Version;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Advisory {
    #[serde(default = "schema_version")]
    pub schema_version: String,
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub details: String,
    #[serde(default)]
    pub affected: Vec<Affected>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub references: Vec<Reference>,
}

fn schema_version() -> String {
    "1.6.0".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Affected {
    pub package: Package,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<Range>,
    /// Explicitly listed affected versions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Package {
    pub ecosystem: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Introduced(String),
    Fixed(String),
    LastAffected(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
}

/// `ROS:<distro>`.
pub fn ecosystem(distro: &str) -> String {
    format!("ROS:{distro}")
}

/// A lock entry matched by an advisory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub id: String,
    pub package: String,
    pub version: String,
    pub summary: String,
    /// The first fixed version after `version`, if the advisory names one.
    pub fixed: Option<String>,
}

impl Advisory {
    /// Whether `pkg` at `version` in `distro` is affected; with the fixed
    /// version to upgrade to.
    pub fn check(&self, distro: &str, pkg: &str, version: &str) -> Option<Finding> {
        let eco = ecosystem(distro);
        let v = Version::parse(version);
        for a in &self.affected {
            if a.package.ecosystem != eco || a.package.name != pkg {
                continue;
            }
            let listed = a.versions.iter().any(|x| Version::parse(x) == v);
            let mut fixed = None;
            let in_range = a.ranges.iter().filter(|r| r.kind == "ECOSYSTEM").any(|r| {
                let (hit, fix) = range_contains(&r.events, &v);
                if fix.is_some() {
                    fixed = fix;
                }
                hit
            });
            if listed || in_range {
                return Some(Finding {
                    id: self.id.clone(),
                    package: pkg.to_owned(),
                    version: version.to_owned(),
                    summary: self.summary.clone(),
                    fixed,
                });
            }
        }
        None
    }
}

/// Evaluate OSV events in version order: a version is affected between an
/// `introduced` and the next `fixed` (exclusive) or `last_affected`
/// (inclusive). Returns the fixed version that ends the hit interval.
fn range_contains(events: &[Event], v: &Version) -> (bool, Option<String>) {
    let key = |e: &Event| match e {
        Event::Introduced(x) | Event::Fixed(x) | Event::LastAffected(x) => {
            if x == "0" {
                Version::parse("0")
            } else {
                Version::parse(x)
            }
        }
    };
    let mut sorted: Vec<&Event> = events.iter().collect();
    sorted.sort_by_key(|e| key(e));
    let mut start: Option<Version> = None;
    for e in sorted {
        match e {
            Event::Introduced(x) => start = Some(Version::parse(x)),
            Event::Fixed(x) => {
                let end = Version::parse(x);
                if let Some(s) = start.take()
                    && *v >= s
                    && *v < end
                {
                    return (true, Some(x.clone()));
                }
            }
            Event::LastAffected(x) => {
                let end = Version::parse(x);
                if let Some(s) = start.take()
                    && *v >= s
                    && *v <= end
                {
                    return (true, None);
                }
            }
        }
    }
    (start.is_some_and(|s| *v >= s), None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn adv(events: Vec<Event>) -> Advisory {
        Advisory {
            schema_version: schema_version(),
            id: "ROS-1".into(),
            modified: None,
            published: None,
            aliases: vec![],
            summary: "s".into(),
            details: String::new(),
            affected: vec![Affected {
                package: Package {
                    ecosystem: "ROS:humble".into(),
                    name: "p".into(),
                },
                ranges: vec![Range {
                    kind: "ECOSYSTEM".into(),
                    events,
                }],
                versions: vec![],
            }],
            references: vec![],
        }
    }

    #[test]
    fn introduced_fixed() {
        let a = adv(vec![
            Event::Introduced("1.2.0".into()),
            Event::Fixed("1.10.0".into()),
        ]);
        assert!(a.check("humble", "p", "1.1.9").is_none());
        let f = a.check("humble", "p", "1.9.3-1").unwrap();
        assert_eq!(f.fixed.as_deref(), Some("1.10.0"));
        assert!(a.check("humble", "p", "1.10.0-2").is_none());
        assert!(a.check("jazzy", "p", "1.9.0").is_none(), "other distro");
        assert!(a.check("humble", "q", "1.9.0").is_none(), "other package");
    }

    #[test]
    fn zero_and_last_affected_and_open_ranges() {
        let a = adv(vec![
            Event::Introduced("0".into()),
            Event::LastAffected("2.0.0".into()),
        ]);
        assert!(a.check("humble", "p", "0.1.0").is_some());
        assert!(a.check("humble", "p", "2.0.0").is_some());
        assert!(a.check("humble", "p", "2.0.1").is_none());
        let open = adv(vec![Event::Introduced("3.0.0".into())]);
        assert!(open.check("humble", "p", "9.0.0").is_some());
        assert!(open.check("humble", "p", "2.9.0").is_none());
    }

    #[test]
    fn listed_versions_and_json_roundtrip() {
        let mut a = adv(vec![]);
        a.affected[0].versions = vec!["1.0.0".into()];
        assert!(a.check("humble", "p", "1.0.0-3").is_some());
        let json = serde_json::to_string(&a).unwrap();
        assert!(json.contains("\"type\":\"ECOSYSTEM\""));
        let back: Advisory = serde_json::from_str(&json).unwrap();
        assert_eq!(back, a);
    }
}
