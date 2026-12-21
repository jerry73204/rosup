# rosup registry metadata overlay

This repository is the metadata overlay rosup reads next to the existing
ROS services (rosdistro, packages.ros.org, release repositories). It holds
no packages and no binaries. The design is `docs/dev/design/registry-overlay.md`
in the rosup repository.

| Directory | Written by | Content |
|---|---|---|
| `config.toml` | maintainers | schema version, mirror URL pattern |
| `derived/keywords/<distro>.toml` | daily job | `<export><rosup><keyword>` / `<category>` of released packages |
| `derived/advisories/*.json` | daily job | GitHub security advisories of ROS repositories, as OSV |
| `recorded/tags/<distro>/<repo>.toml` | daily job, append-only | the commit each release tag pointed to when first seen |
| `curated/yanks/<distro>/<pkg>.toml` | pull requests | yanked versions |
| `curated/advisories/ROS-YYYY-NNNN.json` | pull requests | ROS security advisories (OSV) |

Everything under `derived/` can be deleted and regenerated. `recorded/`
and `curated/` cannot.

The daily job (`.github/workflows/daily.yml`) also mirrors every release
repository outside `ros2-gbp` into the mirror organisation named in
`config.toml`, and asks Software Heritage to archive repositories with new
release tags.

Use it from rosup:

```toml
[resolve]
registry-overlay = "https://github.com/rosup-index/index.git"
```

or `ROSUP_REGISTRY_OVERLAY=<url>`. See `CONTRIBUTING.md` to yank a version
or report an advisory.
