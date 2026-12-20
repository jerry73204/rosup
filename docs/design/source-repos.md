# Source Repos — `.repos` file and git repo integration

Several repositories in one project (order, scope, pins, index
repositories, remote `.repos` files, shadowing) are covered by
`repositories.md`, which extends this document.

## Prior art

### Cargo: `[patch]` and source replacement

Cargo has two mechanisms for alternative sources:

**`[patch.crates-io]`** — override a specific dependency with a local
path or git repo. Per-dependency (like our `[resolve.overrides]`).

**`[source]` replacement** — replace an entire registry with a mirror.

**Cargo's git dependency syntax** — the convention we follow:

```toml
[dependencies]
uuid = { git = "https://github.com/uuid-rs/uuid", branch = "next" }
uuid = { git = "https://github.com/uuid-rs/uuid", tag = "1.0.0" }
uuid = { git = "https://github.com/uuid-rs/uuid", rev = "abc123" }
```

### uv (Python): `[[tool.uv.index]]`

uv registers named package indexes. A `.repos` file is analogous —
a named index of git repos.

---

## Design for rosup (implemented)

### Two source forms in `[[resolve.sources]]`

```toml
# .repos file source (multiple repos)
[[resolve.sources]]
name = "autoware"
repos = "autoware.repos"     # path relative to workspace root

# Direct git repo source (Cargo-style)
[[resolve.sources]]
name = "my-nav2-fork"
git = "https://github.com/myfork/navigation2.git"
branch = "humble"            # or tag = "1.5.0" or rev = "abc123"
```

The `repos` form reads a vcstool `.repos` YAML file containing multiple
repos. The `git` form points to a single repo using Cargo's
`git`/`branch`/`tag`/`rev` convention.

### Resolution order

Registered sources are checked right after `[resolve.overrides]` and before
the ament environment, rosdep, and rosdistro — like Cargo's `[patch]`, they
are explicit user intent. The full order is defined in
`dependency-model.md` ("Resolution Order in rosup").

### Package → repo mapping

For a `.repos` source, rosup builds an index mapping package names to repo
entries (`repos_file::build_package_index`). Three strategies, each filling
gaps left by the previous one:

1. **Git scan** — bare-clone the repo (`--filter=blob:none`) into
   the shared cache (`git/`) and read every `package.xml` from the tree at the entry's
   version (`ls-tree` + `show`). Finds every package, including private
   multi-package repos.
2. **rosdistro URL match** — a rosdistro package whose source URL matches
   the entry's URL belongs to that repo.
3. **Path fallback** — the last segment of the entry's path is taken as a
   package name.

For a direct `git` source, the rosdistro URL match is used; otherwise the
source's `name` is taken as the package name (single-package repo).

**Cost:** the git scan bare-clones **every** repo listed in a `.repos` file
at plan time (once; later runs fetch). Checkouts (worktrees) are still
created only for repos that provide a needed dep.

### What we DON'T do

- **No `rosup import` command** — use `vcs import` for workspace assembly.
- **No checkout of ALL repos** — only repos needed by deps get a worktree
  (the index step does keep a bare clone of each, see above).
- **No modification of `.repos` files** — rosup reads them, never writes.

### Lockfile integration

The lockfile records such deps with `source = "repos"`, their URL, ref,
and the commit checked out; see `lockfile.md`.

---

## Scenarios

**Scenario 1: Autoware developer** — uses `vcs import` to clone repos
into `src/`. Those become workspace members. No `.repos` registration
needed.

**Scenario 2: Autoware user** — has their own packages, depends on
Autoware. Registers the `.repos` file as a source. rosup pulls only
the needed Autoware repos into `.rosup/src/`.

```toml
[[resolve.sources]]
name = "autoware"
repos = "autoware.repos"
```

**Scenario 3: Fork of a single dependency** — uses the `git` form to
point at a fork repo.

```toml
[[resolve.sources]]
name = "my-nav2-fork"
git = "https://github.com/myfork/navigation2.git"
tag = "1.1.20-patched"
```

---

## Comparison

| Feature | vcs import | rosup resolve with sources |
|---------|-----------|---------------------------|
| Clones | Everything in the file | Only repos needed by deps |
| Destination | `src/` (workspace members) | `.rosup/src/` (dep layer) |
| Version pin | From .repos file | From .repos file + lockfile SHA |
| User intent | "I'm developing these" | "I depend on these" |
| VCS support | git (Cargo-style `git`/`branch`/`tag`/`rev`) | git (future: hg, svn) |
