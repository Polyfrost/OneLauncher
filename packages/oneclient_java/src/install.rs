use std::path::{Path, PathBuf};

use crate::data::{JavaPackage, PackageArchive, java_executable_relative_path};
use crate::error::JavaResult;
use oneclient_common::paths;
use oneclient_events::EventBus;
use oneclient_events::{GroupedProgressSession, TaskCategory, TaskPhase};
use oneclient_net::RequestClient;
use oneclient_net::ResponseNotifyOptions;

#[tracing::instrument(level = "debug", skip(net, events, progress))]
pub async fn install_package(
    package: &JavaPackage,
    net: &RequestClient,
    events: &EventBus,
    progress: Option<&GroupedProgressSession>,
) -> JavaResult<PathBuf> {
    static INSTALLS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _installing = INSTALLS.lock().await;

    let java_dir = paths::java_dir()?;
    polyio::create_dir_all(&java_dir).await?;

    let archive_path = java_dir.join(polyio::sanitize_path(&package.name));

    let major = package.java_version.first().copied().unwrap_or(0);

    // 0 means unknown the real total comes from Content-Length once headers land
    let expected_size = package.size.unwrap_or(0);
    let child = progress.map(|session| {
        session.child(
            format!("{} {}", package.vendor, major),
            expected_size,
            TaskCategory::Java,
        )
    });

    let notify = match &child {
        Some(child) => ResponseNotifyOptions::grouped(child.clone()),
        None => {
            ResponseNotifyOptions::standalone(format!("Installing {} {}", package.vendor, major))
                .done_label(format!("Installed {} {}", package.vendor, major))
        }
    };

    if package.checksum.is_none() {
        tracing::warn!(
            vendor = %package.vendor,
            major,
            "vendor published no usable checksum; installing runtime unverified"
        );
    }

    oneclient_net::download_verified(
        net,
        events,
        &package.download_url,
        &archive_path,
        package.checksum.as_ref(),
        expected_size,
        Some(notify),
    )
    .await?;

    let extract_root = java_dir.join(stem_without_archive(&package.name));

    if let Some(child) = &child {
        child.set_phase(TaskPhase::Extracting);
    }
    //events.notify("Extracting package...").body(format!("{} {}", package.vendor, major)).send();

    let staging = java_dir.join(format!(
        "{}.extracting",
        stem_without_archive(&package.name)
    ));
    let _ = polyio::remove_dir_all(&staging).await;

    let mut renamed = false;
    let installed = async {
        match package.archive {
            PackageArchive::Zip => polyio::extract_zip(&archive_path, &staging).await?,
            PackageArchive::TarGz => polyio::extract_tar_gz(&archive_path, &staging).await?,
        }

        {
            let staging = staging.clone();
            tokio::task::spawn_blocking(move || sync_tree(&staging))
                .await
                .map_err(|err| polyio::IOError::from(std::io::Error::other(err)))?;
        }

        if polyio::try_exists(&extract_root).await.unwrap_or(false) {
            polyio::remove_dir_all(&extract_root).await?;
        }
        polyio::rename(&staging, &extract_root).await?;
        renamed = true;

        // Walks the extract root and stats candidates, so it stays off the caller's
        // executor for the same reason the extraction above does
        let executable = {
            let extract_root = extract_root.clone();
            let package = package.clone();
            tokio::task::spawn_blocking(move || {
                resolve_installed_executable(&extract_root, &package)
            })
            .await
            .map_err(|err| polyio::IOError::from(std::io::Error::other(err)))?
        };

        Ok::<_, crate::error::JavaError>(executable)
    }
    .await;

    if installed.is_err() {
        let _ = polyio::remove_dir_all(&staging).await;
        if renamed {
            let _ = polyio::remove_dir_all(&extract_root).await;
        }
    }
    let _ = polyio::remove_file(&archive_path).await;
    let executable = installed?;

    tracing::info!(vendor = %package.vendor, major, "installed Java runtime");

    Ok(executable)
}

