//! GitHub repository security advisories → OSV records under
//! `derived/advisories/`, one `affected` entry per ROS package of the
//! repository (ecosystem `ROS:<distro>`).

use std::path::Path;

use rosup_core::registry::osv::{Advisory, Affected, Event, Package, Range, Reference};
use serde::Deserialize;

use crate::Common;

/// The fields of a GitHub repository security advisory rosup uses.
#[derive(Debug, Deserialize)]
struct Ghsa {
    ghsa_id: String,
    #[serde(default)]
    cve_id: Option<String>,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    state: Option<String>,
    #[serde(default)]
    vulnerabilities: Vec<GhsaVuln>,
}

#[derive(Debug, Deserialize)]
struct GhsaVuln {
    #[serde(default)]
    vulnerable_version_range: Option<String>,
    #[serde(default)]
    patched_versions: Option<String>,
}

/// OSV events of a GitHub range such as `>= 1.0, < 1.4.1` or `<= 2.0`.
pub fn range_events(range: Option<&str>, patched: Option<&str>) -> Vec<Event> {
    let mut introduced = "0".to_owned();
    let mut events = Vec::new();
    let mut end = None;
    for part in range.unwrap_or("").split(',').map(str::trim) {
        if let Some(v) = part.strip_prefix(">=") {
            introduced = v.trim().to_owned();
        } else if let Some(v) = part.strip_prefix('<').filter(|v| !v.starts_with('=')) {
            end = Some(Event::Fixed(v.trim().to_owned()));
        } else if let Some(v) = part.strip_prefix("<=") {
            end = Some(Event::LastAffected(v.trim().to_owned()));
        } else if let Some(v) = part.strip_prefix('=') {
            introduced = v.trim().to_owned();
            end = Some(Event::LastAffected(v.trim().to_owned()));
        }
    }
    if end.is_none()
        && let Some(p) = patched.map(str::trim).filter(|p| !p.is_empty())
    {
        end = Some(Event::Fixed(p.to_owned()));
    }
    events.push(Event::Introduced(introduced));
    events.extend(end);
    events
}

pub fn run(c: &Common, input: &Path) -> eyre::Result<()> {
    let cache = crate::load_cache(&c.cache)?;
    // `<host>--<org>--<repo>` → ROS packages whose source or release
    // repository it is.
    let mut by_repo: std::collections::HashMap<String, Vec<String>> = Default::default();
    for pkg in cache.all_packages() {
        let Some(src) = cache.lookup(&pkg) else {
            continue;
        };
        let urls =
            std::iter::once(src.url.clone()).chain(src.release.iter().map(|r| r.url.clone()));
        for url in urls {
            if let Some(name) = rosup_core::registry::mirror_name(&url) {
                by_repo
                    .entry(name.to_lowercase())
                    .or_default()
                    .push(pkg.clone());
            }
        }
    }
    let mut written = 0;
    let mut files: Vec<_> = std::fs::read_dir(input)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    for file in files {
        let stem = file
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let Some(packages) = by_repo.get(&stem) else {
            eprintln!(
                "warning: {} names no repository of {}",
                file.display(),
                c.distro
            );
            continue;
        };
        let mut packages = packages.clone();
        packages.sort();
        packages.dedup();
        let ghsas: Vec<Ghsa> = serde_json::from_str(&std::fs::read_to_string(&file)?)?;
        for g in ghsas {
            if g.state.as_deref().is_some_and(|s| s != "published") {
                continue;
            }
            let ranges: Vec<Range> = g
                .vulnerabilities
                .iter()
                .map(|v| Range {
                    kind: "ECOSYSTEM".to_owned(),
                    events: range_events(
                        v.vulnerable_version_range.as_deref(),
                        v.patched_versions.as_deref(),
                    ),
                })
                .collect();
            let adv = Advisory {
                schema_version: "1.6.0".to_owned(),
                id: g.ghsa_id.clone(),
                modified: g.updated_at.clone(),
                published: g.published_at.clone(),
                aliases: g.cve_id.clone().into_iter().collect(),
                summary: g.summary.clone(),
                details: g.description.clone(),
                affected: packages
                    .iter()
                    .map(|p| Affected {
                        package: Package {
                            ecosystem: rosup_core::registry::osv::ecosystem(&c.distro),
                            name: p.clone(),
                        },
                        ranges: ranges.clone(),
                        versions: Vec::new(),
                    })
                    .collect(),
                references: g
                    .html_url
                    .iter()
                    .map(|u| Reference {
                        kind: "ADVISORY".to_owned(),
                        url: u.clone(),
                    })
                    .collect(),
            };
            let path = c
                .overlay
                .join("derived/advisories")
                .join(format!("{}.json", g.ghsa_id));
            crate::write(&path, &serde_json::to_string_pretty(&adv)?)?;
            written += 1;
        }
    }
    println!("{written} advisory record(s) written");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_ranges() {
        assert_eq!(
            range_events(Some(">= 1.0, < 1.4.1"), None),
            vec![
                Event::Introduced("1.0".into()),
                Event::Fixed("1.4.1".into())
            ]
        );
        assert_eq!(
            range_events(Some("<= 2.0"), Some("2.1")),
            vec![
                Event::Introduced("0".into()),
                Event::LastAffected("2.0".into())
            ]
        );
        assert_eq!(
            range_events(None, Some("3.0")),
            vec![Event::Introduced("0".into()), Event::Fixed("3.0".into())]
        );
        assert_eq!(
            range_events(Some("= 1.2.3"), None),
            vec![
                Event::Introduced("1.2.3".into()),
                Event::LastAffected("1.2.3".into())
            ]
        );
    }
}
