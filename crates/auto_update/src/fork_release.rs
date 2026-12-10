use anyhow::{Context as _, Result};
use http_client::{HttpClient as _, HttpClientWithUrl};
use semver::{BuildMetadata, Version};
use serde::Deserialize;
use smol::io::AsyncReadExt as _;
use std::env::consts::{ARCH, OS};

use crate::{AutoUpdateStatus, ReleaseAsset};

pub(crate) const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/k1tbyte/zed/releases/latest";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// `fork-v1.33.0-2` becomes `1.33.0+2`: semver orders numeric build metadata, so revisions compare.
fn version_from_tag(tag: &str) -> Option<Version> {
    let (version, revision) = tag.strip_prefix("fork-v")?.rsplit_once('-')?;
    let mut version = Version::parse(version).ok()?;
    version.build = BuildMetadata::new(&revision.parse::<u64>().ok()?.to_string()).ok()?;
    Some(version)
}

/// The release workflow embeds its tag; any other build is revision 0 of its version.
fn installed_version(app_version: &Version) -> Version {
    option_env!("ZED_FORK_RELEASE_TAG")
        .and_then(version_from_tag)
        .unwrap_or_else(|| Version::new(app_version.major, app_version.minor, app_version.patch))
}

pub(crate) fn asset_name() -> Result<String> {
    match OS {
        "macos" => Ok(format!("Zed-{ARCH}.dmg")),
        "windows" => Ok(format!("Zed-{ARCH}.exe")),
        "linux" => Ok(format!("zed-linux-{ARCH}.tar.gz")),
        unsupported_os => anyhow::bail!("not supported: {unsupported_os}"),
    }
}

pub(crate) async fn latest_release(http_client: &HttpClientWithUrl) -> Result<ReleaseAsset> {
    let mut response = http_client
        .get(LATEST_RELEASE_URL, Default::default(), true)
        .await?;
    let mut body = Vec::new();
    response.body_mut().read_to_end(&mut body).await?;
    anyhow::ensure!(
        response.status().is_success(),
        "failed to fetch the latest fork release: {:?}",
        String::from_utf8_lossy(&body),
    );

    let release: Release =
        serde_json::from_slice(&body).context("error deserializing the latest fork release")?;
    let version = version_from_tag(&release.tag_name)
        .with_context(|| format!("unexpected fork release tag {}", release.tag_name))?;
    let asset_name = asset_name()?;
    let asset = release
        .assets
        .into_iter()
        .find(|asset| asset.name == asset_name)
        .with_context(|| format!("fork release {} has no {asset_name}", release.tag_name))?;
    Ok(ReleaseAsset {
        version: version.to_string(),
        url: asset.browser_download_url,
    })
}

pub(crate) fn newer_version(
    fetched: &ReleaseAsset,
    app_version: &Version,
    status: &AutoUpdateStatus,
) -> Result<Option<Version>> {
    let fetched_version = fetched.version.parse::<Version>()?;
    let current_version = match status {
        AutoUpdateStatus::Updated { version } => version.clone(),
        _ => installed_version(app_version),
    };
    Ok((fetched_version > current_version).then_some(fetched_version))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> ReleaseAsset {
        ReleaseAsset {
            version: version_from_tag(tag).expect("valid tag").to_string(),
            url: String::new(),
        }
    }

    #[test]
    fn test_version_from_tag() {
        assert_eq!(
            version_from_tag("fork-v1.33.0-2"),
            Some(Version::parse("1.33.0+2").expect("valid version"))
        );
        assert_eq!(version_from_tag("fork-v1.33.0"), None);
        assert_eq!(version_from_tag("v1.33.0-pre"), None);
        assert_eq!(version_from_tag("fork-v1.33.0-pre"), None);
    }

    #[test]
    fn test_revisions_order_numerically() {
        let older = release("fork-v1.33.0-9");
        let app_version = Version::new(1, 33, 0);
        let updated = AutoUpdateStatus::Updated {
            version: version_from_tag("fork-v1.33.0-9").expect("valid tag"),
        };
        assert!(
            newer_version(&release("fork-v1.33.0-10"), &app_version, &updated)
                .expect("valid version")
                .is_some()
        );
        assert!(
            newer_version(&older, &app_version, &updated)
                .expect("valid version")
                .is_none()
        );
    }

    #[test]
    fn test_untagged_build_updates_to_any_release_of_its_version() {
        let app_version = Version::parse("1.33.0+stable.abc").expect("valid version");
        let idle = AutoUpdateStatus::Idle;
        assert!(
            newer_version(&release("fork-v1.33.0-1"), &app_version, &idle)
                .expect("valid version")
                .is_some()
        );
        assert!(
            newer_version(&release("fork-v1.32.0-7"), &app_version, &idle)
                .expect("valid version")
                .is_none()
        );
        assert!(
            newer_version(&release("fork-v1.34.0-1"), &app_version, &idle)
                .expect("valid version")
                .is_some()
        );
    }
}
