# Contributing to the overlay

Only two kinds of change are made by hand: yanks and ROS security
advisories. Everything else is written by the daily job.

## Yanking a version

A yank tells rosup not to pick a released version for new resolutions.
Projects whose `rosup.lock` already pins it keep building, with a warning.
A yank does not delete anything: the release stays in rosdistro and on
packages.ros.org.

Who may yank: a maintainer listed in the package's released `package.xml`
**and** with push access to its release repository. CI
(`.github/workflows/yank-check.yml`) checks both:

- the pull request author's verified email addresses must include a
  `<maintainer email="...">` of the package;
- the author must have authored commits in the release repository named
  in rosdistro (bloom commits as the person releasing). GitHub shows
  collaborator permissions only to collaborators, so past releases are
  the public evidence of push access; a reviewer confirms before merging.

Add or extend `curated/yanks/<distro>/<package>.toml`:

```toml
[[yank]]
version = "1.4.0"            # without the Debian increment
reason = "Writes an invalid calibration file; fixed in 1.4.1"
date = "2026-12-01"
```

`reason` is required and is shown to users. One pull request per
package. A maintainer of this repository merges after CI passes.

To undo a yank, remove the entry in a new pull request (same rule).

## Reporting a security advisory

Prefer a GitHub security advisory on the package's own repository: the
daily job imports published ones into `derived/advisories/`.

For issues that have no GitHub advisory, add
`curated/advisories/ROS-YYYY-NNNN.json` in the OSV format
(<https://ossf.github.io/osv-schema/>), using the next free number:

```json
{
  "schema_version": "1.6.0",
  "id": "ROS-2026-0001",
  "summary": "One line shown by rosup audit",
  "details": "What is affected and how",
  "affected": [{
    "package": { "ecosystem": "ROS:humble", "name": "foo_bridge" },
    "ranges": [{ "type": "ECOSYSTEM",
                 "events": [{ "introduced": "0" }, { "fixed": "2.3.1" }] }]
  }],
  "references": [{ "type": "ADVISORY", "url": "https://..." }]
}
```

Required: `id`, `summary`, and for every affected package its ecosystem
(`ROS:<distro>`), name and at least one range or listed version. Versions
are REP-127 versions without the Debian increment. Do not disclose an
unfixed vulnerability here; report it privately to the maintainers first.

## Takedown requests for the mirror

The mirror organisation holds copies of public release repositories. To
ask for a repository to be removed, open an issue in this repository or
write to the security contact in `SECURITY.md`, naming the repository and
the reason. Removed mirrors are deleted; rosup then falls back to Software
Heritage for pinned commits.
