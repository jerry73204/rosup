# Feature: Shell Completion

> **Status:** Implemented. Dynamic completions (Phase 5.5) use
> `clap_complete`'s `CompleteEnv` instead of a hidden `__complete`
> subcommand: the script `rosup completions <shell>` prints runs
> `COMPLETE=<shell> rosup -- <words>`. `--static` prints the static script.
> Candidates: package names for `-p`, executables and launch files for
> `run` / `launch` (of the package already on the command line, else all),
> profile names for `--profile`. See `docs/reference/cli.md`.

## Problem

rosup has many subcommands and flags. Without shell completion, users must
remember exact flag names and rely on `--help`. Completion also enables
workspace-aware suggestions such as completing package names from the current
project's member list.

## UX (implemented)

```bash
rosup completions <shell>            # print installation instructions
rosup completions <shell> --install  # write the script to the shell's directory
rosup completions <shell> --print    # print the raw script (for piping)
```

`--install` writes to `~/.local/share/bash-completion/completions/rosup`
(bash), `~/.zfunc/_rosup` (zsh), or `~/.config/fish/completions/rosup.fish`
(fish). `--print` works for every shell `clap_complete` supports (also
elvish, powershell).

## Static Completions (Phase 1)

Generate static completion scripts covering all commands and flags. These do
not require a live workspace and are sufficient for the majority of use cases.

Clap provides `clap_complete` as an out-of-the-box completion generator.
Adding it is a small change:

```toml
# rosup-cli/Cargo.toml
[dependencies]
clap_complete = "4"
```

```rust
// main.rs
Command::Completions { shell } => {
    clap_complete::generate(shell, &mut Cli::command(), "rosup", &mut std::io::stdout());
}
```

`clap_complete` natively supports `bash`, `zsh`, `fish`, `elvish`, and
`powershell`. The `Shell` enum from `clap_complete` can be used directly as
the clap argument type.

## Dynamic Completions (Phase 2)

Extend completions to be workspace-aware: complete package names, node names,
and launch file names from the current project.

### Package name completion (`-p`, `--package`)

When the cursor is after `-p` or `--package`, complete with names from the
current workspace member list.

### Node name completion (`rosup run <pkg> <node>`)

Complete the second positional argument with nodes discovered from
`rosup list nodes -p <pkg> -q`.

### Launch file completion (`rosup launch <pkg> <file>`)

Complete launch file names from `rosup list launches -p <pkg> -q`.

Dynamic completions require a shell-specific mechanism:

| Shell | Mechanism                                         |
|-------|---------------------------------------------------|
| Bash  | `complete -C rosup rosup` (command completion)   |
| Zsh   | `_arguments` with `(( $+commands[rosup] ))` guard |
| Fish  | `complete --command rosup --arguments "(rosup ...)"`|

The `rosup completions` output for dynamic shells will call back into rosup
with a special hidden subcommand (e.g. `rosup __complete`) that reads the
partial command line and emits candidates.

## Installation Helpers

### Bash

```bash
# ~/.bashrc or ~/.bash_completion.d/rosup
source <(rosup completions bash --print)
```

### Zsh

```zsh
# Add to fpath before compinit
fpath=(~/.zfunc $fpath)
autoload -Uz compinit && compinit
```

Then run:

```zsh
rosup completions zsh --print > ~/.zfunc/_rosup
```

### Fish

Fish auto-loads completions from `~/.config/fish/completions/`:

```fish
rosup completions fish --print > ~/.config/fish/completions/rosup.fish
```

## Implementation Notes

- Static completions are done (`Command::Completions` with `clap_complete`).
- Dynamic completions require `rosup list` (see `features/list.md`) to be implemented
  first, as it provides the data source for dynamic candidates.
- The hidden `__complete` subcommand should be excluded from `--help` output
  (`#[clap(hide = true)]`).
- Shell completion scripts should be checked in under `completions/` in the
  repository and regenerated as part of the release workflow so users can
  install them without running `rosup` first (e.g. via a package manager).
