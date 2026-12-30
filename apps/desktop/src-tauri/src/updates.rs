//! On-demand check against the latest published GitHub release.
use semver::Version;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const LATEST: &str = "https://api.github.com/repos/alifirozjaei/TalkNib/releases/latest";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    prerelease: bool,
    draft: bool,
}

#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "status", content = "version", rename_all = "lowercase")]
pub enum Update {
    Available(String),
    Current,
    Ahead(String),
}

fn compare_release(installed: &str, body: &[u8]) -> Result<Update, String> {
    let release: Release = serde_json::from_slice(body).map_err(|_| "Invalid release response.")?;
    let tag = release.tag_name.trim();
    let latest = Version::parse(tag.strip_prefix('v').unwrap_or(tag))
        .map_err(|_| "Invalid release version.")?;
    if release.draft || release.prerelease || !latest.pre.is_empty() {
        return Err("Expected a stable release.".into());
    }
    let current = Version::parse(installed).map_err(|_| "Invalid installed version.")?;
    Ok(match latest.cmp_precedence(&current) {
        std::cmp::Ordering::Greater => Update::Available(latest.to_string()),
        std::cmp::Ordering::Equal => Update::Current,
        std::cmp::Ordering::Less => Update::Ahead(latest.to_string()),
    })
}

#[tauri::command(async)]
pub fn check_for_updates() -> Result<Update, String> {
    let agent = ureq::config::Config::builder()
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .timeout_global(Some(Duration::from_secs(12)))
        .max_redirects(0)
        .build()
        .new_agent();
    let mut response = agent
        .get(LATEST)
        .header("User-Agent", "TalkNib")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|err| match err {
            ureq::Error::StatusCode(403 | 429) => "GitHub denied the request. Try again later.",
            ureq::Error::StatusCode(404) => "No public release was found on GitHub.",
            _ => "Could not reach GitHub. Check your connection and try again.",
        })?;
    let body = response
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_vec()
        .map_err(|_| "Could not read the release information.")?;
    compare_release(env!("CARGO_PKG_VERSION"), &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(tag: &str) -> Result<Update, String> {
        let body = serde_json::json!({"tag_name":tag,"draft":false,"prerelease":false});
        compare_release("0.1.2", body.to_string().as_bytes())
    }

    #[test]
    fn compares_versions_by_precedence() {
        assert_eq!(check("v0.1.10"), Ok(Update::Available("0.1.10".into())));
        assert_eq!(check("0.1.2+build"), Ok(Update::Current));
        assert_eq!(check("v0.1.1"), Ok(Update::Ahead("0.1.1".into())));
    }

    #[test]
    fn rejects_invalid_and_unpublished_releases() {
        assert!(check("nightly").is_err());
        assert!(check("v1.0.0-rc.1").is_err());
        assert!(compare_release("0.1.2", b"{}").is_err());
        for (draft, prerelease) in [(true, false), (false, true)] {
            let body =
                serde_json::json!({"tag_name":"v1.0.0","draft":draft,"prerelease":prerelease});
            assert!(compare_release("0.1.2", body.to_string().as_bytes()).is_err());
        }
    }

    #[test]
    #[ignore = "requires a live connection to GitHub"]
    fn checks_published_release() {
        println!("{:?}", check_for_updates().unwrap());
    }
}
