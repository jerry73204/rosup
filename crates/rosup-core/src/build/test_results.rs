//! Test counts from the JUnit result files a test run leaves in a
//! package's build directory (`test_results/<pkg>/*.xml` from ament's
//! ctest wrappers, `pytest.xml`), as `colcon test-result` reads them.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use quick_xml::Reader;
use quick_xml::events::Event;

/// Totals over result files.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TestCounts {
    pub tests: u64,
    pub failures: u64,
    pub errors: u64,
    pub skipped: u64,
    /// Result files with a failure or error.
    pub failing_files: Vec<PathBuf>,
}

impl TestCounts {
    pub fn add(&mut self, other: TestCounts) {
        self.tests += other.tests;
        self.failures += other.failures;
        self.errors += other.errors;
        self.skipped += other.skipped;
        self.failing_files.extend(other.failing_files);
    }
}

/// The counts of every result file under `dir` written at or after `since`
/// (results of earlier runs are left out).
pub fn collect(dir: &Path, since: SystemTime) -> TestCounts {
    let mut total = TestCounts::default();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let Ok(kind) = e.file_type() else { continue };
            if kind.is_dir() {
                // CMake's own trees hold no results.
                if e.file_name() != "CMakeFiles" {
                    stack.push(path);
                }
                continue;
            }
            if path.extension().is_none_or(|x| x != "xml") {
                continue;
            }
            let fresh = e
                .metadata()
                .and_then(|m| m.modified())
                .is_ok_and(|t| t >= since);
            if !fresh {
                continue;
            }
            if let Some(counts) = std::fs::read_to_string(&path).ok().and_then(|t| parse(&t)) {
                let failed = counts.failures + counts.errors > 0;
                total.add(counts);
                if failed {
                    total.failing_files.push(path);
                }
            }
        }
    }
    total.failing_files.sort();
    total
}

/// The counts of one JUnit document: the sum of a root `<testsuites>`'
/// `<testsuite>` children (gtest, pytest), else the root's own counts, or a
/// root `<testsuite>` (ament's linters). Anything else is
/// not a result file.
pub fn parse(text: &str) -> Option<TestCounts> {
    let mut reader = Reader::from_str(text);
    let mut in_suites = false;
    let mut root: Option<TestCounts> = None;
    let mut children = false;
    let mut sum = TestCounts::default();
    let mut depth = 0usize;
    loop {
        let (e, empty) = match reader.read_event().ok()? {
            Event::Start(e) => (e, false),
            Event::Empty(e) => (e, true),
            Event::End(_) => {
                depth = depth.saturating_sub(1);
                continue;
            }
            Event::Eof => break,
            _ => continue,
        };
        let counts = attrs(&e);
        match (depth, e.name().as_ref()) {
            (0, b"testsuites") => {
                root = counts;
                in_suites = true;
            }
            (0, b"testsuite") => return counts,
            (0, _) => return None,
            (1, b"testsuite") if in_suites => {
                children = true;
                sum.add(counts.unwrap_or_default());
            }
            _ => {}
        }
        if !empty {
            depth += 1;
        }
    }
    // The suites' own counts (gtest's root has no `skipped`), else the
    // root's.
    match (in_suites, children) {
        (false, _) => None,
        (true, true) => Some(sum),
        (true, false) => Some(root.unwrap_or_default()),
    }
}

fn attrs(e: &quick_xml::events::BytesStart<'_>) -> Option<TestCounts> {
    let mut c = TestCounts::default();
    let mut any = false;
    for a in e.attributes().flatten() {
        let v = String::from_utf8_lossy(&a.value).parse::<u64>().ok();
        let Some(v) = v else { continue };
        match a.key.as_ref() {
            b"tests" => c.tests = v,
            b"failures" => c.failures = v,
            b"errors" => c.errors = v,
            b"skipped" | b"disabled" => c.skipped += v,
            _ => continue,
        }
        any = true;
    }
    any.then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::fixture_path;

    #[test]
    fn counts_gtest_linter_and_pytest_results() {
        let since = SystemTime::UNIX_EPOCH;
        let a = collect(&fixture_path("test_results/pkg_a"), since);
        assert_eq!((a.tests, a.failures, a.errors, a.skipped), (8, 1, 0, 1));
        assert_eq!(a.failing_files.len(), 1);
        let b = collect(&fixture_path("test_results/pkg_b"), since);
        assert_eq!((b.tests, b.failures, b.errors, b.skipped), (10, 0, 1, 2));
        // Results older than the run are left out.
        let later = SystemTime::now() + std::time::Duration::from_secs(3600);
        assert_eq!(collect(&fixture_path("test_results/pkg_a"), later).tests, 0);
    }
}
