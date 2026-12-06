use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use std::{
    fs::Metadata,
    path::{Path, PathBuf},
};

use async_tempfile::{TempDir, TempFile};
use serde::{Serialize, de::DeserializeOwned};

use crate::{IOError, PolyIOResult};

/// HTTP chunks already arrive at ~16 KiB
const MIN_WRITE_BUFFER: usize = 16 * 1024;
const MAX_WRITE_BUFFER: usize = 256 * 1024;
/// Used when the response has no length
const DEFAULT_WRITE_BUFFER: usize = 64 * 1024;

/// Sizing the buffer to the file is a memory-footprint choice not a throughput
/// one a fixed 256 KiB costs ~8 MiB across 32 concurrent small-asset downloads
fn write_buffer_size(size_hint: Option<u64>) -> usize {
    match size_hint {
        Some(0) | None => DEFAULT_WRITE_BUFFER,
        Some(size) => (size.min(MAX_WRITE_BUFFER as u64) as usize).max(MIN_WRITE_BUFFER),
    }
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn read_dir(path: impl AsRef<std::path::Path>) -> PolyIOResult<tokio::fs::ReadDir> {
    let path = path.as_ref();

    tokio::fs::read_dir(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn create_dir(path: impl AsRef<std::path::Path>) -> PolyIOResult<()> {
    let path = path.as_ref();
    if path.exists() {
        return Ok(());
    }

    tokio::fs::create_dir(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn create_dir_all(path: impl AsRef<std::path::Path>) -> PolyIOResult<()> {
    let path = path.as_ref();
    tokio::fs::create_dir_all(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn remove_dir_all(path: impl AsRef<std::path::Path>) -> PolyIOResult<()> {
    let path = path.as_ref();

    tokio::fs::remove_dir_all(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

/// Fails if the directory is non-empty making "remove if empty" atomic with no
/// read-then-delete window
#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn remove_dir(path: impl AsRef<std::path::Path>) -> PolyIOResult<()> {
    let path = path.as_ref();

    tokio::fs::remove_dir(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn try_exists(path: impl AsRef<std::path::Path>) -> PolyIOResult<bool> {
    let path = path.as_ref();

    tokio::fs::try_exists(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn read_gz(path: impl AsRef<std::path::Path>) -> PolyIOResult<Vec<u8>> {
    let mut f = tokio::fs::File::open(path).await?;
    let mut buf = vec![];
    tokio::io::AsyncReadExt::read_to_end(&mut f, &mut buf).await?;

    let mut decoder = async_compression::tokio::bufread::GzipDecoder::new(buf.as_slice());
    let mut dst = vec![];
    tokio::io::AsyncReadExt::read_to_end(&mut decoder, &mut dst).await?;

    Ok(dst)
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn read_to_string(path: impl AsRef<std::path::Path>) -> PolyIOResult<String> {
    let path = path.as_ref();

    tokio::fs::read_to_string(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn read(path: impl AsRef<std::path::Path>) -> PolyIOResult<Vec<u8>> {
    let path = path.as_ref();

    tokio::fs::read(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn read_json<T: DeserializeOwned>(path: impl AsRef<std::path::Path>) -> PolyIOResult<T> {
    serde_json::from_slice(&read(&path).await?).map_err(|err| IOError::JsonFileParseError {
        source: err,
        file: path.as_ref().to_path_buf(),
    })
}

#[tracing::instrument(
    level = "debug",
    skip(path, data),
    fields(path = %path.as_ref().display())
)]
pub async fn write(path: impl AsRef<std::path::Path>, data: impl AsRef<[u8]>) -> PolyIOResult<()> {
    let path = path.as_ref();

    tokio::fs::write(path, data)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

#[tracing::instrument(
    level = "debug",
    skip(path, f),
    fields(path = %path.as_ref().display())
)]
pub async fn write_buf<E, F, Fut>(path: impl AsRef<std::path::Path>, f: F) -> Result<(), E>
where
    E: From<IOError>,
    F: for<'a> FnOnce(&'a mut tokio::io::BufWriter<tokio::fs::File>) -> Fut,
    Fut: std::future::Future<Output = Result<(), E>>,
{
    let path = path.as_ref();
    let file = tokio::fs::File::create(path).await.map_err(IOError::from)?;
    let mut writer = tokio::io::BufWriter::new(file);

    let write_result = f(&mut writer).await;

    let flush_result = tokio::io::AsyncWriteExt::flush(&mut writer)
        .await
        .map_err(IOError::from);

    write_result?;
    flush_result?;

    Ok(())
}

/// Streams into a scratch sibling renamed over `path` on success so `path`
/// never holds a truncated file and an existing good file survives a failure
///
/// Unlike [`write_atomic`] this deliberately does not fsync too expensive
/// across thousands of asset downloads and nothing here must survive power loss
#[tracing::instrument(
    level = "debug",
    skip(path, stream),
    fields(path = %path.as_ref().display())
)]
pub async fn write_stream<S, E>(
    path: impl AsRef<std::path::Path>,
    mut stream: S,
    size_hint: Option<u64>,
) -> Result<(), E>
where
    S: futures_lite::Stream<Item = Result<bytes::Bytes, E>> + Unpin + Send,
    E: From<IOError>,
{
    let path = path.as_ref();
    let tmp = temp_sibling(path);

    let write = async {
        let file = tokio::fs::File::create(&tmp).await.map_err(IOError::from)?;
        let mut writer = tokio::io::BufWriter::with_capacity(write_buffer_size(size_hint), file);

        while let Some(chunk_result) = futures_lite::StreamExt::next(&mut stream).await {
            let chunk = chunk_result?;
            tokio::io::AsyncWriteExt::write_all(&mut writer, &chunk)
                .await
                .map_err(IOError::from)?;
        }

        tokio::io::AsyncWriteExt::flush(&mut writer)
            .await
            .map_err(IOError::from)?;

        Ok::<_, E>(())
    }
    .await;

    if let Err(err) = write {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }

    if let Err(err) = rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(E::from(err));
    }

    Ok(())
}

#[tracing::instrument(
    level = "debug",
    skip(path, data),
    fields(path = %path.as_ref().display())
)]
pub async fn write_json<T: Serialize>(
    path: impl AsRef<std::path::Path>,
    data: T,
) -> PolyIOResult<()> {
    write(
        &path,
        serde_json::to_vec(&data).map_err(|err| IOError::JsonFileParseError {
            source: err,
            file: path.as_ref().to_path_buf(),
        })?,
    )
    .await
}

/// Keeps two concurrent atomic writes to the same path off the same scratch file
static ATOMIC_WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Sibling rather than temp dir `rename` across mount points fails with
/// `EXDEV` and `/tmp` is often a separate tmpfs on Linux
#[must_use]
pub fn temp_sibling(path: &Path) -> PathBuf {
    let n = ATOMIC_WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let stem = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "tmp".to_string());

    let name = format!(".{stem}.{}.{n}.tmp", std::process::id());
    match path.parent() {
        Some(parent) => parent.join(name),
        None => PathBuf::from(name),
    }
}

/// Windows files inherit the private ACL of the user's own directory
pub fn set_owner_only(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

// Time for a file to be flagged as abandoned
const STALE_TEMP_AGE: Duration = Duration::from_secs(15 * 60);

fn temp_sibling_pid(name: &str) -> Option<u32> {
    let inner = name.strip_prefix('.')?.strip_suffix(".tmp")?;
    let (head, counter) = inner.rsplit_once('.')?;
    let (stem, pid) = head.rsplit_once('.')?;

    counter.parse::<u64>().ok()?;
    if stem.is_empty() {
        return None;
    }

    pid.parse().ok()
}

/// Returns the number of bytes reclaimed non-recursive and never an error for a
/// missing directory
#[tracing::instrument(
    level = "debug",
    skip(dir),
    fields(dir = %dir.as_ref().display())
)]
pub async fn sweep_temp_files(dir: impl AsRef<Path>) -> PolyIOResult<u64> {
    let dir = dir.as_ref();
    let path_err = |source| IOError::PathIOError {
        source,
        path: dir.to_string_lossy().to_string(),
    };

    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        // Nothing has ever been written here so there is nothing to sweep
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(err) => return Err(path_err(err)),
    };

    let current_pid = std::process::id();
    let mut files = 0usize;
    let mut bytes = 0u64;

    while let Some(entry) = entries.next_entry().await.map_err(path_err)? {
        let name = entry.file_name();
        let Some(pid) = name.to_str().and_then(temp_sibling_pid) else {
            continue;
        };

        if pid == current_pid {
            continue;
        }

        let Ok(metadata) = entry.metadata().await else {
            continue;
        };
        if !metadata.is_file() {
            continue;
        }

        let stale = metadata
            .modified()
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age >= STALE_TEMP_AGE);
        if !stale {
            continue;
        }

        let size = metadata.len();
        match tokio::fs::remove_file(entry.path()).await {
            Ok(()) => {
                files += 1;
                bytes += size;
            }
            // Another process may have just renamed it out from under us
            Err(err) => tracing::debug!(
                path = %entry.path().display(),
                "could not remove stale scratch file: {err}"
            ),
        }
    }

    if files > 0 {
        tracing::info!(files, bytes, dir = %dir.display(), "removed stale scratch files");
    }

    Ok(bytes)
}

#[tracing::instrument(
    level = "debug",
    skip(path, data),
    fields(path = %path.as_ref().display())
)]
pub async fn write_atomic(path: impl AsRef<Path>, data: impl AsRef<[u8]>) -> PolyIOResult<()> {
    write_atomic_inner(path.as_ref(), data.as_ref(), false).await
}

/// The scratch file is owner only before it holds any bytes
#[tracing::instrument(
    level = "debug",
    skip(path, data),
    fields(path = %path.as_ref().display())
)]
pub async fn write_json_atomic_private<T: Serialize>(
    path: impl AsRef<Path>,
    data: T,
) -> PolyIOResult<()> {
    let bytes = json_bytes(path.as_ref(), &data)?;
    write_atomic_inner(path.as_ref(), &bytes, true).await
}

