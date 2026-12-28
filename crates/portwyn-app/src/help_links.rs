//! Help menu links: pages on Portwyn's website, Discord and Discussions.

pub const DISCORD: &str = "https://discord.gg/sUexruxmfk";
/// The website, built from the docs pages.
pub const SITE: &str = "https://portwyn.app";
pub const GETTING_STARTED: &str = "getting-started";
pub const TROUBLESHOOTING: &str = "troubleshooting";

fn valid_repository(name: &str) -> bool {
    name.split('/').count() == 2
        && name.split('/').all(|part| !part.is_empty())
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(&c))
}

fn valid_tag(tag: &str) -> bool {
    portwyn_core::updates::release_tag(tag).is_ok()
}

/// A page on the website, e.g. [`GETTING_STARTED`].
#[must_use]
pub fn site_page(page: &str) -> String {
    format!("{SITE}/{}/", page.trim_matches('/'))
}

/// **Ask a Question**: the repository's Discussions.
#[must_use]
pub fn discussions(repository: Option<&str>) -> Option<String> {
    repository
        .filter(|name| valid_repository(name))
        .map(|name| format!("https://github.com/{name}/discussions"))
}

/// The release page with its notes.
#[must_use]
pub fn release_page(repository: &str, tag: &str) -> Option<String> {
    (valid_repository(repository) && valid_tag(tag))
        .then(|| format!("https://github.com/{repository}/releases/tag/{tag}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_follow_the_installed_tag() {
        assert_eq!(
            site_page(GETTING_STARTED),
            "https://portwyn.app/getting-started/"
        );
        assert_eq!(
            site_page(TROUBLESHOOTING),
            "https://portwyn.app/troubleshooting/"
        );
        assert_eq!(
            discussions(Some("Owner/Portwyn")).as_deref(),
            Some("https://github.com/Owner/Portwyn/discussions")
        );
        assert_eq!(
            release_page("Owner/Portwyn", "v0.2.0").as_deref(),
            Some("https://github.com/Owner/Portwyn/releases/tag/v0.2.0")
        );
        for bad in [
            None,
            Some("a/b/c"),
            Some("a b/c"),
            Some(""),
            Some("/Portwyn"),
        ] {
            assert_eq!(discussions(bad), None, "{bad:?}");
        }
        for tag in ["main", "v0.2.0-rc.1", "0.2.0"] {
            assert_eq!(release_page("Owner/Portwyn", tag), None);
        }
    }
}