/// The directory this crate extracted for `executable`, or `None` when the
/// runtime sits outside the launcher's java dir which is where a folder the
/// user added themselves points
#[tracing::instrument(level = "debug")]
fn managed_install_root(executable: &Path) -> JavaResult<Option<PathBuf>> {
    let java_dir = paths::java_dir()?;

    let Ok(root) = polyio::canonicalize(&java_dir) else {
        return Ok(None);
    };

    // Refuses to resolve once the executable is gone which is the safe answer
    // there is no way left to prove what the path pointed at
    let canon = match polyio::ensure_under(executable, [&root]) {
        Ok(Some(canon)) => canon,
        Ok(None) => return Ok(None),
        Err(err) => {
            tracing::debug!("could not resolve the java runtime path: {err}");
            return Ok(None);
        }
    };

    let Ok(relative) = canon.strip_prefix(&root) else {
        return Ok(None);
    };

    match relative.components().next() {
        Some(std::path::Component::Normal(name)) => Ok(Some(root.join(name))),
        _ => Ok(None),
    }
}

/// Whether [`remove_installed_package`] would take this runtime's files with
/// it so the UI can say up front what removing it costs
#[must_use]
pub fn is_launcher_managed(executable: &Path) -> bool {
    managed_install_root(executable).is_ok_and(|root| root.is_some())
}

/// The first file Java cannot start without that is gone from an install made
/// by the launcher, found without running it since on Windows a missing DLL
/// opens a system error window
///
/// Runtimes the user added are left out, theirs can be a shim with nothing
/// next to it
#[must_use]
pub(crate) fn missing_runtime_file(executable: &Path, major: u32) -> Option<PathBuf> {
    if !is_launcher_managed(executable) {
        return None;
    }
    let home = executable.parent().and_then(Path::parent)?;

    runtime_files(home, major)
        .into_iter()
        .find(|path| !path.is_file())
}

/// Only files every vendor ships at the same place, anything else would make
/// the launcher download a healthy runtime over and over
fn runtime_files(home: &Path, major: u32) -> Vec<PathBuf> {
    // A Java 8 kit keeps its runtime in a nested `jre`
    let nested = home.join("jre");
    let jre = if major < 9 && nested.is_dir() {
        nested
    } else {
        home.to_path_buf()
    };

    let mut files = Vec::new();
    if cfg!(windows) {
        files.push(home.join("bin").join("jli.dll"));
        files.push(jre.join("bin").join("java.dll"));
    }
    if major < 9 {
        files.push(jre.join("lib").join("rt.jar"));
        return files;
    }

    files.push(home.join("lib").join("modules"));
    files.push(home.join("lib").join("jvm.cfg"));
    files.push(if cfg!(windows) {
        home.join("bin").join("server").join("jvm.dll")
    } else if cfg!(target_os = "macos") {
        home.join("lib").join("server").join("libjvm.dylib")
    } else {
        home.join("lib").join("server").join("libjvm.so")
    });
    if major >= 17 && !cfg!(windows) {
        files.push(home.join("lib").join(if cfg!(target_os = "macos") {
            "libjli.dylib"
        } else {
            "libjli.so"
        }));
    }
    files
}

#[must_use]
pub(crate) fn installed_vendor(executable: &Path) -> Option<crate::vendors::JavaVendor> {
    let root = managed_install_root(executable).ok()??;
    let name = root.file_name()?.to_str()?;
    if name.starts_with(crate::vendors::MOJANG_INSTALL_PREFIX) {
        Some(crate::vendors::JavaVendor::Mojang)
    } else if name.starts_with(crate::vendors::GRAALVM_INSTALL_PREFIX) {
        Some(crate::vendors::JavaVendor::GraalVm)
    } else {
        None
    }
}