async fn write_atomic_inner(path: &Path, data: &[u8], private: bool) -> PolyIOResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        create_dir_all(parent).await?;
    }

    let tmp = temp_sibling(path);
    let ctx = |e: std::io::Error| IOError::PathIOError {
        source: e,
        path: tmp.to_string_lossy().to_string(),
    };

    let write = async {
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        if private {
            options.mode(0o600);
        }
        let mut file = options.open(&tmp).await.map_err(ctx)?;
        if private {
            set_owner_only(&tmp).map_err(ctx)?;
        }
        tokio::io::AsyncWriteExt::write_all(&mut file, data)
            .await
            .map_err(ctx)?;
        file.sync_all().await.map_err(ctx)?;
        Ok::<_, IOError>(())
    }
    .await;

    if let Err(err) = write {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }

    if let Err(err) = rename(&tmp, path).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }

    Ok(())
}

#[tracing::instrument(
    level = "debug",
    skip(path, data),
    fields(path = %path.as_ref().display())
)]
pub async fn write_json_atomic<T: Serialize>(path: impl AsRef<Path>, data: T) -> PolyIOResult<()> {
    let bytes = json_bytes(path.as_ref(), &data)?;
    write_atomic(path, bytes).await
}

fn json_bytes<T: Serialize>(path: &Path, data: &T) -> PolyIOResult<Vec<u8>> {
    serde_json::to_vec(data).map_err(|err| IOError::JsonFileWrite {
        source: err,
        file: path.to_path_buf(),
    })
}

