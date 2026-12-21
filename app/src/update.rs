//! The launch check only reads release metadata. Downloads happen in the user's browser.

use std::path::PathBuf;
use std::time::Duration;

use semver::Version;

const RELEASE_API: &str = "https://api.github.com/repos/Kyle-j-bush/open-review-rune/releases/latest";
pub(crate) const RELEASE_PAGE: &str = "https://github.com/Kyle-j-bush/open-review-rune/releases/latest";

pub(crate) struct Update {
    pub version: Version,
    pub skip_file: Option<PathBuf>,
}

impl Update {
    pub fn check() -> Option<Self> {
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_global(Some(Duration::from_secs(5)))
            .user_agent("Open Review")
            .build()
            .new_agent();
        let mut response = agent
            .get(RELEASE_API)
            .header("Accept", "application/vnd.github+json")
            .call()
            .ok()?;
        let body = response
            .body_mut()
            .with_config()
            .limit(256 * 1024)
            .read_to_string()
            .ok()?;
        let current = Version::parse(env!("CARGO_PKG_VERSION")).ok()?;
        let version = newer_release(&body, &current)?;
        let skip_file = crate::viewed::data_dir().map(|dir| dir.join(format!("skip-update-{version}")));
        if skip_file.as_ref().is_some_and(|file| file.is_file()) {
            return None;
        }
        Some(Self { version, skip_file })
    }

    pub fn skip(self) {
        if let Some(file) = self.skip_file {
            let result = file.parent().map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::File::create_new(file));
            if let Err(error) = result
                && error.kind() != std::io::ErrorKind::AlreadyExists
            {
                eprintln!("open-review: couldn't save skipped version: {error}");
            }
        }
    }
}

fn newer_release(body: &str, current: &Version) -> Option<Version> {
    let doc = rune_json::parse(body).ok()?;
    let tag = doc.root().get("tag_name")?.as_str()?;
    let mut version = Version::parse(tag.strip_prefix('v').unwrap_or(tag)).ok()?;
    version.build = semver::BuildMetadata::EMPTY;
    (version.pre.is_empty() && version.cmp_precedence(current).is_gt()).then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offers_only_newer_stable_releases() {
        let current = Version::new(0, 9, 0);
        assert_eq!(
            newer_release(r#"{"tag_name":"v0.10.0"}"#, &current),
            Some(Version::new(0, 10, 0))
        );
        for tag in ["v0.8.0", "v0.9.0+build", "v0.10.0-rc.1", "latest"] {
            assert_eq!(newer_release(&format!(r#"{{"tag_name":"{tag}"}}"#), &current), None);
        }
    }
}