#[cfg(unix)]
pub(crate) fn restore_executable_bits(executable: &Path) {
    use std::os::unix::fs::PermissionsExt;

    let Ok(executable) = polyio::canonicalize(executable) else {
        return;
    };
    if !is_launcher_managed(&executable) {
        return;
    }
    let Some(home) = executable.parent().and_then(Path::parent) else {
        return;
    };
    let jre = home.join("jre");

    let entries = |dir: PathBuf| {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
    };
    let tools = entries(home.join("bin")).chain(entries(jre.join("bin")));
    let helpers = ["jspawnhelper", "jexec"].map(|name| home.join("lib").join(name));
    let jre_helpers = std::iter::once(jre.join("lib"))
        .chain(entries(jre.join("lib")))
        .map(|dir| dir.join("jspawnhelper"));

    for path in tools.chain(helpers).chain(jre_helpers) {
        let Ok(metadata) = std::fs::metadata(&path) else {
            continue;
        };
        let mode = metadata.permissions().mode();
        if !metadata.is_file() || mode & 0o111 != 0 {
            continue;
        }

        match std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode | 0o111)) {
            Ok(()) => tracing::info!(path = %path.display(), "restored missing executable bit"),
            Err(err) => {
                tracing::warn!(path = %path.display(), "could not restore executable bit: {err}");
            }
        }
    }
}

/// Only ever touches OneClient's own java dir a runtime the user added from
/// their own folder is left on disk untouched
#[tracing::instrument(level = "debug")]
pub async fn remove_installed_package(executable: &Path) -> JavaResult<bool> {
    let Some(install_root) = managed_install_root(executable)? else {
        tracing::debug!("java runtime is not launcher-managed leaving its files alone");
        return Ok(false);
    };

    polyio::remove_dir_all(&install_root).await?;

    tracing::info!(path = %install_root.display(), "removed installed Java runtime files");
    Ok(true)
}

#[tracing::instrument(level = "debug")]
pub(crate) fn resolve_installed_executable(extract_root: &Path, package: &JavaPackage) -> PathBuf {
    let mut base_path = extract_root.to_path_buf();

    if let Ok(entries) = std::fs::read_dir(extract_root) {
        let valid_dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
            .map(|e| e.path())
            .collect();

        if valid_dirs.len() == 1 {
            base_path = valid_dirs[0].clone();
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = package;
        let subfolder_exec = base_path.join(java_executable_relative_path());
        if subfolder_exec.exists() {
            subfolder_exec
        } else {
            extract_root.join(java_executable_relative_path())
        }
    }

    #[cfg(target_os = "macos")]
    {
        use crate::vendors::JavaVendor;

        if !base_path.join("Contents").join("Home").exists()
            && let Ok(entries) = std::fs::read_dir(&base_path)
            && let Some(dir) = entries.flatten().find(|entry| {
                let file_name = entry.file_name();
                let name = file_name.to_string_lossy();
                (name.ends_with(".jre") || name.ends_with(".jdk") || name.contains("zulu"))
                    && entry.path().join("Contents").join("Home").exists()
            })
        {
            base_path = dir.path();
        }

        if package.vendor == JavaVendor::Zulu
            && let Some(major) = package.java_version.first()
        {
            let zulu_bundle = base_path.join(format!("zulu-{major}.jre"));
            if zulu_bundle.join("Contents").join("Home").exists() {
                base_path = zulu_bundle;
            }
        }

        base_path.join(java_executable_relative_path())
    }
}

fn sync_tree(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => sync_tree(&path),
            Ok(kind) if kind.is_file() => {
                if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&path) {
                    let _ = file.sync_all();
                }
            }
            _ => {}
        }
    }
}