#[tracing::instrument(
    level = "debug",
    skip(path, roots),
    fields(path = %path.as_ref().display())
)]
pub fn ensure_under<R: AsRef<Path>>(
    path: impl AsRef<Path>,
    roots: impl IntoIterator<Item = R>,
) -> PolyIOResult<Option<PathBuf>> {
    let canon = crate::canonicalize(path)?;

    for root in roots {
        if let Ok(root) = crate::canonicalize(root)
            && canon.starts_with(&root)
        {
            return Ok(Some(canon));
        }
    }

    Ok(None)
}

#[tracing::instrument(level = "debug", skip(exclude_top))]
pub async fn copy_dir(src: &Path, dst: &Path, exclude_top: &[&str]) -> PolyIOResult<()> {
    copy_dir_inner(src, dst, exclude_top, false).await
}

#[derive(Debug, Default)]
pub struct MissingCopy {
    pub kept: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, String)>,
}

#[tracing::instrument(level = "debug", skip(exclude_top, merge_top))]
pub async fn copy_dir_missing(
    src: &Path,
    dst: &Path,
    exclude_top: &[&str],
    merge_top: &[&str],
) -> PolyIOResult<MissingCopy> {
    let named = |list: &[&str], name: &std::ffi::OsStr| {
        name.to_str()
            .is_some_and(|name| list.iter().any(|e| e.eq_ignore_ascii_case(name)))
    };

    create_dir_all(dst).await?;
    clear_staging(dst).await;
    for name in merge_top {
        clear_staging(&dst.join(name)).await;
    }
    let mut outcome = MissingCopy::default();
    let mut top = read_dir(src).await?;
    while let Some(entry) = top.next_entry().await? {
        let name = entry.file_name();
        if named(exclude_top, &name) {
            continue;
        }

        let target = dst.join(&name);
        let file_type = entry.file_type().await?;
        if is_absent(&target).await {
            outcome
                .place(&entry.path(), &target, file_type, PathBuf::from(&name))
                .await;
            continue;
        }
        let both_dirs = file_type.is_dir()
            && tokio::fs::metadata(&target)
                .await
                .is_ok_and(|meta| meta.is_dir());
        if !both_dirs || !named(merge_top, &name) {
            outcome.kept.push(PathBuf::from(&name));
            continue;
        }

        let mut children = match read_dir(entry.path()).await {
            Ok(children) => children,
            Err(err) => {
                outcome.failed.push((PathBuf::from(&name), err.to_string()));
                continue;
            }
        };
        while let Some(child) = children.next_entry().await? {
            let relative = PathBuf::from(&name).join(child.file_name());
            let child_target = target.join(child.file_name());
            if !is_absent(&child_target).await {
                outcome.kept.push(relative);
                continue;
            }
            match child.file_type().await {
                Ok(child_type) => {
                    outcome
                        .place(&child.path(), &child_target, child_type, relative)
                        .await
                }
                Err(err) => outcome.failed.push((relative, err.to_string())),
            }
        }
    }

    Ok(outcome)
}

impl MissingCopy {
    async fn place(
        &mut self,
        src: &Path,
        dst: &Path,
        file_type: std::fs::FileType,
        relative: PathBuf,
    ) {
        match copy_staged(src, dst, file_type).await {
            Ok(Placed::Copied) => {}
            Ok(Placed::AlreadyThere) => self.kept.push(relative),
            Err(err) => self.failed.push((relative, err.to_string())),
        }
    }
}

async fn clear_staging(dir: &Path) {
    let Ok(mut entries) = read_dir(dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(STAGING_PREFIX)
        {
            let path = entry.path();
            let _ = tokio::fs::remove_dir_all(&path).await;
            let _ = tokio::fs::remove_file(&path).await;
        }
    }
}

const STAGING_PREFIX: &str = ".oc-import-";

async fn is_absent(path: &Path) -> bool {
    matches!(
        tokio::fs::symlink_metadata(path).await,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound
    )
}

enum Placed {
    Copied,
    AlreadyThere,
}

async fn copy_staged(src: &Path, dst: &Path, file_type: std::fs::FileType) -> PolyIOResult<Placed> {
    if !file_type.is_dir() && !file_type.is_file() {
        return Err(std::io::Error::other("not a regular file or folder").into());
    }

    let mut staged_name = std::ffi::OsString::from(STAGING_PREFIX);
    staged_name.push(dst.file_name().unwrap_or_default());
    let staged = dst.with_file_name(staged_name);
    let clear = |path: PathBuf| async move {
        let _ = tokio::fs::remove_dir_all(&path).await;
        let _ = tokio::fs::remove_file(&path).await;
    };
    clear(staged.clone()).await;

    let copied = if file_type.is_dir() {
        match create_dir_all(&staged).await {
            Ok(()) => copy_dir(src, &staged, &[]).await,
            Err(err) => Err(err),
        }
    } else {
        copy(src, &staged).await.map(|_| ())
    };
    let placed = match copied {
        Ok(()) => rename_no_replace(&staged, dst).await,
        Err(err) => Err(err),
    };
    match placed {
        Ok(true) => Ok(Placed::Copied),
        Ok(false) => {
            clear(staged).await;
            Ok(Placed::AlreadyThere)
        }
        Err(err) => {
            clear(staged).await;
            Err(err)
        }
    }
}

