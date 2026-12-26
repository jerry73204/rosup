//! `rosup tree`: the project's packages and their direct dependencies,
//! annotated with how each dependency resolves (design
//! `docs/dev/design/dependency-model.md`, "What `rosup tree` needs").
//!
//! Classification goes through [`Resolver::classify_all`], which only
//! plans: nothing is installed or fetched.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::package_xml::{Dependency, PackageManifest};
use crate::resolver::{ResolutionMethod, ResolvedDep, Resolver, ResolverError};

/// A class of `package.xml` dependency edges (`--edges`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EdgeKind {
    /// `depend`, `build_depend`, `build_export_depend`, `buildtool_depend`.
    Build,
    /// `depend`, `exec_depend`.
    Exec,
    /// `test_depend`.
    Test,
    /// `doc_depend`.
    Doc,
}

impl EdgeKind {
    pub const ALL: [EdgeKind; 4] = [
        EdgeKind::Build,
        EdgeKind::Exec,
        EdgeKind::Test,
        EdgeKind::Doc,
    ];
}

/// Direct dependency names of `manifest` of the given edge kinds (all
/// kinds when empty), in `package.xml` order, unique.
pub fn direct_deps(manifest: &PackageManifest, kinds: &[EdgeKind]) -> Vec<String> {
    let kinds: &[EdgeKind] = if kinds.is_empty() {
        &EdgeKind::ALL
    } else {
        kinds
    };
    let d = &manifest.deps;
    let mut lists: Vec<&[Dependency]> = Vec::new();
    if kinds.contains(&EdgeKind::Build) || kinds.contains(&EdgeKind::Exec) {
        lists.push(&d.depend);
    }
    if kinds.contains(&EdgeKind::Build) {
        lists.extend([
            d.buildtool_depend.as_slice(),
            &d.build_depend,
            &d.build_export_depend,
        ]);
    }
    if kinds.contains(&EdgeKind::Exec) {
        lists.push(&d.exec_depend);
    }
    if kinds.contains(&EdgeKind::Test) {
        lists.push(&d.test_depend);
    }
    if kinds.contains(&EdgeKind::Doc) {
        lists.push(&d.doc_depend);
    }
    let mut seen = HashSet::new();
    lists
        .into_iter()
        .flatten()
        .filter(|dep| seen.insert(dep.name.as_str()))
        .map(|dep| dep.name.clone())
        .collect()
}

/// A project package with its selected direct deps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub name: String,
    pub version: String,
    pub deps: Vec<String>,
}

/// How a dependency resolves, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    /// e.g. `workspace`, `ament`, `rosdep: ros-humble-rclcpp`.
    pub category: String,
    pub version: Option<String>,
}

impl Label {
    fn new(category: impl Into<String>, version: Option<String>) -> Self {
        Self {
            category: category.into(),
            version,
        }
    }

    /// `name v1.2.3 [category]`.
    pub fn describe(&self, name: &str) -> String {
        match &self.version {
            Some(v) => format!("{name} v{v} [{}]", self.category),
            None => format!("{name} [{}]", self.category),
        }
    }
}

/// The display label of a classified dependency.
pub fn label_of(dep: &ResolvedDep, member_versions: &HashMap<String, String>) -> Label {
    let version = dep.version.clone();
    match &dep.method {
        ResolutionMethod::WorkspaceMember => {
            Label::new("workspace", member_versions.get(&dep.name).cloned())
        }
        ResolutionMethod::Ament => Label::new("ament", version),
        ResolutionMethod::Binary {
            installer,
            packages,
        } => {
            let via = if installer == "apt" {
                "rosdep".to_owned()
            } else {
                format!("rosdep ({installer})")
            };
            Label::new(format!("{via}: {}", packages.join(", ")), version)
        }
        ResolutionMethod::ReposSource {
            source_name,
            version: rev,
            ..
        } => Label::new(format!("repos: {source_name} @ {rev}"), version),
        ResolutionMethod::Source { repo, branch, .. } => match &dep.repository {
            Some(r) => Label::new(format!("source: {r}/{repo} @ {branch}"), version),
            None => Label::new(format!("source: {repo} @ {branch}"), version),
        },
        ResolutionMethod::Release { repo, .. } => match &dep.repository {
            Some(r) => Label::new(format!("release: {r}/{repo}"), version),
            None => Label::new(format!("release: {repo}"), version),
        },
        ResolutionMethod::Override { url, branch, rev } => {
            let loc = rev.as_deref().or(branch.as_deref()).unwrap_or("HEAD");
            Label::new(format!("override: {url} @ {loc}"), version)
        }
    }
}

