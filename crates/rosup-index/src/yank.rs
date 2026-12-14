//! The yank authority rule: the pull request author must be a maintainer
//! listed in the package's released `package.xml` and have push access to
//! its release repository (`registry-overlay.md`, "Decisions").

use std::path::Path;

use crate::Common;

#[derive(Debug, serde::Deserialize)]
struct YankFile {
    #[serde(default)]
    yank: Vec<rosup_core::registry::Yank>,
}

pub fn run(
    c: &Common,
    file: &Path,
    author_emails: &[String],
    push_access: bool,
) -> eyre::Result<()> {
    let cache = crate::load_cache(&c.cache)?;
    // curated/yanks/<distro>/<pkg>.toml
    let rel: Vec<String> = file
        .components()
        .map(|p| p.as_os_str().to_string_lossy().into_owned())
        .collect();
    let [.., a, b, distro, name] = rel.as_slice() else {
        eyre::bail!(
            "{} is not curated/yanks/<distro>/<package>.toml",
            file.display()
        );
    };
    if a != "curated" || b != "yanks" || !name.ends_with(".toml") {
        eyre::bail!(
            "{} is not curated/yanks/<distro>/<package>.toml",
            file.display()
        );
    }
    if *distro != c.distro {
        eyre::bail!(
            "{} is for {distro}, the check runs for {}",
            file.display(),
            c.distro
        );
    }
    let pkg = name.trim_end_matches(".toml");
    let parsed: YankFile = toml::from_str(&std::fs::read_to_string(c.overlay.join(file))?)
        .map_err(|e| eyre::eyre!("{}: {e}", file.display()))?;
    if parsed.yank.is_empty() {
        eyre::bail!("{} has no [[yank]] entry", file.display());
    }
    for y in &parsed.yank {
        if y.reason.trim().is_empty() {
            eyre::bail!("yank of {pkg} {} has no reason", y.version);
        }
    }
    let Some(xml) = cache.package_xml(pkg) else {
        eyre::bail!("{pkg} is not released in {}", c.distro);
    };
    let meta = rosup_core::package_xml::registry_metadata(xml)?;
    let maintainer = meta.maintainers.iter().any(|(_, email)| {
        author_emails
            .iter()
            .any(|a| a.trim().eq_ignore_ascii_case(email.trim()))
    });
    if !maintainer {
        let listed: Vec<String> = meta
            .maintainers
            .iter()
            .map(|(n, e)| format!("{n} <{e}>"))
            .collect();
        eyre::bail!(
            "the author is not a maintainer of {pkg} (package.xml lists {})",
            listed.join(", ")
        );
    }
    if !push_access {
        eyre::bail!("the author has no push access to the release repository of {pkg}");
    }
    println!("ok: yank of {pkg} by a maintainer with push access");
    Ok(())
}
