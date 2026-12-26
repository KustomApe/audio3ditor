//! Checking for a newer release: each release publishes an `update.json` with its version.

use anyhow::{Context, Result};
use serde::Deserialize;

/// The latest release's `update.json`.
pub const UPDATE_URL: &str = "https://github.com/KustomApe/audio3ditor/releases/latest/download/update.json";
/// Where to send people for the latest release.
pub const RELEASES_URL: &str = "https://github.com/KustomApe/audio3ditor/releases/latest";
/// Overrides [`UPDATE_URL`], for testing a release before it is published.
pub const UPDATE_ENV: &str = "AUDIO3DITOR_UPDATE_URL";
/// How often to check on launch, in seconds.
pub const CHECK_EVERY: u64 = 24 * 60 * 60;

const MAX_SIZE: u64 = 64 << 10;

/// What `update.json` says about a release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Release {
    pub version: String,
}

/// A version as major, minor and patch numbers. A leading `v` and anything after a `-` or `+`
/// (a pre-release or build tag) are ignored, and missing parts count as 0.
pub fn parse_version(text: &str) -> Option<(u64, u64, u64)> {
    let text = text.trim().trim_start_matches(['v', 'V']);
    let core = text.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>());
    let major = parts.next()?.ok()?;
    let minor = parts.next().unwrap_or(Ok(0)).ok()?;
    let patch = parts.next().unwrap_or(Ok(0)).ok()?;
    parts.next().is_none().then_some((major, minor, patch))
}

/// Whether `latest` is a later version than `current`. Unreadable versions are never newer.
pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

pub fn parse(bytes: &[u8]) -> Result<Release> {
    serde_json::from_slice(bytes).context("update.json is not valid")
}

/// Downloads `update.json` from `url` and returns the release when it is newer than `current`.
pub fn check(url: &str, current: &str) -> Result<Option<Release>> {
    let mut bytes = Vec::new();
    crate::catalog::read_url(url, MAX_SIZE, |chunk| {
        bytes.extend_from_slice(chunk);
        Ok(())
    })?;
    let release = parse(&bytes)?;
    Ok(is_newer(&release.version, current).then_some(release))
}

/// The address to check: [`UPDATE_ENV`] when set, otherwise [`UPDATE_URL`].
pub fn update_url() -> String {
    std::env::var(UPDATE_ENV)
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| UPDATE_URL.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions() {
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("0.4"), Some((0, 4, 0)));
        assert_eq!(parse_version("2.0.1-beta.1"), Some((2, 0, 1)));
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("latest"), None);
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("v0.10.0", "0.9.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.0.9", "0.1.0"));
        assert!(!is_newer("garbage", "0.1.0"));
    }

    #[test]
    fn reads_update_json() {
        let json =
            br#"{"version":"0.3.0","sha256":"ab","url":"https://example.com/a.zip","notarized":false}"#;
        assert_eq!(parse(json).unwrap().version, "0.3.0");
        assert!(parse(b"{}").is_err());

        let dir = std::env::temp_dir().join(format!("audio3ditor-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("update.json");
        std::fs::write(&file, json).unwrap();
        let url = file.to_str().unwrap();
        assert_eq!(
            check(url, "0.2.5").unwrap().map(|r| r.version),
            Some("0.3.0".into())
        );
        assert_eq!(check(url, "0.3.0").unwrap(), None);
    }
}