/// Classify `deps`: names of project packages in `members` as workspace
/// members (category 1), the rest through the resolver (categories 2–6).
/// Deps listed in `ignore_deps` are labelled `ignored` and not classified.
pub fn classify(
    resolver: &Resolver,
    deps: &[String],
    members: &[Member],
    ignore_deps: &[String],
    source_only: bool,
) -> Result<HashMap<String, Label>, ResolverError> {
    let versions: HashMap<String, String> = members
        .iter()
        .map(|m| (m.name.clone(), m.version.clone()))
        .collect();
    let member_names: HashSet<&str> = members.iter().map(|m| m.name.as_str()).collect();
    let mut labels = HashMap::new();
    let mut seen = HashSet::new();
    let mut to_classify = Vec::new();
    for dep in deps {
        if !seen.insert(dep.as_str()) {
            continue;
        }
        if ignore_deps.contains(dep) && !member_names.contains(dep.as_str()) {
            labels.insert(dep.clone(), Label::new("ignored", None));
        } else {
            to_classify.push(dep.clone());
        }
    }
    if to_classify.is_empty() {
        return Ok(labels);
    }
    let plan = resolver.classify_all(&to_classify, &member_names, source_only, false)?;
    for dep in &plan.resolved {
        labels.insert(dep.name.clone(), label_of(dep, &versions));
    }
    for name in plan.unresolved {
        labels.insert(name, Label::new("unresolved", None));
    }
    Ok(labels)
}

fn describe(name: &str, labels: &HashMap<String, Label>) -> String {
    labels
        .get(name)
        .map(|l| l.describe(name))
        .unwrap_or_else(|| name.to_owned())
}

fn branch(out: &mut String, last: bool, text: &str) {
    out.push_str(if last { "└── " } else { "├── " });
    out.push_str(text);
    out.push('\n');
}

/// Each member and its direct deps.
pub fn render(members: &[Member], labels: &HashMap<String, Label>) -> String {
    let mut out = String::new();
    for (i, m) in members.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&format!("{} v{}\n", m.name, m.version));
        for (j, dep) in m.deps.iter().enumerate() {
            branch(&mut out, j + 1 == m.deps.len(), &describe(dep, labels));
        }
    }
    out
}

/// The members that depend on `dep` (`-i`); `None` when none does.
///
/// `source_deps` are the project's source dependencies (packages built from
/// a checkout). A source dependency that depends on `dep` is shown with the
/// packages that depend on it in turn, down to the workspace members, so
/// `dep` is found however deep it sits under a source dependency.
pub fn render_inverted(
    dep: &str,
    members: &[Member],
    source_deps: &[Member],
    labels: &HashMap<String, Label>,
) -> Option<String> {
    let mut out = format!("{}\n", describe(dep, labels));
    let mut path = vec![dep.to_owned()];
    if !dependents(&mut out, "", dep, members, source_deps, &mut path) {
        return None;
    }
    Some(out)
}

