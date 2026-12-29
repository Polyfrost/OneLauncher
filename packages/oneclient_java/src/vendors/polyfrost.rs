use reqwest::{Method, Request};
use serde::Deserialize;
use url::Url;

use oneclient_net::RequestClient;
use polyio::Checksum;

use crate::data::{JavaPackage, PackageArchive};
use crate::error::JavaResult;
use crate::platform::HostArch;
use crate::vendors::{JavaRuntimeProvider, JavaVendor};

/// Java 25 rebuilt for macOS 10.14 and 10.15, where no other vendor's AWT loads
pub struct PolyfrostRuntimeProvider;

const MAJOR: u32 = 25;

const LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/Polyfrost/java-25-mojave/releases/latest";

const JDK_SUFFIX: &str = "_macos-x64_bin.tar.gz";

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

#[async_trait::async_trait]
impl JavaRuntimeProvider for PolyfrostRuntimeProvider {
    fn vendor(&self) -> JavaVendor {
        JavaVendor::Polyfrost
    }

    #[tracing::instrument(level = "debug", skip(self, net))]
    async fn list_arch_packages(
        &self,
        major: Option<u32>,
        arch: HostArch,
        net: &RequestClient,
    ) -> JavaResult<Vec<JavaPackage>> {
        if arch != HostArch::X86_64 || major.is_some_and(|major| major != MAJOR) {
            return Ok(Vec::new());
        }

        let release = net
            .send_as::<Release>(Request::new(Method::GET, Url::parse(LATEST_RELEASE_URL)?))
            .await?;
        Ok(jdk_package(release).into_iter().collect())
    }
}

fn jdk_package(release: Release) -> Option<JavaPackage> {
    let Some(asset) = release
        .assets
        .into_iter()
        .find(|asset| asset.name.ends_with(JDK_SUFFIX))
    else {
        tracing::warn!(tag = %release.tag_name, "the Polyfrost Java release has no JDK tarball");
        return None;
    };
    let checksum = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .map(Checksum::sha256);

    Some(
        JavaPackage {
            download_url: asset.browser_download_url,
            name: asset.name,
            java_version: release
                .tag_name
                .split(['.', '+'])
                .map_while(|part| part.parse().ok())
                .collect(),
            vendor: JavaVendor::Polyfrost,
            archive: PackageArchive::TarGz,
            checksum: None,
            size: Some(asset.size),
        }
        .with_checksum(checksum),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_jdk_is_picked_out_of_the_release_assets() {
        let asset = |name: &str| {
            serde_json::json!({
                "name": name,
                "size": 7,
                "digest": format!("sha256:{}", "a".repeat(64)),
                "browser_download_url": format!("https://example.com/{name}"),
            })
        };
        let release = serde_json::json!({
            "tag_name": "25.0.5.1+2",
            "assets": [
                asset("polyfrost-jdk-25.0.5.1+2-macos-x64-installer.zip"),
                asset("jdk-25.0.5.1+2_macos-x64_bin-symbols.tar.gz"),
                asset("jdk-25.0.5.1+2_macos-x64_bin.tar.gz"),
            ],
        });

        let package = jdk_package(serde_json::from_value(release).unwrap()).unwrap();

        assert_eq!(package.name, "jdk-25.0.5.1+2_macos-x64_bin.tar.gz");
        assert_eq!(package.java_version, [25, 0, 5, 1, 2]);
        assert_eq!(package.checksum, Some(Checksum::sha256("a".repeat(64))));
    }
}