pub async fn rename_no_replace(from: &Path, to: &Path) -> PolyIOResult<bool> {
    let (from, to) = (from.to_path_buf(), to.to_path_buf());
    let result = tokio::task::spawn_blocking({
        let (from, to) = (from.clone(), to.clone());
        move || rename_no_replace_blocking(&from, &to)
    })
    .await
    .map_err(std::io::Error::other)?;
    match result {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) if to.is_dir() && err.kind() == std::io::ErrorKind::DirectoryNotEmpty => Ok(false),
        Err(source) => Err(IOError::PathIOError {
            source,
            path: from.to_string_lossy().to_string(),
        }),
    }
}

#[cfg(target_os = "linux")]
fn rename_no_replace_blocking(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    let from_c = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to_c = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    let code = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from_c.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if code == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP) => rename_by_link(from, to),
        _ => Err(err),
    }
}

#[cfg(target_os = "macos")]
fn rename_no_replace_blocking(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    let from_c = std::ffi::CString::new(from.as_os_str().as_bytes())?;
    let to_c = std::ffi::CString::new(to.as_os_str().as_bytes())?;
    let code = unsafe { libc::renamex_np(from_c.as_ptr(), to_c.as_ptr(), libc::RENAME_EXCL) };
    if code == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        Some(libc::EINVAL | libc::ENOTSUP) => rename_by_link(from, to),
        _ => Err(err),
    }
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn rename_no_replace_blocking(from: &Path, to: &Path) -> std::io::Result<()> {
    rename_by_link(from, to)
}

#[cfg(unix)]
fn rename_by_link(from: &Path, to: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(from)?.is_dir() {
        std::fs::create_dir(to)?;
        return std::fs::rename(from, to).inspect_err(|_| {
            let _ = std::fs::remove_dir(to);
        });
    }
    std::fs::hard_link(from, to)?;
    std::fs::remove_file(from)
}

#[cfg(windows)]
fn rename_no_replace_blocking(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    let wide = |path: &Path| -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let (from_w, to_w) = (wide(from), wide(to));
    let moved = unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileExW(from_w.as_ptr(), to_w.as_ptr(), 0)
    };
    if moved != 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[tracing::instrument(level = "debug", skip(exclude_top))]
pub async fn copy_dir_replacing(
    src: &Path,
    dst: &Path,
    exclude_top: &[&str],
) -> PolyIOResult<()> {
    copy_dir_inner(src, dst, exclude_top, true).await
}

async fn copy_dir_inner(
    src: &Path,
    dst: &Path,
    exclude_top: &[&str],
    replace_read_only: bool,
) -> PolyIOResult<()> {
    let mut stack: Vec<(PathBuf, PathBuf, bool)> =
        vec![(src.to_path_buf(), dst.to_path_buf(), true)];

    while let Some((cur_src, cur_dst, is_top)) = stack.pop() {
        let mut entries = read_dir(&cur_src).await?;
        while let Some(entry) = entries.next_entry().await? {
            let name = entry.file_name();

            if is_top
                && let Some(name_str) = name.to_str()
                && exclude_top.iter().any(|e| e.eq_ignore_ascii_case(name_str))
            {
                continue;
            }

            let child_src = entry.path();
            let child_dst = cur_dst.join(&name);
            let file_type = entry.file_type().await?;

            if file_type.is_dir() {
                create_dir_all(&child_dst).await?;

                stack.push((child_src, child_dst, false));
            } else if file_type.is_file() {
                if let Some(parent) = child_dst.parent() {
                    create_dir_all(parent).await?;
                }

                if replace_read_only {
                    copy_replacing(&child_src, &child_dst).await?;
                } else {
                    copy(&child_src, &child_dst).await?;
                }
            }
        }
    }

    Ok(())
}

#[tracing::instrument(
    level = "debug",
    skip(from, to),
    fields(
        from = %from.as_ref().display(),
        to = %to.as_ref().display()
    )
)]
pub async fn copy_replacing(
    from: impl AsRef<std::path::Path>,
    to: impl AsRef<std::path::Path>,
) -> PolyIOResult<u64> {
    let from = from.as_ref();
    let to = to.as_ref();

    match copy(from, to).await {
        Err(IOError::PathIOError { source, .. })
            if source.kind() == std::io::ErrorKind::PermissionDenied && to.is_file() => {}
        Ok(written) => {
            make_writable(to).await;
            return Ok(written);
        }
        other => return other,
    }

    let mut tmp_name = to.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(".oc-replace");
    let tmp = to.with_file_name(tmp_name);
    remove_file(&tmp).await.ok();

    let written = match copy(from, &tmp).await {
        Ok(written) => written,
        Err(err) => {
            remove_file(&tmp).await.ok();
            return Err(err);
        }
    };

    #[cfg(windows)]
    if let Ok(meta) = tokio::fs::metadata(to).await {
        let mut perms = meta.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        tokio::fs::set_permissions(to, perms).await.ok();
    }

    if let Err(source) = tokio::fs::rename(&tmp, to).await {
        remove_file(&tmp).await.ok();
        return Err(IOError::PathIOError {
            source,
            path: to.to_string_lossy().to_string(),
        });
    }

    make_writable(to).await;
    Ok(written)
}

pub async fn dir_has_content(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }

    match read_dir(dir).await {
        Ok(mut entries) => matches!(entries.next_entry().await, Ok(Some(_))),
        Err(_) => false,
    }
}

/// Replaces `to` if it already exists
#[tracing::instrument(
    level = "debug",
    skip(from, to),
    fields(
        from = %from.as_ref().display(),
        to = %to.as_ref().display()
    )
)]
pub async fn rename(
    from: impl AsRef<std::path::Path>,
    to: impl AsRef<std::path::Path>,
) -> PolyIOResult<()> {
    let from = from.as_ref();
    let to = to.as_ref();

    tokio::fs::rename(from, to)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: from.to_string_lossy().to_string(),
        })
}