/// Write the dependents of `dep` under `prefix`; false when there are none
/// that lead to a workspace member.
fn dependents(
    out: &mut String,
    prefix: &str,
    dep: &str,
    members: &[Member],
    source_deps: &[Member],
    path: &mut Vec<String>,
) -> bool {
    // Each dependent with the line that shows it.
    let mut users: Vec<(&Member, String)> = Vec::new();
    for m in members.iter().filter(|m| m.deps.iter().any(|d| d == dep)) {
        users.push((m, format!("{} v{}", m.name, m.version)));
    }
    for s in source_deps.iter().filter(|s| {
        s.deps.iter().any(|d| d == dep)
            && !path.contains(&s.name)
            && !members.iter().any(|m| m.name == s.name)
    }) {
        users.push((s, format!("{} v{} (source dependency)", s.name, s.version)));
    }
    let mut shown: Vec<(String, Option<String>)> = Vec::new();
    for (m, text) in users {
        if source_deps.iter().any(|s| std::ptr::eq(s, m)) {
            let mut sub = String::new();
            path.push(m.name.clone());
            let found = dependents(&mut sub, "", &m.name, members, source_deps, path);
            path.pop();
            if found {
                shown.push((text, Some(sub)));
            }
        } else {
            shown.push((text, None));
        }
    }
    let n = shown.len();
    for (i, (text, sub)) in shown.into_iter().enumerate() {
        let last = i + 1 == n;
        out.push_str(prefix);
        branch(out, last, &text);
        if let Some(sub) = sub {
            let indent = if last { "    " } else { "│   " };
            for line in sub.lines() {
                out.push_str(prefix);
                out.push_str(indent);
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    n > 0
}

/// Deps shared by two or more members (`-d`), most used first.
pub fn shared_deps(members: &[Member]) -> Vec<(String, usize)> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for m in members {
        for dep in &m.deps {
            *counts.entry(dep).or_default() += 1;
        }
    }
    let mut shared: Vec<(String, usize)> = counts
        .into_iter()
        .filter(|(_, n)| *n >= 2)
        .map(|(d, n)| (d.to_owned(), n))
        .collect();
    shared.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    shared
}

/// `-d` output: `name  N packages  [category]`, aligned.
pub fn render_shared(shared: &[(String, usize)], labels: &HashMap<String, Label>) -> String {
    let width = shared.iter().map(|(d, _)| d.len()).max().unwrap_or(0);
    let mut out = String::new();
    for (dep, n) in shared {
        let label = labels
            .get(dep)
            .map(|l| match &l.version {
                Some(v) => format!("  [{}] v{v}", l.category),
                None => format!("  [{}]", l.category),
            })
            .unwrap_or_default();
        out.push_str(&format!("{dep:<width$}  {n:>4} packages{label}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::package_xml::parse_file;
    use crate::test_helpers::fixture_path;

    fn cpp_pkg() -> PackageManifest {
        parse_file(&fixture_path("workspaces/list_ws/src/cpp_pkg/package.xml")).unwrap()
    }

    fn member(name: &str, deps: &[&str]) -> Member {
        Member {
            name: name.to_owned(),
            version: "0.1.0".to_owned(),
            deps: deps.iter().map(|d| (*d).to_owned()).collect(),
        }
    }

    fn labels() -> HashMap<String, Label> {
        HashMap::from([
            (
                "rclcpp".to_owned(),
                Label::new("ament", Some("16.0.1".into())),
            ),
            (
                "pkg_b".to_owned(),
                Label::new("workspace", Some("0.1.0".into())),
            ),
            ("cgal".to_owned(), Label::new("rosdep: libcgal-dev", None)),
        ])
    }

    #[test]
    fn direct_deps_by_edge_kind() {
        let m = cpp_pkg();
        assert_eq!(
            direct_deps(&m, &[]),
            vec!["rclcpp", "ament_cmake", "py_pkg", "ament_lint_auto"]
        );
        assert_eq!(
            direct_deps(&m, &[EdgeKind::Build]),
            vec!["rclcpp", "ament_cmake"]
        );
        assert_eq!(direct_deps(&m, &[EdgeKind::Exec]), vec!["rclcpp", "py_pkg"]);
        assert_eq!(direct_deps(&m, &[EdgeKind::Test]), vec!["ament_lint_auto"]);
        assert!(direct_deps(&m, &[EdgeKind::Doc]).is_empty());
    }

    #[test]
    fn render_members_with_labels() {
        let members = vec![
            member("pkg_a", &["rclcpp", "pkg_b", "cgal"]),
            member("pkg_b", &[]),
        ];
        let out = render(&members, &labels());
        assert_eq!(
            out,
            "pkg_a v0.1.0\n\
             ├── rclcpp v16.0.1 [ament]\n\
             ├── pkg_b v0.1.0 [workspace]\n\
             └── cgal [rosdep: libcgal-dev]\n\
             \n\
             pkg_b v0.1.0\n"
        );
    }

    #[test]
    fn inverted_lists_dependents() {
        let members = vec![
            member("pkg_a", &["rclcpp"]),
            member("pkg_b", &[]),
            member("pkg_c", &["rclcpp"]),
        ];
        let out = render_inverted("rclcpp", &members, &[], &labels()).unwrap();
        assert_eq!(
            out,
            "rclcpp v16.0.1 [ament]\n├── pkg_a v0.1.0\n└── pkg_c v0.1.0\n"
        );
        assert!(render_inverted("cgal", &members, &[], &labels()).is_none());
    }

    #[test]
    fn inverted_follows_source_dependencies() {
        let members = vec![member("app", &["launch_a", "rclcpp"]), member("tool", &[])];
        let source_deps = vec![
            member("launch_a", &["monitor", "launch_b"]),
            member("launch_b", &["monitor"]),
            // Fetched, but no member needs it: not shown.
            member("unused", &["monitor"]),
        ];
        let out = render_inverted("monitor", &members, &source_deps, &labels()).unwrap();
        assert_eq!(
            out,
            concat!(
                "monitor\n",
                "├── launch_a v0.1.0 (source dependency)\n",
                "│   └── app v0.1.0\n",
                "└── launch_b v0.1.0 (source dependency)\n",
                "    └── launch_a v0.1.0 (source dependency)\n",
                "        └── app v0.1.0\n",
            )
        );
        assert!(render_inverted("cgal", &members, &source_deps, &labels()).is_none());
    }

    #[test]
    fn shared_sorted_by_count_then_name() {
        let members = vec![
            member("a", &["rclcpp", "cgal", "x"]),
            member("b", &["rclcpp", "cgal"]),
            member("c", &["rclcpp"]),
        ];
        let shared = shared_deps(&members);
        assert_eq!(
            shared,
            vec![("rclcpp".to_owned(), 3), ("cgal".to_owned(), 2)]
        );
        let out = render_shared(&shared, &labels());
        assert_eq!(
            out,
            "rclcpp     3 packages  [ament] v16.0.1\ncgal       2 packages  [rosdep: libcgal-dev]\n"
        );
    }
}
