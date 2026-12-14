//! `derived/keywords/<distro>.toml` from the released `package.xml`s in the
//! distribution cache (they are the `package.xml` at each release tag).

use std::collections::BTreeMap;

use rosup_core::registry::KeywordEntry;

use crate::Common;

pub fn run(c: &Common) -> eyre::Result<()> {
    let cache = crate::load_cache(&c.cache)?;
    let mut out: BTreeMap<String, KeywordEntry> = BTreeMap::new();
    for (_, _, packages) in cache.release_repos() {
        for pkg in packages {
            let Some(xml) = cache.package_xml(&pkg) else {
                continue;
            };
            let Ok(meta) = rosup_core::package_xml::registry_metadata(xml) else {
                eprintln!("warning: cannot parse the package.xml of {pkg}");
                continue;
            };
            if meta.keywords.is_empty() && meta.categories.is_empty() {
                continue;
            }
            out.insert(
                pkg,
                KeywordEntry {
                    keywords: meta.keywords,
                    categories: meta.categories,
                },
            );
        }
    }
    let path = c
        .overlay
        .join("derived/keywords")
        .join(format!("{}.toml", c.distro));
    crate::write(&path, &toml::to_string(&out)?)?;
    println!(
        "{} package(s) with keywords → {}",
        out.len(),
        path.display()
    );
    Ok(())
}