fn stem_without_archive(name: &str) -> String {
    let path = std::path::Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);

    if stem.ends_with(".tar") {
        std::path::Path::new(stem)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(String::from)
            .unwrap_or_else(|| stem.to_string())
    } else {
        stem.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// Keeps the whole suite inside a temp tree the override is a `OnceLock` so
    /// the first caller wins and every case works under one java dir
    fn java_dir() -> PathBuf {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            paths::set_launcher_dir(
                std::env::temp_dir().join(format!("oneclient-java-test-{}", std::process::id())),
            );
        });

        let dir = paths::java_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn install_runtime(root: &Path) -> (PathBuf, PathBuf) {
        static N: AtomicU32 = AtomicU32::new(0);
        let install = root.join(format!("zulu21-{}", N.fetch_add(1, Ordering::Relaxed)));
        let bin = install.join("zulu21.0.12").join("bin");
        std::fs::create_dir_all(&bin).unwrap();

        let executable = bin.join("java");
        std::fs::write(&executable, b"").unwrap();
        (install, executable)
    }

    #[tokio::test]
    async fn a_corrupt_download_keeps_the_existing_install() {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let java_dir = java_dir();
        let existing = java_dir.join("zulu21-corrupt");
        std::fs::create_dir_all(&existing).unwrap();
        std::fs::write(existing.join("marker"), b"").unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let mut reader = BufReader::new(socket);
                let mut line = String::new();
                while reader.read_line(&mut line).await.unwrap_or(0) > 2 {
                    line.clear();
                }
                let body = b"not a zip";
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let mut socket = reader.into_inner();
                let _ = socket.write_all(head.as_bytes()).await;
                let _ = socket.write_all(body).await;
            }
        });

        let package = JavaPackage {
            download_url: format!("http://{addr}/zulu21-corrupt.zip"),
            name: "zulu21-corrupt.zip".to_string(),
            java_version: vec![21],
            vendor: crate::vendors::JavaVendor::Zulu,
            archive: PackageArchive::Zip,
            checksum: None,
            size: None,
        };
        let net = RequestClient::new(oneclient_net::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);

        let result = install_package(&package, &net, &events, None).await;

        assert!(result.is_err());
        assert!(existing.join("marker").exists());
        assert!(!java_dir.join("zulu21-corrupt.extracting").exists());
        assert!(!java_dir.join("zulu21-corrupt.zip").exists());
        std::fs::remove_dir_all(&existing).unwrap();
    }

    #[test]
    fn resolves_the_extracted_directory_not_the_executable_parent() {
        let java_dir = java_dir();
        let (install, executable) = install_runtime(&java_dir);

        let resolved = managed_install_root(&executable).unwrap().unwrap();

        assert_eq!(resolved, polyio::canonicalize(&install).unwrap());
    }

    #[tokio::test]
    async fn removing_a_managed_runtime_deletes_its_files() {
        let java_dir = java_dir();
        let (install, executable) = install_runtime(&java_dir);

        assert!(remove_installed_package(&executable).await.unwrap());

        assert!(!install.exists());
        assert!(java_dir.exists(), "the java dir itself must survive");
    }

    #[tokio::test]
    async fn a_runtime_outside_the_java_dir_keeps_its_files() {
        let java_dir = java_dir();
        let elsewhere = java_dir.parent().unwrap().join("user-picked-jdk");
        let (_, executable) = install_runtime(&elsewhere);

        assert_eq!(managed_install_root(&executable).unwrap(), None);
        assert!(!remove_installed_package(&executable).await.unwrap());
        assert!(
            executable.exists(),
            "a folder the user added is not ours to delete"
        );

        std::fs::remove_dir_all(&elsewhere).unwrap();
    }

    #[test]
    fn a_traversal_back_out_of_the_java_dir_is_not_managed() {
        let java_dir = java_dir();
        let elsewhere = java_dir.parent().unwrap().join("traversal-jdk");
        let (_, executable) = install_runtime(&elsewhere);

        let sneaky = java_dir
            .join("..")
            .join("traversal-jdk")
            .join(executable.strip_prefix(&elsewhere).unwrap());

        assert_eq!(managed_install_root(&sneaky).unwrap(), None);

        std::fs::remove_dir_all(&elsewhere).unwrap();
    }

    #[test]
    fn the_managed_flag_matches_what_removal_would_actually_delete() {
        let java_dir = java_dir();
        let (_, ours) = install_runtime(&java_dir);
        let elsewhere = java_dir.parent().unwrap().join("flagged-jdk");
        let (_, theirs) = install_runtime(&elsewhere);

        assert!(is_launcher_managed(&ours));
        assert!(!is_launcher_managed(&theirs));

        std::fs::remove_dir_all(&elsewhere).unwrap();
    }

    #[test]
    fn a_mojang_install_keeps_its_vendor_whatever_the_jvm_reports() {
        let java_dir = java_dir();
        let bin = java_dir
            .join("mojang-java-runtime-delta-21.0.7")
            .join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let mojang = bin.join("java");
        std::fs::write(&mojang, b"").unwrap();
        let (_, zulu) = install_runtime(&java_dir);

        assert_eq!(
            installed_vendor(&mojang),
            Some(crate::vendors::JavaVendor::Mojang)
        );
        assert_eq!(installed_vendor(&zulu), None);

        let bin = java_dir
            .join("graalvm-jdk-21_linux-x64_bin")
            .join("graalvm-jdk-21.0.12+8.1")
            .join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let graalvm = bin.join("java");
        std::fs::write(&graalvm, b"").unwrap();
        assert_eq!(
            installed_vendor(&graalvm),
            Some(crate::vendors::JavaVendor::GraalVm)
        );
    }

    /// Writes every file a healthy install of `major` has, returning its home
    fn healthy_runtime(root: &Path, major: u32) -> (PathBuf, PathBuf) {
        let (_, executable) = install_runtime(root);
        let home = executable.parent().unwrap().parent().unwrap().to_path_buf();
        if major < 9 {
            std::fs::create_dir_all(home.join("jre")).unwrap();
        }
        for file in runtime_files(&home, major) {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"").unwrap();
        }
        (home, executable)
    }

    #[test]
    fn each_file_java_needs_is_missed_when_it_is_deleted() {
        let java_dir = java_dir();
        for major in [8, 11, 25] {
            let (home, executable) = healthy_runtime(&java_dir, major);
            assert_eq!(missing_runtime_file(&executable, major), None);

            for file in runtime_files(&home, major) {
                std::fs::remove_file(&file).unwrap();
                assert_eq!(missing_runtime_file(&executable, major), Some(file.clone()));
                std::fs::write(&file, b"").unwrap();
            }
        }
    }

    #[test]
    fn a_runtime_the_user_added_is_not_judged_by_its_layout() {
        let java_dir = java_dir();
        let elsewhere = java_dir.parent().unwrap().join("shim-jdk");
        let (_, executable) = install_runtime(&elsewhere);

        assert_eq!(missing_runtime_file(&executable, 25), None);

        std::fs::remove_dir_all(&elsewhere).unwrap();
    }

    #[tokio::test]
    async fn an_incomplete_install_is_forgotten_and_a_healthy_one_kept() {
        use crate::store::JavaStore;

        let java_dir = java_dir();
        let (home, broken) = healthy_runtime(&java_dir, 25);
        let (_, healthy) = healthy_runtime(&java_dir, 25);
        std::fs::remove_file(runtime_files(&home, 25).remove(0)).unwrap();

        let store = crate::store::MemoryJavaStore::new();
        let record = async |executable: &Path| {
            let absolute_path = executable.to_string_lossy().into_owned();
            let runtime = crate::data::JavaRuntime {
                absolute_path: absolute_path.clone(),
                major: 25,
                version: "25.0.5".into(),
                vendor: crate::vendors::JavaVendor::Microsoft,
                os_arch: "x64".into(),
                is_jdk: true,
                probe_version: crate::service::PROBE_VERSION,
            };
            store.upsert(&runtime).await.unwrap();
            absolute_path
        };
        let broken = record(&broken).await;
        let healthy = record(&healthy).await;

        let net = RequestClient::new(oneclient_net::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let service = crate::JavaService::new(store.clone(), net, EventBus::new(tx));

        let pinned = service.runtime_for_profile(Some(&broken)).await.unwrap();
        assert_eq!(pinned, None);
        record(Path::new(&broken)).await;

        let listed: Vec<String> = service
            .list_runtimes()
            .await
            .unwrap()
            .into_iter()
            .map(|runtime| runtime.absolute_path)
            .collect();
        assert_eq!(listed, [healthy]);
        assert_eq!(store.list().await.unwrap().len(), 1);
    }

    #[test]
    fn the_java_dir_itself_is_never_managed() {
        let java_dir = java_dir();

        assert_eq!(managed_install_root(&java_dir).unwrap(), None);
    }
}
