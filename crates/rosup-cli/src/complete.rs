//! Dynamic shell completions (`docs/dev/features/shell-completion.md`).
//!
//! The shell scripts that `rosup completions` writes call back into
//! `rosup` (`COMPLETE=<shell> rosup -- <words>`, clap_complete's
//! `CompleteEnv`), which completes the command line here. Candidates come
//! from the project in the current directory: package names, profile
//! names, and the executables and launch files `rosup list` finds.

use clap_complete::engine::{ArgValueCandidates, CompletionCandidate};
use rosup_core::{list, profile, project::Project};

/// Environment variable that switches `rosup` into completion mode.
pub const VAR: &str = "COMPLETE";

fn project() -> Option<Project> {
    Project::load_from(&std::env::current_dir().ok()?).ok()
}

fn candidates(names: impl IntoIterator<Item = String>) -> Vec<CompletionCandidate> {
    names.into_iter().map(CompletionCandidate::new).collect()
}

/// Names of the project's packages.
pub fn packages() -> ArgValueCandidates {
    ArgValueCandidates::new(|| {
        let names = project()
            .and_then(|p| p.package_dirs().ok())
            .map(|dirs| dirs.into_iter().map(|(_, m)| m.name).collect::<Vec<_>>())
            .unwrap_or_default();
        candidates(names)
    })
}

/// Profile names: built-ins plus the project's `[profile.*]`.
pub fn profiles() -> ArgValueCandidates {
    ArgValueCandidates::new(|| {
        let project = project();
        candidates(profile::names(project.as_ref().map(|p| &p.config)))
    })
}

/// Executables of the package named on the command line (`rosup run <pkg>
/// <TAB>`), or of every package when none is named.
pub fn nodes() -> ArgValueCandidates {
    ArgValueCandidates::new(|| {
        let names = package_infos()
            .into_iter()
            .flat_map(|p| p.nodes)
            .collect::<Vec<_>>();
        candidates(names)
    })
}

/// Launch files of the package named on the command line (`rosup launch
/// <pkg> <TAB>`), or of every package.
pub fn launches() -> ArgValueCandidates {
    ArgValueCandidates::new(|| {
        let names = package_infos()
            .into_iter()
            .flat_map(|p| p.launches)
            .collect::<Vec<_>>();
        candidates(names)
    })
}

fn package_infos() -> Vec<list::PackageInfo> {
    let Some(project) = project() else {
        return Vec::new();
    };
    let words: Vec<String> = std::env::args().collect();
    let pkg = package_word(&words);
    list::packages(&project, pkg.as_deref())
        .or_else(|_| list::packages(&project, None))
        .unwrap_or_default()
}

/// The package argument of `run` / `launch` in a completion request
/// (`rosup -- rosup [flags] run [flags] <pkg> <partial>`): the first
/// positional word after the subcommand, unless it is the word being
/// completed (the last one).
pub fn package_word(words: &[String]) -> Option<String> {
    // Words after the `--` that separates the completer's own arguments.
    let start = words.iter().position(|w| w == "--").map_or(0, |i| i + 1);
    let words = &words[start..];
    let sub = words.iter().position(|w| w == "run" || w == "launch")?;
    let mut rest = words[sub + 1..].iter().enumerate().peekable();
    let last = words.len().checked_sub(sub + 2)?;
    while let Some((i, w)) = rest.next() {
        if w == "--profile" {
            rest.next();
            continue;
        }
        if w.starts_with('-') {
            continue;
        }
        return (i < last).then(|| w.clone());
    }
    None
}

/// The script that registers dynamic completions with `shell`, or `None`
/// for a shell clap_complete has no dynamic support for.
pub fn registration(shell: clap_complete::Shell) -> Option<Vec<u8>> {
    use clap_complete::env::{self, EnvCompleter};
    let completer: &dyn EnvCompleter = match shell {
        clap_complete::Shell::Bash => &env::Bash,
        clap_complete::Shell::Zsh => &env::Zsh,
        clap_complete::Shell::Fish => &env::Fish,
        clap_complete::Shell::Elvish => &env::Elvish,
        clap_complete::Shell::PowerShell => &env::Powershell,
        _ => return None,
    };
    let mut buf = Vec::new();
    // `rosup` is looked up on PATH when completing, so the script keeps
    // working when the binary moves.
    completer
        .write_registration(VAR, "rosup", "rosup", "rosup", &mut buf)
        .ok()?;
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn package_word_after_subcommand() {
        assert_eq!(
            package_word(&words("rosup -- rosup run my_pkg ta")).as_deref(),
            Some("my_pkg")
        );
        assert_eq!(
            package_word(&words("rosup -- rosup launch --profile release my_pkg ")).as_deref(),
            Some("my_pkg")
        );
        assert_eq!(
            package_word(&words("rosup -- rosup -v run --release my_pkg x")).as_deref(),
            Some("my_pkg")
        );
    }

    #[test]
    fn package_word_none_while_completing_package() {
        assert_eq!(package_word(&words("rosup -- rosup run my_p")), None);
        assert_eq!(package_word(&words("rosup -- rosup build -p x")), None);
    }

    #[test]
    fn registration_for_supported_shells() {
        let bash = String::from_utf8(registration(clap_complete::Shell::Bash).unwrap()).unwrap();
        assert!(bash.contains("COMPLETE=\"bash\""), "{bash}");
        assert!(registration(clap_complete::Shell::Fish).is_some());
        assert!(registration(clap_complete::Shell::Zsh).is_some());
    }
}
