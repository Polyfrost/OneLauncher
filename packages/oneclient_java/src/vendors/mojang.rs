use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use futures_util::TryStreamExt;
use oneclient_common::paths;
use oneclient_events::{EventBus, GroupedProgressSession, TaskCategory};
use oneclient_net::RequestClient;
use polyio::Checksum;
use reqwest::{Method, Request};
use serde::Deserialize;
use url::Url;

use crate::data::JavaPackage;
use crate::error::{JavaError, JavaResult};
use crate::platform::{HostArch, HostOs, HostTarget};
use crate::vendors::{JavaRuntimeProvider, JavaVendor};

pub struct MojangRuntimeProvider;

const INDEX_URL: &str = "https://piston-meta.mojang.com/v1/products/java-runtime/2ec0cc96c44e5a76b9c8b7c39df7210883d12871/all.json";

const FILE_CONCURRENCY: usize = 16;

pub(crate) const INSTALL_PREFIX: &str = "mojang-";

#[derive(Deserialize)]
struct IndexEntry {
    manifest: IndexManifest,
    version: IndexVersion,
}

#[derive(Deserialize)]
struct IndexManifest {
    sha1: String,
    url: String,
}

#[derive(Deserialize)]
struct IndexVersion {
    name: String,
}

#[derive(Deserialize)]
struct RuntimeManifest {
    files: BTreeMap<String, ManifestEntry>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum ManifestEntry {
    Directory,
    File {
        #[serde(default)]
        executable: bool,
        downloads: FileDownloads,
    },
    Link {
        target: String,
    },
}

#[derive(Deserialize)]
struct FileDownloads {
    raw: RawDownload,
}

#[derive(Deserialize)]
struct RawDownload {
    sha1: String,
    size: u64,
    url: String,
}

#[async_trait::async_trait]
impl JavaRuntimeProvider for MojangRuntimeProvider {
    fn vendor(&self) -> JavaVendor {
        JavaVendor::Mojang
    }

    #[tracing::instrument(level = "debug", skip(self, net))]
    async fn list_arch_packages(
        &self,
        major: Option<u32>,
        arch: HostArch,
        net: &RequestClient,
    ) -> JavaResult<Vec<JavaPackage>> {
        let Some(platform) = mojang_platform(HostTarget::CURRENT.os, arch) else {
            return Ok(Vec::new());
        };

        let mut index = net
            .send_as::<BTreeMap<String, BTreeMap<String, Vec<IndexEntry>>>>(Request::new(
                Method::GET,
                Url::parse(INDEX_URL)?,
            ))
            .await?;

        let Some(components) = index.remove(platform) else {
            return Ok(Vec::new());
        };

        let mut packages: Vec<JavaPackage> = components
            .into_iter()
            .filter(|(component, _)| {
                (component.starts_with("java-runtime-") || component == "jre-legacy")
                    && !component.ends_with("-snapshot")
            })
            .filter_map(|(component, entries)| {
                let entry = entries.into_iter().next()?;
                let java_version = version_numbers(&entry.version.name)?;
                if major.is_some_and(|filter| java_version.first() != Some(&filter)) {
                    return None;
                }

                Some(
                    JavaPackage {
                        download_url: entry.manifest.url,
                        name: format!(
                            "{INSTALL_PREFIX}{platform}-{component}-{}",
                            entry.version.name
                        ),
                        java_version,
                        vendor: JavaVendor::Mojang,
                        archive: HostTarget::CURRENT.archive(),
                        checksum: None,
                        size: None,
                    }
                    .with_checksum(Some(Checksum::sha1(entry.manifest.sha1))),
                )
            })
            .collect();

        super::sort_packages_by_major_desc(&mut packages);
        tracing::debug!(count = packages.len(), "listed Mojang packages");
        Ok(packages)
    }

