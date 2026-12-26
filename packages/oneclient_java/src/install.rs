use std::path::{Path, PathBuf};

use crate::data::{JavaPackage, PackageArchive, java_executable_relative_path};
use crate::error::JavaResult;
use crate::vendors::JavaVendor;
use oneclient_common::paths;
use oneclient_events::EventBus;
use oneclient_events::{GroupedProgressSession, TaskCategory, TaskPhase};
use oneclient_net::RequestClient;
use oneclient_net::ResponseNotifyOptions;

pub(crate) static INSTALLS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tracing::instrument(level = "debug", skip(net, events, progress))]
pub async fn install_package(
    package: &JavaPackage,
    net: &RequestClient,
    events: &EventBus,
    progress: Option<&GroupedProgressSession>,
) -> JavaResult<PathBuf> {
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

        swap_in(&staging, &extract_root).await?;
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

/// Lists the files an install needs to run, relative to its root
const FILE_LIST: &str = "installed-files.txt";

/// Present in every JDK and JRE from 8 on
const CORE_LIBRARIES: [&str; 8] = [
    "jvm",
    "java",
    "verify",
    "net",
    "nio",
    "zip",
    "awt",
    "fontmanager",
];

/// Folders inside `lib` that Java 8 sorts its files into
const ARCH_DIRS: [&str; 5] = ["amd64", "i386", "aarch64", "arm", "aarch32"];

fn write_file_list(root: &Path) -> std::io::Result<()> {
    let mut list = String::new();
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            let kind = entry.file_type()?;
            if kind.is_dir() {
                dirs.push(path);
                continue;
            }
            let relative = path.strip_prefix(root).unwrap_or(&path);
            let needed = relative.components().any(|part| {
                ["bin", "lib", "conf"]
                    .iter()
                    .any(|dir| part.as_os_str() == *dir)
            }) && !relative.ends_with("src.zip");
            // An empty file can't be told apart from a damaged one later
            if kind.is_file() && needed && entry.metadata()?.len() > 0 {
                list.push_str(&relative.to_string_lossy());
                list.push('\n');
            }
        }
    }
    std::fs::write(root.join(FILE_LIST), list)
}

/// Damaged installs can hold a file's name with nothing in it
fn gone(file: &Path) -> bool {
    match std::fs::metadata(file) {
        Ok(found) => found.is_file() && found.len() == 0,
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
    }
}

/// A file the managed install behind `executable` came with and no longer has.
/// Installs without a file list are only checked for what every Java has
pub(crate) fn missing_installed_file(executable: &Path) -> Option<MissingJavaFile> {
    let root = managed_install_root(executable).ok()??;
    if let Ok(list) = std::fs::read_to_string(root.join(FILE_LIST))
        && let Some(file) = list.lines().find(|file| gone(&root.join(file)))
    {
        let file = Path::new(root.file_name()?).join(file);
        return Some(MissingJavaFile::File(file));
    }

    let home = java_home(executable)?;
    let lib = home.join("lib");
    let mut files = vec![lib.join("tzdb.dat")];
    let mut libraries = CORE_LIBRARIES.to_vec();
    // Only Java 9 and later have these
    let conf = home.join("conf");
    let modules = lib.join("modules");
    if conf.is_dir() || modules.is_file() {
        files.push(conf.join("security").join("java.security"));
        files.push(modules);
        files.push(lib.join("jvm.cfg"));
        libraries.extend(["jli", "jimage"]);
        // Java 8 can come without it, and Linux builds can use the system's
        if !cfg!(target_os = "linux") {
            libraries.push("freetype");
        }
    } else {
        files.push(lib.join("rt.jar"));
        let mut arch_dirs = ARCH_DIRS.iter().map(|arch| lib.join(arch));
        files.extend(
            arch_dirs
                .find(|dir| dir.is_dir())
                .map(|dir| dir.join("jvm.cfg")),
        );
    }
    if let Some(file) = files.iter().find(|file| gone(file)) {
        let file = file.strip_prefix(root.parent()?).ok()?;
        return Some(MissingJavaFile::File(file.to_path_buf()));
    }
    libraries
        .into_iter()
        .map(|name| MissingJavaFile::Library(name.to_string()))
        .find(|library| library.candidates(executable).iter().all(|file| gone(file)))
}

