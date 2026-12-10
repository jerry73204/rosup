//! Package versions and REP-140 version constraints.
//!
//! ROS package versions are `major.minor.patch` (REP-127). Released versions
//! in rosdistro and Debian packages carry a Debian increment (`16.0.18-1`),
//! which is ignored for comparison. Components compare numerically; missing
//! components count as `0`, so `1.2` == `1.2.0`. Non-numeric suffixes in a
//! component are ignored (`2rc1` compares as `2`), matching the lenient
//! behaviour of `catkin_pkg` for well-formed versions.

use std::cmp::Ordering;

use crate::package_xml::VersionConstraint;

/// A parsed, comparable package version.
#[derive(Debug, Clone)]
pub struct Version {
    parts: Vec<u64>,
}

impl Version {
    /// Parse a version, dropping any Debian increment (`-N`).
    pub fn parse(text: &str) -> Self {
        let upstream = strip_debian_increment(text.trim());
        let parts = upstream
            .split('.')
            .map(|part| {
                let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().unwrap_or(0)
            })
            .collect();
        Self { parts }
    }
}

impl PartialEq for Version {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}

impl Eq for Version {}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        let len = self.parts.len().max(other.parts.len());
        for i in 0..len {
            let a = self.parts.get(i).copied().unwrap_or(0);
            let b = other.parts.get(i).copied().unwrap_or(0);
            match a.cmp(&b) {
                Ordering::Equal => continue,
                ord => return ord,
            }
        }
        Ordering::Equal
    }
}

/// `16.0.18-1` → `16.0.18`. Versions without a `-` are returned unchanged.
pub fn strip_debian_increment(version: &str) -> &str {
    version
        .split_once('-')
        .map_or(version, |(upstream, _)| upstream)
}

/// Whether `version` satisfies every bound of `constraint`.
pub fn satisfies(version: &str, constraint: &VersionConstraint) -> bool {
    let v = Version::parse(version);
    let check = |bound: &Option<String>, ok: fn(Ordering) -> bool| {
        bound
            .as_deref()
            .is_none_or(|b| ok(v.cmp(&Version::parse(b))))
    };
    check(&constraint.version_eq, |o| o == Ordering::Equal)
        && check(&constraint.version_gte, |o| o != Ordering::Less)
        && check(&constraint.version_gt, |o| o == Ordering::Greater)
        && check(&constraint.version_lte, |o| o != Ordering::Greater)
        && check(&constraint.version_lt, |o| o == Ordering::Less)
}

/// A dependency edge that carries a version constraint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConstrainedDep {
    /// The workspace package declaring the dependency.
    pub package: String,
    /// The dependency name.
    pub dep: String,
    pub constraint: VersionConstraint,
}

/// A constraint the provided version does not satisfy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub package: String,
    pub dep: String,
    pub constraint: VersionConstraint,
    /// The version that will be used (Debian increment stripped).
    pub provided: String,
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} requires {} {}, but {} is provided",
            self.package, self.dep, self.constraint, self.provided
        )
    }
}

/// Check each constrained edge against `provided(dep)`. Deps whose version
/// is unknown are skipped.
pub fn check(
    edges: &[ConstrainedDep],
    mut provided: impl FnMut(&str) -> Option<String>,
) -> Vec<Violation> {
    let mut violations = Vec::new();
    for edge in edges {
        let Some(version) = provided(&edge.dep) else {
            tracing::debug!(
                "{}: version of {} unknown, constraint {} not checked",
                edge.package,
                edge.dep,
                edge.constraint
            );
            continue;
        };
        if !satisfies(&version, &edge.constraint) {
            violations.push(Violation {
                package: edge.package.clone(),
                dep: edge.dep.clone(),
                constraint: edge.constraint.clone(),
                provided: strip_debian_increment(&version).to_owned(),
            });
        }
    }
    violations
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constraint(op: &str, v: &str) -> VersionConstraint {
        let mut c = VersionConstraint::default();
        let v = Some(v.to_owned());
        match op {
            "==" => c.version_eq = v,
            ">=" => c.version_gte = v,
            ">" => c.version_gt = v,
            "<=" => c.version_lte = v,
            "<" => c.version_lt = v,
            _ => unreachable!(),
        }
        c
    }

    #[test]
    fn compares_numerically_not_lexically() {
        assert!(Version::parse("1.10.0") > Version::parse("1.9.0"));
        assert!(Version::parse("2") < Version::parse("10"));
    }

    #[test]
    fn missing_components_are_zero() {
        assert_eq!(Version::parse("1.2"), Version::parse("1.2.0"));
    }

    #[test]
    fn debian_increment_is_ignored() {
        assert_eq!(strip_debian_increment("16.0.18-1"), "16.0.18");
        assert_eq!(strip_debian_increment("16.0.18"), "16.0.18");
        assert_eq!(Version::parse("16.0.18-3"), Version::parse("16.0.18"));
    }

    #[test]
    fn non_numeric_suffix_ignored() {
        assert_eq!(Version::parse("2.0.0rc1"), Version::parse("2.0.0"));
    }

    #[test]
    fn each_operator() {
        assert!(satisfies("1.2.0", &constraint("==", "1.2")));
        assert!(!satisfies("1.2.1", &constraint("==", "1.2.0")));
        assert!(satisfies("1.2.0", &constraint(">=", "1.2.0")));
        assert!(!satisfies("1.1.9", &constraint(">=", "1.2.0")));
        assert!(satisfies("1.2.1", &constraint(">", "1.2.0")));
        assert!(!satisfies("1.2.0", &constraint(">", "1.2.0")));
        assert!(satisfies("1.2.0", &constraint("<=", "1.2.0")));
        assert!(!satisfies("1.2.1", &constraint("<=", "1.2.0")));
        assert!(satisfies("1.9.9", &constraint("<", "2.0.0")));
        assert!(!satisfies("2.0.0", &constraint("<", "2.0.0")));
    }

    #[test]
    fn range_constraint() {
        let mut c = constraint(">=", "1.1");
        c.version_lt = Some("2.0".into());
        assert!(satisfies("1.5.3-2", &c));
        assert!(!satisfies("2.0.0", &c));
        assert!(!satisfies("1.0.9", &c));
    }

    #[test]
    fn check_reports_violations_and_skips_unknown() {
        let edges = vec![
            ConstrainedDep {
                package: "my_nav".into(),
                dep: "nav2_core".into(),
                constraint: constraint(">=", "1.2.0"),
            },
            ConstrainedDep {
                package: "my_nav".into(),
                dep: "mystery".into(),
                constraint: constraint(">=", "9"),
            },
        ];
        let violations = check(&edges, |dep| {
            (dep == "nav2_core").then(|| "1.1.18-1".into())
        });
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].provided, "1.1.18");
        assert_eq!(
            violations[0].to_string(),
            "my_nav requires nav2_core >=1.2.0, but 1.1.18 is provided"
        );
    }
}