    #[tracing::instrument(level = "debug", skip_all)]
    async fn install_package(
        &self,
        package: &JavaPackage,
        net: &RequestClient,
        events: &EventBus,
        progress: Option<&GroupedProgressSession>,
    ) -> JavaResult<PathBuf> {
        let _installing = crate::install::INSTALLS.lock().await;

        let java_dir = paths::java_dir()?;
        let name = polyio::sanitize_path(&package.name);
        let root = java_dir.join(&name);
        let staging = java_dir.join(format!("{}.extracting", name.display()));
        let _ = polyio::remove_dir_all(&staging).await;

        let result = async {
            install_files(package, &staging, &root, net, events, progress).await?;
            crate::install::replace_install(&staging, &root).await
        }
        .await;
        if result.is_err() {
            let _ = polyio::remove_dir_all(&staging).await;
        }
        result?;

        let executable = {
            let package = package.clone();
            tokio::task::spawn_blocking(move || {
                crate::install::resolve_installed_executable(&root, &package)
            })
            .await
            .map_err(|err| polyio::IOError::from(std::io::Error::other(err)))?
        };

        tracing::info!(name = %package.name, "installed Mojang Java runtime");
        Ok(executable)
    }
}

async fn install_files(
    package: &JavaPackage,
    staging: &Path,
    root: &Path,
    net: &RequestClient,
    events: &EventBus,
    progress: Option<&GroupedProgressSession>,
) -> JavaResult<()> {
    let manifest_body = net
        .send(Request::new(
            Method::GET,
            Url::parse(&package.download_url)?,
        ))
        .await?
        .bytes()
        .await
        .map_err(oneclient_net::RequestError::from)?;

    if let Some(expected) = &package.checksum
        && !polyio::sha1_bytes(&manifest_body).eq_ignore_ascii_case(&expected.hex)
    {
        return Err(malformed(package));
    }

    let manifest: RuntimeManifest =
        serde_json::from_slice(&manifest_body).map_err(|_| malformed(package))?;

    let mut files = Vec::new();
    let mut links = Vec::new();
    for (path, entry) in manifest.files {
        let relative =
            contained(Path::new(""), Path::new(&path)).ok_or_else(|| malformed(package))?;
        match entry {
            ManifestEntry::Directory => polyio::create_dir_all(staging.join(&relative)).await?,
            ManifestEntry::File {
                executable,
                downloads,
            } => files.push((relative, executable, downloads.raw)),
            ManifestEntry::Link { target } => {
                let parent = relative.parent().unwrap_or(Path::new(""));
                let target =
                    contained(parent, Path::new(&target)).ok_or_else(|| malformed(package))?;
                links.push((relative, target));
            }
        }
    }

    let total: u64 = files.iter().map(|(_, _, raw)| raw.size).sum();
    let major = package.java_version.first().copied().unwrap_or(0);
    let child = progress.map(|session| {
        session.child(
            format!("{} {major}", package.vendor),
            total,
            TaskCategory::Java,
        )
    });
    let done = AtomicU64::new(0);

    futures_util::stream::iter(files.into_iter().map(Ok::<_, JavaError>))
        .try_for_each_concurrent(FILE_CONCURRENCY, |(relative, executable, raw)| {
            let dest = staging.join(relative);
            let child = child.as_ref();
            let done = &done;
            async move {
                oneclient_net::download_verified(
                    net,
                    events,
                    &raw.url,
                    &dest,
                    Some(&Checksum::sha1(&raw.sha1)),
                    raw.size,
                    None,
                )
                .await?;

                #[cfg(unix)]
                if executable {
                    use std::os::unix::fs::PermissionsExt;
                    tokio::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))
                        .await
                        .map_err(polyio::IOError::from)?;
                }
                #[cfg(not(unix))]
                let _ = executable;

                let current = done.fetch_add(raw.size, Ordering::Relaxed) + raw.size;
                if let Some(child) = child {
                    child.set_progress(current, Some(total));
                }
                Ok(())
            }
        })
        .await?;

    let link_base = if cfg!(windows) { staging } else { root };
    for (link, target) in links {
        polyio::symlink_file(link_base.join(target), staging.join(link)).await?;
    }

    Ok(())
}