/// Also copies permission bits and overwrites `to`
#[tracing::instrument(
    level = "debug",
    skip(from, to),
    fields(
        from = %from.as_ref().display(),
        to = %to.as_ref().display()
    )
)]
pub async fn copy(
    from: impl AsRef<std::path::Path>,
    to: impl AsRef<std::path::Path>,
) -> PolyIOResult<u64> {
    let from = from.as_ref();
    let to = to.as_ref();

    tokio::fs::copy(from, to)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: from.to_string_lossy().to_string(),
        })
}

async fn make_writable(path: &Path) {
    let Ok(meta) = tokio::fs::metadata(path).await else {
        return;
    };
    let mut perms = meta.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if perms.mode() & 0o200 != 0 {
            return;
        }
        perms.set_mode(perms.mode() | 0o200);
    }
    #[cfg(not(unix))]
    {
        if !perms.readonly() {
            return;
        }
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
    }
    tokio::fs::set_permissions(path, perms).await.ok();
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn remove_file(path: impl AsRef<std::path::Path>) -> PolyIOResult<()> {
    let path = path.as_ref();
    tokio::fs::remove_file(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

/// Unlike [`stat`] returns metadata about the link itself not its target
#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn symlink_metadata(path: impl AsRef<std::path::Path>) -> PolyIOResult<Metadata> {
    let path = path.as_ref();
    tokio::fs::symlink_metadata(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })
}

fn resolved_target(original: &std::path::Path) -> PathBuf {
    crate::canonicalize(original).unwrap_or_else(|_| original.to_path_buf())
}

/// Symlink on Unix hard link on Windows so both paths must be on one volume
#[tracing::instrument(
    level = "debug",
    skip(original, link),
    fields(
        original = %original.as_ref().display(),
        link = %link.as_ref().display()
    )
)]
pub async fn symlink_file(
    original: impl AsRef<std::path::Path>,
    link: impl AsRef<std::path::Path>,
) -> PolyIOResult<()> {
    let original = resolved_target(original.as_ref());
    let original = original.as_path();
    let link = link.as_ref();

    #[cfg(windows)]
    let res = tokio::fs::hard_link(original, link).await;
    #[cfg(not(windows))]
    let res = tokio::fs::symlink(original, link).await;

    res.map_err(|e| IOError::PathIOError {
        source: e,
        path: link.to_string_lossy().to_string(),
    })
}

// what a file is on disk rather than what it is called
#[cfg(windows)]
#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn file_id(path: impl AsRef<std::path::Path>) -> PolyIOResult<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let path = path.as_ref().to_path_buf();
    let display = path.to_string_lossy().to_string();

    tokio::task::spawn_blocking(move || {
        let file = std::fs::File::open(&path)?;
        let mut info = BY_HANDLE_FILE_INFORMATION {
            dwFileAttributes: 0,
            ftCreationTime: unsafe { std::mem::zeroed() },
            ftLastAccessTime: unsafe { std::mem::zeroed() },
            ftLastWriteTime: unsafe { std::mem::zeroed() },
            dwVolumeSerialNumber: 0,
            nFileSizeHigh: 0,
            nFileSizeLow: 0,
            nNumberOfLinks: 0,
            nFileIndexHigh: 0,
            nFileIndexLow: 0,
        };

        let filled = unsafe {
            GetFileInformationByHandle(file.as_raw_handle().cast(), std::ptr::from_mut(&mut info))
        };

        if filled == 0 {
            return Err(std::io::Error::last_os_error());
        }

        let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
        Ok((u64::from(info.dwVolumeSerialNumber), index))
    })
    .await
    .map_err(std::io::Error::other)?
    .map_err(|e| IOError::PathIOError {
        source: e,
        path: display,
    })
}

#[cfg(not(windows))]
#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn file_id(path: impl AsRef<std::path::Path>) -> PolyIOResult<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;

    let meta = stat(path).await?;
    Ok((meta.dev(), meta.ino()))
}

#[tracing::instrument(
    level = "debug",
    skip(original, link),
    fields(
        original = %original.as_ref().display(),
        link = %link.as_ref().display()
    )
)]
pub async fn symlink_dir(
    original: impl AsRef<std::path::Path>,
    link: impl AsRef<std::path::Path>,
) -> PolyIOResult<()> {
    let original = resolved_target(original.as_ref());
    let original = original.as_path();
    let link = link.as_ref();

    #[cfg(windows)]
    {
        let path = link.to_string_lossy().to_string();
        let original = original.to_path_buf();
        let link = link.to_path_buf();
        return tokio::task::spawn_blocking(move || junction::create(&original, &link))
            .await
            .map_err(std::io::Error::other)?
            .map_err(|e| IOError::PathIOError { source: e, path });
    }

    #[cfg(not(windows))]
    tokio::fs::symlink(original, link)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: link.to_string_lossy().to_string(),
        })
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn read_link(path: impl AsRef<std::path::Path>) -> PolyIOResult<std::path::PathBuf> {
    let path = path.as_ref();

    let target = tokio::fs::read_link(path)
        .await
        .map_err(|e| IOError::PathIOError {
            source: e,
            path: path.to_string_lossy().to_string(),
        })?;

    #[cfg(windows)]
    {
        let text = target.to_string_lossy().into_owned();
        for prefix in [r"\??\", r"\\?\"] {
            if let Some(rest) = text.strip_prefix(prefix) {
                return Ok(std::path::PathBuf::from(rest));
            }
        }
    }

    Ok(target)
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn remove_symlink_dir(path: impl AsRef<std::path::Path>) -> PolyIOResult<()> {
    let path = path.as_ref();

    #[cfg(windows)]
    let res = tokio::fs::remove_dir(path).await;

    #[cfg(not(windows))]
    let res = tokio::fs::remove_file(path).await;

    res.map_err(|e| IOError::PathIOError {
        source: e,
        path: path.to_string_lossy().to_string(),
    })
}

#[tracing::instrument(level = "debug")]
pub async fn tempdir() -> PolyIOResult<TempDir> {
    Ok(TempDir::new().await?)
}

#[tracing::instrument(level = "debug")]
pub async fn tempfile() -> PolyIOResult<TempFile> {
    Ok(TempFile::new().await?)
}

/// Sanitises every component and normalises separators to `/`
#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub fn sanitize_path(path: impl AsRef<std::path::Path>) -> PathBuf {
    path.as_ref()
        .to_string_lossy()
        .replace('\\', "/")
        .split('/')
        .map(sanitize_filename::sanitize)
        .collect()
}