pub(crate) static SWAP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Moves a finished install over `root`, which keeps its old files when that fails
pub(crate) async fn swap_in(staging: &Path, root: &Path) -> JavaResult<()> {
    let listed = staging.to_path_buf();
    tokio::task::spawn_blocking(move || write_file_list(&listed))
        .await
        .map_err(|err| polyio::IOError::from(std::io::Error::other(err)))?
        .map_err(polyio::IOError::from)?;

    let mut old = root.as_os_str().to_owned();
    old.push(".old");
    let old = PathBuf::from(old);
    let _ = polyio::remove_dir_all(&old).await;

    let swapping = SWAP.lock().await;
    let replaces = polyio::try_exists(root).await.unwrap_or(false);
    if replaces {
        polyio::rename(root, &old).await?;
    }
    if let Err(err) = polyio::rename(staging, root).await {
        if replaces {
            polyio::rename(&old, root).await?;
        }
        return Err(err.into());
    }
    drop(swapping);
    if replaces && let Err(err) = polyio::remove_dir_all(&old).await {
        tracing::warn!(path = %old.display(), "could not remove a replaced Java install: {err}");
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MissingJavaFile {
    Library(String),
    File(PathBuf),
}

impl MissingJavaFile {
    #[must_use]
    pub fn name(&self) -> String {
        match self {
            Self::Library(name) => name.clone(),
            Self::File(path) => path.file_name().map_or_else(
                || path.display().to_string(),
                |name| name.to_string_lossy().into_owned(),
            ),
        }
    }

    pub(crate) fn moved_to(&self, damaged: &Path, fresh: &Path) -> Self {
        let Self::File(path) = self else {
            return self.clone();
        };
        let moved = || {
            let root = managed_install_root(damaged).ok()??;
            let file = resolve_under(&paths::java_dir().ok()?.join(path), &root)?;
            let relative = file.strip_prefix(java_home(damaged)?).ok()?.to_path_buf();
            Some(java_home(fresh)?.join(relative))
        };
        moved().map_or_else(|| self.clone(), Self::File)
    }

    fn candidates(&self, executable: &Path) -> Vec<PathBuf> {
        match self {
            Self::Library(name) => {
                let file = library_file_name(name);
                bundled_library_dirs(executable)
                    .iter()
                    .flat_map(|dir| {
                        // The JVM itself sits one folder deeper
                        [
                            dir.join(&file),
                            dir.join("server").join(&file),
                            dir.join("client").join(&file),
                        ]
                    })
                    .collect()
            }
            Self::File(path) => paths::java_dir()
                .map(|dir| vec![dir.join(path)])
                .unwrap_or_default(),
        }
    }
}

#[must_use]
pub(crate) fn damaged_install_root(
    executable: &Path,
    missing: &MissingJavaFile,
) -> Option<PathBuf> {
    let root = managed_install_root(executable).ok()??;

    let files: Vec<PathBuf> = missing
        .candidates(executable)
        .iter()
        .filter_map(|file| resolve_under(file, &root))
        .collect();
    let all_missing = files.iter().all(|file| gone(file));
    (!files.is_empty() && all_missing).then_some(root)
}

fn java_home(executable: &Path) -> Option<PathBuf> {
    let executable = polyio::canonicalize(executable).ok()?;
    let home = executable.parent()?.parent()?;
    let jre = home.join("jre");
    Some(if jre.is_dir() {
        jre
    } else {
        home.to_path_buf()
    })
}

fn bundled_library_dirs(executable: &Path) -> Vec<PathBuf> {
    let Some(home) = java_home(executable) else {
        return Vec::new();
    };
    if cfg!(windows) {
        return vec![home.join("bin")];
    }
    let lib = home.join("lib");
    // Java 13 and older keep the launcher library in its own folder
    if cfg!(target_os = "macos") {
        return vec![lib.join("jli"), lib];
    }
    let mut dirs: Vec<PathBuf> = ARCH_DIRS.iter().map(|arch| lib.join(arch)).collect();
    dirs.extend([lib.join("jli"), lib]);
    dirs
}

fn resolve_under(path: &Path, root: &Path) -> Option<PathBuf> {
    let mut rest = Vec::new();
    let mut ancestor = path;
    while !matches!(ancestor.try_exists(), Ok(true)) {
        match ancestor.components().next_back()? {
            std::path::Component::Normal(name) => rest.push(name.to_os_string()),
            _ => return None,
        }
        ancestor = ancestor.parent()?;
    }

    let mut resolved = polyio::ensure_under(ancestor, [root]).ok()??;
    resolved.extend(rest.iter().rev());
    Some(resolved)
}

fn library_file_name(library: &str) -> String {
    if cfg!(windows) {
        format!("{library}.dll")
    } else if cfg!(target_os = "macos") {
        format!("lib{library}.dylib")
    } else {
        format!("lib{library}.so")
    }
}

/// The directory this crate extracted for `executable`, or `None` when the
/// runtime sits outside the launcher's java dir which is where a folder the
/// user added themselves points
#[tracing::instrument(level = "debug")]
pub(crate) fn managed_install_root(executable: &Path) -> JavaResult<Option<PathBuf>> {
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

    fn missing_library(name: &str) -> MissingJavaFile {
        MissingJavaFile::Library(name.to_string())
    }

    fn library_dir(executable: &Path) -> PathBuf {
        let dir = bundled_library_dirs(executable).pop().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_missing_file_inside_a_managed_install_names_its_root() {
        let java_dir = java_dir();
        let (install, executable) = install_runtime(&java_dir);
        let lib = install.join("zulu21.0.12").join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let tzdb = lib.join("tzdb.dat");
        let missing = MissingJavaFile::File(tzdb.strip_prefix(&java_dir).unwrap().to_path_buf());
        let root = polyio::canonicalize(&install).unwrap();

        assert_eq!(missing.name(), "tzdb.dat");
        assert_eq!(
            damaged_install_root(&executable, &missing),
            Some(root.clone())
        );

        std::fs::write(&tzdb, b"").unwrap();
        assert_eq!(
            damaged_install_root(&executable, &missing),
            Some(root.clone()),
            "the file is there but empty"
        );

        std::fs::write(&tzdb, b"x").unwrap();
        assert_eq!(
            damaged_install_root(&executable, &missing),
            None,
            "the file is there"
        );

        std::fs::remove_dir_all(&lib).unwrap();
        assert_eq!(
            damaged_install_root(&executable, &missing),
            Some(root.clone()),
            "the whole lib folder is gone"
        );

        let escaped = MissingJavaFile::File(
            Path::new(install.file_name().unwrap())
                .join("..")
                .join("tzdb.dat"),
        );
        assert_eq!(damaged_install_root(&executable, &escaped), None);
        let other = MissingJavaFile::File(PathBuf::from("another-jdk/lib/tzdb.dat"));
        assert_eq!(damaged_install_root(&executable, &other), None);

        let shouted = PathBuf::from(
            install
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_uppercase(),
        );
        if java_dir.join(&shouted).try_exists().unwrap_or(false) {
            let missing =
                MissingJavaFile::File(shouted.join("zulu21.0.12").join("lib").join("tzdb.dat"));
            assert_eq!(
                damaged_install_root(&executable, &missing),
                Some(root),
                "case-insensitive file systems match any spelling"
            );
        }
    }

    #[test]
    fn a_library_is_looked_up_in_the_launched_runtime() {
        let java_dir = java_dir();
        let libraries = if cfg!(windows) {
            "bin"
        } else if cfg!(target_os = "macos") {
            "lib"
        } else {
            "lib/amd64"
        };
        let missing = MissingJavaFile::Library("awt".to_string());

        for nested_jre in [false, true] {
            let (install, executable) = install_runtime(&java_dir);
            let home = install.join("zulu21.0.12");
            let runtime = if nested_jre { home.join("jre") } else { home };
            let dir = runtime.join(libraries);
            std::fs::create_dir_all(&dir).unwrap();
            let root = polyio::canonicalize(&install).unwrap();

            assert_eq!(damaged_install_root(&executable, &missing), Some(root));
            library(&dir, "awt");
            assert_eq!(damaged_install_root(&executable, &missing), None);
        }

        let elsewhere = java_dir.parent().unwrap().join("user-java-8");
        let (_, executable) = install_runtime(&elsewhere);
        assert_eq!(damaged_install_root(&executable, &missing), None);
        std::fs::remove_dir_all(&elsewhere).unwrap();
    }

    fn library(bin: &Path, name: &str) -> PathBuf {
        let file = bin.join(library_file_name(name));
        std::fs::write(&file, b"x").unwrap();
        file
    }

    async fn service_with(
        runtime: &crate::data::JavaRuntime,
    ) -> (
        crate::JavaService,
        std::sync::Arc<crate::store::MemoryJavaStore>,
    ) {
        let store = crate::store::MemoryJavaStore::new();
        crate::store::JavaStore::upsert(&*store, runtime)
            .await
            .unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let service = crate::JavaService::new(
            store.clone(),
            oneclient_net::RequestClient::new(oneclient_net::NetConfig::default()).unwrap(),
            oneclient_events::EventBus::new(tx),
        );
        (service, store)
    }

    fn runtime_at(
        executable: &Path,
        vendor: crate::vendors::JavaVendor,
    ) -> crate::data::JavaRuntime {
        crate::data::JavaRuntime {
            absolute_path: executable.to_string_lossy().into_owned(),
            major: 25,
            version: "25.0.5".into(),
            vendor,
            os_arch: "x64".into(),
            is_jdk: true,
            probe_version: crate::service::PROBE_VERSION,
        }
    }

    #[tokio::test]
    async fn a_failed_repair_keeps_the_runtime_and_its_files() {
        let java_dir = java_dir();
        let (install, executable) = install_runtime(&java_dir);
        library(&library_dir(&executable), "net");
        let runtime = runtime_at(
            &executable,
            crate::vendors::JavaVendor::Other("offline".into()),
        );
        let (service, store) = service_with(&runtime).await;
        let path = runtime.absolute_path.as_str();

        let present = service
            .repair_damaged(path, &missing_library("net"))
            .await
            .unwrap();
        assert_eq!(present, None, "the library is there, nothing is wrong");

        assert!(
            service
                .repair_damaged(path, &missing_library("awt"))
                .await
                .is_err(),
            "no package can be fetched for this vendor"
        );
        assert!(install.exists());
        assert!(executable.exists());
        assert_eq!(
            crate::store::JavaStore::list(&*store).await.unwrap(),
            vec![runtime]
        );
    }

    #[tokio::test]
    async fn a_runtime_repaired_once_is_not_downloaded_again() {
        let java_dir = java_dir();
        let (install, executable) = install_runtime(&java_dir);
        let runtime = runtime_at(
            &executable,
            crate::vendors::JavaVendor::Other("offline".into()),
        );
        let (service, store) = service_with(&runtime).await;
        service.mark_repaired(&runtime.absolute_path, "awt");

        let result = service
            .repair_damaged(&runtime.absolute_path, &missing_library("awt"))
            .await;

        assert!(matches!(result, Err(crate::JavaError::StillDamaged { .. })));
        assert!(install.exists());
        assert_eq!(
            crate::store::JavaStore::list(&*store).await.unwrap().len(),
            1
        );

        service.allow_repair(&runtime.absolute_path);
        let result = service
            .repair_damaged(&runtime.absolute_path, &missing_library("awt"))
            .await;
        assert!(matches!(
            result,
            Err(crate::JavaError::PackageNotFound { .. })
        ));
    }

    #[tokio::test]
    async fn a_user_runtime_missing_a_library_keeps_its_files() {
        let java_dir = java_dir();
        let elsewhere = java_dir.parent().unwrap().join("user-damaged-jdk");
        let (_, executable) = install_runtime(&elsewhere);

        assert_eq!(
            damaged_install_root(&executable, &missing_library("awt")),
            None
        );
        assert_eq!(
            damaged_install_root(
                &executable,
                &MissingJavaFile::File(PathBuf::from("user-damaged-jdk/lib/tzdb.dat"))
            ),
            None
        );
        assert!(executable.exists());

        std::fs::remove_dir_all(&elsewhere).unwrap();
    }

    #[test]
    fn a_replacement_is_checked_for_the_same_file() {
        let java_dir = java_dir();
        let (damaged_install, damaged) = install_runtime(&java_dir);
        let install = java_dir.join("zulu21-replacement");
        let bin = install.join("zulu21.0.13").join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let fresh = bin.join("java");
        std::fs::write(&fresh, b"").unwrap();

        let missing = MissingJavaFile::File(
            Path::new(damaged_install.file_name().unwrap()).join("zulu21.0.12/lib/tzdb.dat"),
        );
        let moved = missing.moved_to(&damaged, &fresh);
        assert!(damaged_install_root(&fresh, &moved).is_some());

        let lib = install.join("zulu21.0.13").join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(lib.join("tzdb.dat"), b"x").unwrap();
        assert_eq!(damaged_install_root(&fresh, &moved), None);
        assert!(damaged_install_root(&damaged, &missing).is_some());

        let nested = install.join("zulu21.0.13").join("jre").join("lib");
        std::fs::create_dir_all(&nested).unwrap();
        let moved = missing.moved_to(&damaged, &fresh);
        assert!(damaged_install_root(&fresh, &moved).is_some());
        std::fs::write(nested.join("tzdb.dat"), b"x").unwrap();
        assert_eq!(
            damaged_install_root(&fresh, &moved),
            None,
            "a JDK 8 replacing a JRE 8 keeps its runtime in jre"
        );
    }

    #[tokio::test]
    async fn any_file_an_install_came_with_counts_as_missing() {
        let java_dir = java_dir();
        let (staging, executable) = install_runtime(&java_dir);
        let name = staging.file_name().unwrap().to_str().unwrap().to_string();
        let root = java_dir.join(format!("{name}-listed"));
        let executable = root.join(executable.strip_prefix(&staging).unwrap());
        let home = Path::new("zulu21.0.12");
        for (dir, file) in [
            ("lib", "jvm.cfg"),
            ("lib", "tzdb.dat"),
            ("lib", "rt.jar"),
            ("lib", "src.zip"),
            ("legal", "LICENSE"),
        ] {
            std::fs::create_dir_all(staging.join(home).join(dir)).unwrap();
            std::fs::write(staging.join(home).join(dir).join(file), b"x").unwrap();
        }
        std::fs::write(staging.join(home).join("lib").join("empty"), b"").unwrap();
        let dir = library_dir(&staging.join(home).join("bin").join("java"));
        for name in CORE_LIBRARIES {
            library(&dir, name);
        }
        swap_in(&staging, &root).await.unwrap();

        assert_eq!(missing_installed_file(&executable), None);
        std::fs::remove_file(root.join(home).join("legal").join("LICENSE")).unwrap();
        std::fs::remove_file(root.join(home).join("lib").join("src.zip")).unwrap();
        assert_eq!(missing_installed_file(&executable), None);

        std::fs::remove_file(root.join(home).join("lib").join("jvm.cfg")).unwrap();
        let missing = missing_installed_file(&executable).unwrap();
        assert_eq!(missing.name(), "jvm.cfg");
        assert!(damaged_install_root(&executable, &missing).is_some());
    }

    #[test]
    fn an_install_without_a_file_list_is_checked_for_core_files() {
        let java_dir = java_dir();
        let (_, executable) = install_runtime(&java_dir);
        let home_lib = java_home(&executable).unwrap().join("lib");
        std::fs::create_dir_all(&home_lib).unwrap();
        let missing = missing_installed_file(&executable).unwrap();
        assert_eq!(missing.name(), "tzdb.dat");
        assert!(damaged_install_root(&executable, &missing).is_some());

        std::fs::write(home_lib.join("tzdb.dat"), b"x").unwrap();
        std::fs::write(home_lib.join("rt.jar"), b"x").unwrap();
        let dir = library_dir(&executable);
        for name in CORE_LIBRARIES {
            library(&dir, name);
        }
        assert_eq!(missing_installed_file(&executable), None);

        let jvm = library(&dir, "jvm");
        std::fs::create_dir_all(dir.join("server")).unwrap();
        let moved = dir.join("server").join(jvm.file_name().unwrap());
        std::fs::rename(&jvm, &moved).unwrap();
        assert_eq!(missing_installed_file(&executable), None);
        std::fs::remove_file(&moved).unwrap();
        assert_eq!(
            missing_installed_file(&executable),
            Some(missing_library("jvm"))
        );
        library(&dir, "jvm");

        std::fs::write(library(&dir, "nio"), b"").unwrap();
        assert_eq!(
            missing_installed_file(&executable),
            Some(missing_library("nio"))
        );
        library(&dir, "nio");

        let security = home_lib.parent().unwrap().join("conf").join("security");
        std::fs::create_dir_all(&security).unwrap();
        let missing = missing_installed_file(&executable).unwrap();
        assert_eq!(missing.name(), "java.security");
        std::fs::write(security.join("java.security"), b"x").unwrap();
        let missing = missing_installed_file(&executable).unwrap();
        assert_eq!(missing.name(), "modules");
        std::fs::write(home_lib.join("modules"), b"x").unwrap();
        let missing = missing_installed_file(&executable).unwrap();
        assert_eq!(missing.name(), "jvm.cfg");
        std::fs::write(home_lib.join("jvm.cfg"), b"x").unwrap();
        library(&dir, "jli");
        assert_eq!(
            missing_installed_file(&executable),
            Some(missing_library("jimage"))
        );
        library(&dir, "jimage");
        assert_eq!(
            missing_installed_file(&executable),
            (!cfg!(target_os = "linux")).then(|| missing_library("freetype"))
        );
        std::fs::remove_dir_all(home_lib.parent().unwrap().join("conf")).unwrap();
        let missing = missing_installed_file(&executable).unwrap();
        assert_eq!(missing.name(), "java.security");

        let elsewhere = java_dir.parent().unwrap().join("user-bare-jdk");
        let (_, executable) = install_runtime(&elsewhere);
        assert_eq!(missing_installed_file(&executable), None);
        std::fs::remove_dir_all(&elsewhere).unwrap();
    }

    #[tokio::test]
    async fn a_repaired_install_takes_the_place_of_the_damaged_one() {
        let java_dir = java_dir();
        let (root, _) = install_runtime(&java_dir);
        std::fs::write(root.join("damaged"), b"").unwrap();
        let (kept, _) = install_runtime(&java_dir);
        let name = root.file_name().unwrap().to_str().unwrap();
        let staging = java_dir.join(format!("{name}.extracting"));
        let old = java_dir.join(format!("{name}.old"));

        assert!(swap_in(&staging, &root).await.is_err());
        assert!(root.join("damaged").exists(), "nothing to swap in");

        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("fresh"), b"").unwrap();
        std::fs::create_dir_all(&old).unwrap();
        swap_in(&staging, &root).await.unwrap();

        assert!(root.join("fresh").exists());
        assert!(!root.join("damaged").exists());
        assert!(!staging.exists());
        assert!(!old.exists());
        assert!(kept.exists());
    }

    #[tokio::test]
    async fn only_a_replaced_install_in_another_folder_is_removed() {
        let java_dir = java_dir();
        let (damaged_root, damaged) = install_runtime(&java_dir);
        let (fresh_root, fresh) = install_runtime(&java_dir);
        let damaged = runtime_at(&damaged, JavaVendor::Zulu);
        let (service, store) = service_with(&damaged).await;

        let same_folder = damaged_root.join("zulu21.0.12").join("bin").join("javaw");
        std::fs::write(&same_folder, b"").unwrap();
        service
            .remove_replaced(&damaged.absolute_path, &same_folder.to_string_lossy())
            .await
            .unwrap();
        assert!(damaged_root.exists(), "the repaired files are in there");
        assert!(
            crate::store::JavaStore::list(&*store)
                .await
                .unwrap()
                .is_empty()
        );

        service
            .remove_replaced(&damaged.absolute_path, &fresh.to_string_lossy())
            .await
            .unwrap();
        assert!(!damaged_root.exists());
        assert!(fresh_root.exists());
    }

    #[test]
    fn the_java_dir_itself_is_never_managed() {
        let java_dir = java_dir();

        assert_eq!(managed_install_root(&java_dir).unwrap(), None);
    }
}