fn malformed(package: &JavaPackage) -> JavaError {
    JavaError::ArchiveExtractFailed {
        archive: package.name.clone(),
    }
}

fn contained(base: &Path, relative: &Path) -> Option<PathBuf> {
    let mut parts: Vec<_> = base.components().collect();
    for component in relative.components() {
        match component {
            Component::Normal(_) => parts.push(component),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.iter().collect())
}

fn leading_major(name: &str) -> Option<u32> {
    let digits: String = name.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

fn version_numbers(name: &str) -> Option<Vec<u32>> {
    let major = leading_major(name)?;
    let build = name.split('-').next().unwrap_or(name);
    let numbers: Vec<u32> = build
        .split('.')
        .map_while(|part| part.parse().ok())
        .collect();
    if numbers.first() == Some(&major) {
        Some(numbers)
    } else {
        Some(vec![major])
    }
}

const fn mojang_platform(os: HostOs, arch: HostArch) -> Option<&'static str> {
    match (os, arch) {
        (HostOs::Windows, HostArch::X86_64) => Some("windows-x64"),
        (HostOs::Windows, HostArch::X86) => Some("windows-x86"),
        (HostOs::Windows, HostArch::Aarch64) => Some("windows-arm64"),
        (HostOs::MacOs, HostArch::X86_64) => Some("mac-os"),
        (HostOs::MacOs, HostArch::Aarch64) => Some("mac-os-arm64"),
        (HostOs::Linux { musl: false }, HostArch::X86_64) => Some("linux"),
        (HostOs::Linux { musl: false }, HostArch::X86) => Some("linux-i386"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_failed_reinstall_keeps_the_existing_runtime() {
        let java_dir = crate::install::tests::java_dir();
        let name = "mojang-reinstall-21.0.7";
        let existing = java_dir.join(name);
        std::fs::create_dir_all(&existing).unwrap();
        std::fs::write(existing.join("marker"), b"").unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let package = JavaPackage {
            download_url: format!("http://{addr}/manifest.json"),
            name: name.to_string(),
            java_version: vec![21],
            vendor: JavaVendor::Mojang,
            archive: HostTarget::CURRENT.archive(),
            checksum: None,
            size: None,
        };
        let net = RequestClient::new(oneclient_net::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();

        let result = MojangRuntimeProvider
            .install_package(&package, &net, &EventBus::new(tx), None)
            .await;

        assert!(result.is_err());
        assert!(existing.join("marker").exists());
        assert!(!java_dir.join(format!("{name}.extracting")).exists());
        std::fs::remove_dir_all(&existing).unwrap();
    }

    #[test]
    fn majors_come_from_the_leading_digits() {
        assert_eq!(leading_major("8u74-cacert462b08"), Some(8));
        assert_eq!(leading_major("16.0.1.9.1_3"), Some(16));
        assert_eq!(leading_major("21.0.7"), Some(21));
        assert_eq!(leading_major("beta"), None);
    }

    #[test]
    fn versions_keep_the_full_build() {
        assert_eq!(version_numbers("25.0.5.1-1"), Some(vec![25, 0, 5, 1]));
        assert_eq!(version_numbers("25.0.1"), Some(vec![25, 0, 1]));
        assert_eq!(version_numbers("16.0.1.9.1_3"), Some(vec![16, 0, 1, 9]));
        assert_eq!(version_numbers("8u74-cacert462b08"), Some(vec![8]));
        assert_eq!(version_numbers("beta"), None);
    }

    #[test]
    fn paths_stay_inside_the_install_root() {
        let base = Path::new("jre.bundle/Contents/Home/legal/java.compiler");
        assert_eq!(
            contained(base, Path::new("../java.base/LICENSE")),
            Some(PathBuf::from(
                "jre.bundle/Contents/Home/legal/java.base/LICENSE"
            ))
        );
        assert_eq!(contained(Path::new(""), Path::new("../escape")), None);
        assert_eq!(contained(Path::new("a"), Path::new("../../escape")), None);
        assert_eq!(contained(Path::new(""), Path::new("/etc/passwd")), None);
    }
}