#[tracing::instrument(
    level = "debug",
    skip(path),
    fields(path = %path.as_ref().display())
)]
pub async fn stat(path: impl AsRef<std::path::Path>) -> PolyIOResult<Metadata> {
    tokio::fs::metadata(path).await.map_err(IOError::from)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_buffer_fits_the_file() {
        assert_eq!(write_buffer_size(Some(10_217)), MIN_WRITE_BUFFER);
        assert_eq!(write_buffer_size(Some(1)), MIN_WRITE_BUFFER);
        assert_eq!(write_buffer_size(Some(64 * 1024)), 64 * 1024);
        assert_eq!(write_buffer_size(Some(25_000_000)), MAX_WRITE_BUFFER);
        assert_eq!(write_buffer_size(Some(u64::MAX)), MAX_WRITE_BUFFER);
    }

    #[test]
    fn write_buffer_falls_back_without_a_length() {
        assert_eq!(write_buffer_size(None), DEFAULT_WRITE_BUFFER);
        assert_eq!(write_buffer_size(Some(0)), DEFAULT_WRITE_BUFFER);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_link_target_is_stored_resolved() {
        let root = scratch("resolved-target");
        let real = root.join("var").join("home");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, root.join("home")).unwrap();

        let pack = real.join("pack.zip");
        std::fs::write(&pack, b"pack").unwrap();

        let through_link = root.join("home").join("pack.zip");
        let link = root.join("resourcepacks.zip");

        symlink_file(&through_link, &link).await.unwrap();

        assert_eq!(
            read_link(&link).await.unwrap(),
            crate::canonicalize(&pack).unwrap(),
            "the stored target must be the resolved path, not the spelling we were given"
        );

        std::fs::remove_dir_all(&root).ok();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_missing_target_is_stored_as_given() {
        let root = scratch("unresolved-target");
        let missing = root.join("not-here.zip");
        let link = root.join("link.zip");

        symlink_file(&missing, &link).await.unwrap();

        assert_eq!(read_link(&link).await.unwrap(), missing);

        std::fs::remove_dir_all(&root).ok();
    }

    fn scratch(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "polyio-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn write_atomic_creates_missing_parents() {
        let dir = scratch("atomic-parents");
        let target = dir.join("a").join("b").join("settings.json");

        write_atomic(&target, b"{}").await.unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"{}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn write_atomic_replaces_and_leaves_no_scratch_files() {
        let dir = scratch("atomic-replace");
        let target = dir.join("settings.json");

        write_atomic(&target, b"old").await.unwrap();
        write_atomic(&target, b"new-and-longer").await.unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"new-and-longer");

        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n != "settings.json")
            .collect();
        assert!(
            leftovers.is_empty(),
            "left scratch files behind: {leftovers:?}"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Ages a file past [`STALE_TEMP_AGE`] so the sweep treats it as abandoned
    fn backdate(path: &Path) {
        let stale = std::time::SystemTime::now() - (STALE_TEMP_AGE + Duration::from_secs(60));
        let file = std::fs::File::options().write(true).open(path).unwrap();
        file.set_times(std::fs::FileTimes::new().set_modified(stale))
            .unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_private_write_replaces_a_readable_file_with_an_owner_only_one() {
        use std::os::unix::fs::PermissionsExt;

        let dir = scratch("atomic-private");
        let target = dir.join("auth.json");

        write_atomic(&target, b"{}").await.unwrap();
        write_json_atomic_private(&target, 1).await.unwrap();

        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn temp_sibling_names_round_trip() {
        let name = temp_sibling(Path::new("/java/zulu21.zip"));
        let name = name.file_name().unwrap().to_str().unwrap();

        assert_eq!(temp_sibling_pid(name), Some(std::process::id()));

        // Files polyio did not write
        assert_eq!(temp_sibling_pid("zulu21.zip"), None);
        assert_eq!(temp_sibling_pid(".vimrc.tmp"), None);
        assert_eq!(temp_sibling_pid(".cache.notapid.7.tmp"), None);
        assert_eq!(temp_sibling_pid(".cache.4242.notacounter.tmp"), None);
    }

    #[tokio::test]
    async fn sweep_removes_only_abandoned_scratch_files() {
        let dir = scratch("sweep");

        let abandoned = dir.join(format!(".zulu21.zip.{}.0.tmp", std::process::id() + 1));
        std::fs::write(&abandoned, b"half a runtime").unwrap();
        backdate(&abandoned);

        // Same shape but young enough to still have a writer behind it
        let in_flight = dir.join(format!(".zulu17.zip.{}.0.tmp", std::process::id() + 2));
        std::fs::write(&in_flight, b"downloading").unwrap();

        // Ours, however old the launcher has been up
        let ours = temp_sibling(&dir.join("zulu8.zip"));
        std::fs::write(&ours, b"mine").unwrap();
        backdate(&ours);

        // Not a scratch file at all
        let keep = dir.join("zulu21.zip");
        std::fs::write(&keep, b"a real archive").unwrap();
        backdate(&keep);

        let freed = sweep_temp_files(&dir).await.unwrap();

        assert_eq!(freed, "half a runtime".len() as u64);
        assert!(!abandoned.exists());
        assert!(in_flight.exists());
        assert!(ours.exists());
        assert!(keep.exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn sweep_ignores_a_missing_directory() {
        let dir = scratch("sweep-missing");
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(sweep_temp_files(&dir).await.unwrap(), 0);
    }

    fn failing_stream(
        chunks: Vec<&'static [u8]>,
    ) -> impl futures_lite::Stream<Item = Result<bytes::Bytes, IOError>> + Unpin + Send {
        let items = chunks
            .into_iter()
            .map(|c| Ok(bytes::Bytes::from_static(c)))
            .chain(std::iter::once(Err(IOError::IOError(
                std::io::Error::from(std::io::ErrorKind::ConnectionReset),
            ))));

        Box::pin(futures_lite::stream::iter(items))
    }

    #[tokio::test]
    async fn write_stream_publishes_only_a_complete_file() {
        let dir = scratch("stream-ok");
        let target = dir.join("object.bin");

        let chunks = vec![
            Ok(bytes::Bytes::from_static(b"hello ")),
            Ok(bytes::Bytes::from_static(b"world")),
        ];
        let stream = Box::pin(futures_lite::stream::iter(chunks));

        write_stream::<_, IOError>(&target, stream, Some(11))
            .await
            .unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"hello world");

        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n != "object.bin")
            .collect();
        assert!(
            leftovers.is_empty(),
            "left scratch files behind: {leftovers:?}"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn write_stream_leaves_nothing_when_the_stream_dies() {
        let dir = scratch("stream-drop");
        let target = dir.join("object.bin");

        write_stream::<_, IOError>(&target, failing_stream(vec![b"partial"]), Some(64))
            .await
            .expect_err("a dropped stream must fail");

        assert!(!target.exists(), "left a truncated file at the destination");

        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        assert!(
            leftovers.is_empty(),
            "left scratch files behind: {leftovers:?}"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn write_stream_keeps_the_old_file_when_a_rewrite_fails() {
        let dir = scratch("stream-keep");
        let target = dir.join("object.bin");
        std::fs::write(&target, b"known-good").unwrap();

        write_stream::<_, IOError>(&target, failing_stream(vec![b"junk"]), Some(64))
            .await
            .expect_err("a dropped stream must fail");

        assert_eq!(std::fs::read(&target).unwrap(), b"known-good");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ensure_under_accepts_a_path_inside_a_root() {
        let dir = scratch("under-inside");
        let nested = dir.join("clusters").join("logs");
        std::fs::create_dir_all(&nested).unwrap();
        let file = nested.join("latest.log");
        std::fs::write(&file, b"").unwrap();

        let resolved = ensure_under(&file, [&dir]).unwrap();
        assert!(resolved.is_some());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ensure_under_rejects_a_traversal_out_of_every_root() {
        let dir = scratch("under-escape");
        let root = dir.join("clusters");
        let outside = dir.join("secrets");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let file = outside.join("auth.json");
        std::fs::write(&file, b"").unwrap();

        let sneaky = root.join("..").join("secrets").join("auth.json");
        assert_eq!(ensure_under(&sneaky, [&root]).unwrap(), None);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn ensure_under_skips_roots_that_do_not_exist() {
        let dir = scratch("under-missing-root");
        let file = dir.join("a.log");
        std::fs::write(&file, b"").unwrap();

        let missing = dir.join("not-created-yet");
        let resolved = ensure_under(&file, [&missing, &dir]).unwrap();
        assert!(
            resolved.is_some(),
            "a missing root must not shadow a real one"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn copy_dir_missing_never_touches_what_is_already_there() {
        let dir = scratch("copy-dir-missing");
        let src = dir.join("src");
        let dst = dir.join("dst");
        let write = |path: PathBuf, body: &[u8]| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, body).unwrap();
        };
        write(src.join("options.txt"), b"old options");
        write(src.join("servers.dat"), b"old servers");
        write(src.join("mods").join("old.jar"), b"old");
        write(src.join("config").join("old.json"), b"old config");
        write(
            src.join("saves").join("Shared").join("level.dat"),
            b"old level",
        );
        write(
            src.join("saves")
                .join("Shared")
                .join("region")
                .join("r.0.0.mca"),
            b"old region",
        );
        write(
            src.join("saves").join("Only Old").join("level.dat"),
            b"old only",
        );
        write(src.join("screenshots").join("old.png"), b"old shot");
        write(dst.join("options.txt"), b"new options");
        write(dst.join("config").join("new.json"), b"new config");
        write(
            dst.join("saves").join("Shared").join("level.dat"),
            b"new level",
        );
        write(dst.join("screenshots").join("new.png"), b"new shot");
        write(
            dst.join("saves").join(".oc-import-Stale").join("level.dat"),
            b"left by a killed run",
        );

        let outcome = copy_dir_missing(&src, &dst, &["mods"], &["saves", "screenshots"])
            .await
            .unwrap();
        let mut kept = outcome.kept;
        kept.sort();
        assert!(outcome.failed.is_empty());

        let read = |path: PathBuf| std::fs::read(path).unwrap();
        assert_eq!(
            kept,
            vec![
                PathBuf::from("config"),
                PathBuf::from("options.txt"),
                PathBuf::from("saves").join("Shared"),
            ]
        );
        assert_eq!(read(dst.join("options.txt")), b"new options");
        assert_eq!(read(dst.join("servers.dat")), b"old servers");
        assert!(!dst.join("mods").exists());
        assert!(!dst.join("config").join("old.json").exists());
        assert_eq!(
            read(dst.join("saves").join("Shared").join("level.dat")),
            b"new level"
        );
        assert!(!dst.join("saves").join("Shared").join("region").exists());
        assert_eq!(
            read(dst.join("saves").join("Only Old").join("level.dat")),
            b"old only"
        );
        assert_eq!(read(dst.join("screenshots").join("new.png")), b"new shot");
        assert_eq!(read(dst.join("screenshots").join("old.png")), b"old shot");
        assert!(!dst.join("saves").join(".oc-import-Stale").exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn rename_no_replace_never_replaces_an_existing_path() {
        let dir = scratch("rename-no-replace");
        std::fs::create_dir_all(&dir).unwrap();
        let (from_file, to_file) = (dir.join("staged.dat"), dir.join("servers.dat"));
        std::fs::write(&from_file, b"import").unwrap();
        std::fs::write(&to_file, b"mine").unwrap();
        assert!(!rename_no_replace(&from_file, &to_file).await.unwrap());
        assert_eq!(std::fs::read(&to_file).unwrap(), b"mine");
        assert_eq!(std::fs::read(&from_file).unwrap(), b"import");

        let (from_dir, to_dir) = (dir.join("staged-world"), dir.join("World"));
        std::fs::create_dir_all(&from_dir).unwrap();
        std::fs::write(from_dir.join("level.dat"), b"import").unwrap();
        std::fs::create_dir_all(&to_dir).unwrap();
        std::fs::write(to_dir.join("level.dat"), b"mine").unwrap();
        assert!(!rename_no_replace(&from_dir, &to_dir).await.unwrap());
        assert_eq!(std::fs::read(to_dir.join("level.dat")).unwrap(), b"mine");

        std::fs::remove_dir_all(&to_dir).unwrap();
        assert!(rename_no_replace(&from_dir, &to_dir).await.unwrap());
        assert_eq!(std::fs::read(to_dir.join("level.dat")).unwrap(), b"import");
        assert!(!from_dir.exists());

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copy_dir_missing_merges_into_a_linked_folder() {
        let dir = scratch("copy-dir-missing-link");
        let src = dir.join("src");
        let dst = dir.join("dst");
        let shared = dir.join("shared");
        std::fs::create_dir_all(src.join("resourcepacks")).unwrap();
        std::fs::create_dir_all(&shared).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("resourcepacks").join("old.zip"), b"old").unwrap();
        std::fs::write(src.join("resourcepacks").join("both.zip"), b"old").unwrap();
        std::fs::write(shared.join("both.zip"), b"new").unwrap();
        std::os::unix::fs::symlink(&shared, dst.join("resourcepacks")).unwrap();

        let outcome = copy_dir_missing(&src, &dst, &[], &["resourcepacks"])
            .await
            .unwrap();

        assert!(outcome.failed.is_empty());
        assert_eq!(
            outcome.kept,
            vec![PathBuf::from("resourcepacks").join("both.zip")]
        );
        assert!(
            std::fs::symlink_metadata(dst.join("resourcepacks"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read(shared.join("old.zip")).unwrap(), b"old");
        assert_eq!(std::fs::read(shared.join("both.zip")).unwrap(), b"new");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn copy_dir_missing_leaves_nothing_behind_when_a_copy_fails() {
        use std::os::unix::fs::PermissionsExt;

        let dir = scratch("copy-dir-missing-fail");
        let src = dir.join("src");
        let dst = dir.join("dst");
        let world = src.join("saves").join("Broken");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("level.dat"), b"level").unwrap();
        let locked = world.join("session.lock");
        std::fs::write(&locked, b"lock").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::create_dir_all(dst.join("saves")).unwrap();

        std::fs::create_dir_all(src.join("saves").join("Fine")).unwrap();
        std::fs::write(src.join("saves").join("Fine").join("level.dat"), b"fine").unwrap();

        let result = copy_dir_missing(&src, &dst, &[], &["saves"]).await;

        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o600)).unwrap();
        let outcome = result.unwrap();
        assert_eq!(
            outcome
                .failed
                .iter()
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>(),
            vec![PathBuf::from("saves").join("Broken")]
        );
        assert!(outcome.kept.is_empty());
        assert_eq!(
            std::fs::read(dst.join("saves").join("Fine").join("level.dat")).unwrap(),
            b"fine"
        );
        std::fs::remove_dir_all(dst.join("saves").join("Fine")).unwrap();
        let left: Vec<_> = std::fs::read_dir(dst.join("saves")).unwrap().collect();
        assert!(
            left.is_empty(),
            "no half-copied world and no staging folder"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn copy_dir_excludes_only_at_the_top_level() {
        let dir = scratch("copy-dir");
        let src = dir.join("src");
        let dst = dir.join("dst");
        std::fs::create_dir_all(src.join("mods")).unwrap();
        std::fs::create_dir_all(src.join("keep").join("mods")).unwrap();
        std::fs::write(src.join("mods").join("top.jar"), b"top").unwrap();
        std::fs::write(src.join("keep").join("mods").join("nested.jar"), b"nested").unwrap();
        std::fs::write(src.join("options.txt"), b"opts").unwrap();

        copy_dir(&src, &dst, &["mods"]).await.unwrap();

        assert!(
            !dst.join("mods").exists(),
            "top-level `mods` should be excluded"
        );
        assert!(dst.join("options.txt").exists());
        assert!(
            dst.join("keep").join("mods").join("nested.jar").exists(),
            "exclusion must not apply below the top level"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
