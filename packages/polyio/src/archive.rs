#![allow(deprecated)]

use std::borrow::Cow;
use std::path::Path;

use async_zip::StoredZipEntry;
use async_zip::base::read::seek::ZipFileReader;
use async_zip::base::read1::{ZipOptions, seek::ZipArchiveReader};
use futures_lite::{AsyncBufRead, AsyncSeek};
use tokio_util::compat::{Compat, TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

use crate::{IOError, PolyIOResult};

type FileZipReader = ZipFileReader<Compat<tokio::io::BufReader<tokio::fs::File>>>;

async fn open_zip<R: AsyncBufRead + AsyncSeek + Unpin>(
    reader: R,
) -> PolyIOResult<ZipFileReader<R>> {
    Ok(ZipFileReader::new(reader).await?)
}

const READ_CHUNK_BYTES: usize = 64 * 1024;

async fn read_entry(
    mut reader: impl futures_lite::AsyncRead + Unpin,
    declared: u64,
    limit: u64,
) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::with_capacity(usize::try_from(declared.min(limit)).unwrap_or_default());
    let mut chunk = vec![0; READ_CHUNK_BYTES];
    while data.len() as u64 <= limit {
        let read = futures_lite::AsyncReadExt::read(&mut reader, &mut chunk).await?;
        if read == 0 {
            break;
        }
        data.extend_from_slice(&chunk[..read]);
    }
    data.shrink_to_fit();
    Ok(data)
}

async fn open_zip_file(zip_path: &Path) -> PolyIOResult<FileZipReader> {
    let file = tokio::fs::File::open(zip_path)
        .await
        .map_err(IOError::at_path(zip_path))?;
    open_zip(tokio::io::BufReader::new(file).compat()).await
}

/// Opens a ZIP for verification with central-directory limits checked before parsing.
pub async fn open_bounded_zip<R: AsyncBufRead + AsyncSeek + Unpin>(
    reader: R,
) -> Result<ZipArchiveReader<R>, IOError> {
    // Java's ZipFile accepts bytes after the end-of-archive record, so a jar the game loads fine
    // must not fail verification over them; every size and count limit stays on
    let options = ZipOptions {
        validate_eor_is_eoa: false,
        ..ZipOptions::untrusted()
    };
    Ok(ZipArchiveReader::open_with_options(reader, options).await?)
}

pub async fn open_bounded_zip_file(
    path: &Path,
) -> Result<ZipArchiveReader<impl AsyncBufRead + AsyncSeek + Unpin + Send>, IOError> {
    let file = tokio::fs::File::open(path).await?;
    open_bounded_zip(tokio::io::BufReader::new(file).compat()).await
}

fn entry_name(entry: &StoredZipEntry) -> Cow<'_, str> {
    String::from_utf8_lossy(entry.filename().as_bytes())
}

#[tracing::instrument(
    level = "debug",
    skip(data, dest_path),
    fields(
        dest_path = %dest_path.as_ref().display()
    )
)]
pub async fn unzip_bytes(
    data: Vec<u8>,
    dest_path: impl AsRef<std::path::Path>,
) -> PolyIOResult<()> {
    unzip_bytes_filtered(data, None::<fn(&str) -> bool>, dest_path).await
}

#[tracing::instrument(
    level = "debug",
    skip(data, filter_entries, dest_path),
    fields(
        dest_path = %dest_path.as_ref().display()
    )
)]
pub async fn unzip_bytes_filtered(
    data: Vec<u8>,
    filter_entries: Option<impl Fn(&str) -> bool + Send + Sync>,
    dest_path: impl AsRef<std::path::Path>,
) -> PolyIOResult<()> {
    let reader = open_zip(futures_lite::io::Cursor::new(data)).await?;

    extract_entries(
        reader,
        dest_path.as_ref(),
        filter_entries,
        None::<fn(&str) -> String>,
        None,
        false,
    )
    .await
}

#[tracing::instrument(
    level = "debug",
    skip(zip_path, dest_path),
    fields(
        zip_path = %zip_path.as_ref().display(),
        dest_path = %dest_path.as_ref().display()
    )
)]
pub async fn extract_zip(
    zip_path: impl AsRef<std::path::Path>,
    dest_path: impl AsRef<std::path::Path>,
) -> PolyIOResult<()> {
    let zip_path = zip_path.as_ref().to_path_buf();
    let dest_path = dest_path.as_ref().to_path_buf();

    off_caller_thread(move || async move {
        extract_zip_filtered(
            zip_path,
            dest_path,
            None::<fn(&str) -> bool>,
            None::<fn(&str) -> String>,
        )
        .await
    })
    .await
}

/// Inflating an archive is CPU work sitting between short async writes, and
/// installs are driven from freya's UI-thread executor, so a large extraction
/// run inline stalls rendering for as long as it takes
async fn off_caller_thread<F, Fut>(work: F) -> PolyIOResult<()>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = PolyIOResult<()>>,
{
    let handle = tokio::runtime::Handle::current();

    tokio::task::spawn_blocking(move || handle.block_on(work()))
        .await
        .map_err(std::io::Error::other)?
}

#[tracing::instrument(
    level = "debug",
    skip(zip_path, dest_path, filter_entries, modify_entry_name),
    fields(
        zip_path = %zip_path.as_ref().display(),
        dest_path = %dest_path.as_ref().display()
    )
)]
pub async fn extract_zip_filtered(
    zip_path: impl AsRef<std::path::Path>,
    dest_path: impl AsRef<std::path::Path>,
    filter_entries: Option<impl Fn(&str) -> bool + Send + Sync>,
    modify_entry_name: Option<impl Fn(&str) -> String>,
) -> PolyIOResult<()> {
    let reader = open_zip_file(zip_path.as_ref()).await?;

    extract_entries(
        reader,
        dest_path.as_ref(),
        filter_entries,
        modify_entry_name,
        None,
        false,
    )
    .await
}

pub async fn zip_uncompressed_size(
    zip_path: impl AsRef<std::path::Path>,
    filter: impl Fn(&str) -> bool,
) -> PolyIOResult<u64> {
    let reader = open_zip_file(zip_path.as_ref()).await?;
    let mut total = 0u64;
    for entry in reader.file().entries() {
        if filter(&entry_name(entry)) {
            total = total.saturating_add(entry.uncompressed_size());
        }
    }
    Ok(total)
}

pub async fn extract_zip_limited(
    zip_path: impl AsRef<std::path::Path>,
    dest_path: impl AsRef<std::path::Path>,
    max_bytes: u64,
    verify_checksums: bool,
    filter: impl Fn(&str) -> bool + Send + Sync + 'static,
) -> PolyIOResult<()> {
    let zip_path = zip_path.as_ref().to_path_buf();
    let dest_path = dest_path.as_ref().to_path_buf();

    off_caller_thread(move || async move {
        let reader = open_zip_file(&zip_path).await?;
        extract_entries(
            reader,
            &dest_path,
            Some(filter),
            None::<fn(&str) -> String>,
            Some(max_bytes),
            verify_checksums,
        )
        .await
    })
    .await
}

async fn extract_entries<R: AsyncBufRead + AsyncSeek + Unpin>(
    mut reader: ZipFileReader<R>,
    dest_path: &Path,
    filter_entries: Option<impl Fn(&str) -> bool>,
    modify_entry_name: Option<impl Fn(&str) -> String>,
    max_bytes: Option<u64>,
    verify_checksums: bool,
) -> PolyIOResult<()> {
    let entries = reader.file().entries().to_vec();
    let mut written = 0u64;

    for (index, entry) in entries.iter().enumerate() {
        let old_name = entry_name(entry);

        if let Some(filter) = &filter_entries
            && !filter(&old_name)
        {
            continue;
        }

        let name: String = modify_entry_name
            .as_ref()
            .map_or_else(|| old_name.to_string(), |modify| modify(&old_name));

        let path = dest_path.join(crate::sanitize_path(name));

        // Archives made by some Windows tools separate folders with a backslash
        if old_name.ends_with(['/', '\\']) {
            crate::create_dir_all(&path).await?;
        } else {
            if let Some(parent) = path.parent() {
                crate::create_dir_all(parent).await?;
            }

            let file = tokio::fs::File::create(&path)
                .await
                .map_err(IOError::at_path(&path))?;
            let writer = tokio::io::BufWriter::new(file);
            let mut entry_reader = reader.reader_without_entry(index).await?;

            match max_bytes {
                Some(max) => {
                    let remaining = max.saturating_sub(written);
                    let limited =
                        futures_lite::AsyncReadExt::take(&mut entry_reader, remaining + 1);
                    written += futures_lite::io::copy(limited, &mut writer.compat_write())
                        .await
                        .map_err(IOError::at_path(&path))?;
                    if written > max {
                        return Err(IOError::IOError(std::io::Error::other(format!(
                            "the archive unpacks to more than the {max} bytes it declares"
                        ))));
                    }
                    if verify_checksums && entry_reader.compute_hash() != entry.crc32() {
                        return Err(IOError::IOError(std::io::Error::other(format!(
                            "the archive is damaged: '{old_name}' doesn't match its checksum"
                        ))));
                    }
                }
                None => {
                    futures_lite::io::copy(entry_reader, &mut writer.compat_write())
                        .await
                        .map_err(IOError::at_path(&path))?;
                }
            }

            #[cfg(unix)]
            if let Some(mode) = entry
                .unix_permissions()
                .map(u32::from)
                .filter(|mode| mode & 0o777 != 0)
            {
                use std::os::unix::fs::PermissionsExt;

                let mode = (mode & 0o777) | 0o600;
                tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
                    .await
                    .map_err(IOError::at_path(&path))?;
            }
        }
    }

    Ok(())
}

/// Ceiling on a single entry read by [`read_zip_file_entries`] mod manifests,
/// icons and bundle overrides sit far below it a decompression bomb does not
pub const MAX_ZIP_ENTRY_BYTES: u64 = 16 * 1024 * 1024;

/// Each matching entry is read fully into memory so this is for small files
/// not large archives
///
/// Entries claiming or producing more than [`MAX_ZIP_ENTRY_BYTES`] are skipped
#[tracing::instrument(
    level = "debug",
    skip(zip_path, filter),
    fields(zip_path = %zip_path.as_ref().display())
)]
pub async fn read_zip_file_entries(
    zip_path: impl AsRef<std::path::Path>,
    filter: impl Fn(&str) -> bool,
) -> PolyIOResult<Vec<(String, Vec<u8>)>> {
    let zip_path = zip_path.as_ref();
    let mut reader = open_zip_file(zip_path).await?;
    let entries = reader.file().entries().to_vec();

    let mut out = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let Ok(name) = entry.filename().as_str() else {
            continue;
        };
        let name = name.to_string();

        if name.ends_with('/') || !filter(&name) {
            continue;
        }

        let uncompressed_size = entry.uncompressed_size();
        if uncompressed_size > MAX_ZIP_ENTRY_BYTES {
            tracing::warn!(
                "skipping '{name}' in {}: declares {uncompressed_size} bytes over the {MAX_ZIP_ENTRY_BYTES} byte entry cap",
                zip_path.display(),
            );
            continue;
        }

        let entry_reader = reader.reader_without_entry(index).await?;
        let data = read_entry(entry_reader, uncompressed_size, MAX_ZIP_ENTRY_BYTES).await?;

        if data.len() as u64 > MAX_ZIP_ENTRY_BYTES {
            tracing::warn!(
                "skipping '{name}' in {}: decompressed past the {MAX_ZIP_ENTRY_BYTES} byte entry cap",
                zip_path.display()
            );
            continue;
        }

        out.push((name, data));
    }

    Ok(out)
}

pub async fn read_zip_bytes_entry<K: Ord>(
    data: Vec<u8>,
    rank: impl Fn(&str) -> Option<K>,
) -> PolyIOResult<Option<(String, Vec<u8>)>> {
    let mut reader = open_zip(futures_lite::io::Cursor::new(data)).await?;
    let mut candidates: Vec<(K, String, usize, u64)> = Vec::new();
    for (index, entry) in reader.file().entries().iter().enumerate() {
        let Ok(name) = entry.filename().as_str() else {
            continue;
        };
        if name.ends_with('/') {
            continue;
        }
        let Some(key) = rank(name) else {
            continue;
        };
        candidates.push((key, name.to_string(), index, entry.uncompressed_size()));
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    for (_, name, index, declared) in candidates {
        if declared > MAX_ZIP_ENTRY_BYTES {
            continue;
        }
        let entry_reader = reader.reader_without_entry(index).await?;
        let data = read_entry(entry_reader, declared, MAX_ZIP_ENTRY_BYTES).await?;
        if data.len() as u64 <= MAX_ZIP_ENTRY_BYTES {
            return Ok(Some((name, data)));
        }
    }

    Ok(None)
}

/// Entries over [`MAX_ZIP_ENTRY_BYTES`] are skipped
pub async fn read_zip_bytes_entries(
    data: Vec<u8>,
    filter: impl Fn(&str) -> bool,
) -> PolyIOResult<Vec<(String, Vec<u8>)>> {
    let mut reader = open_zip(futures_lite::io::Cursor::new(data)).await?;
    let mut entries: Vec<(String, usize)> = Vec::new();
    for (index, entry) in reader.file().entries().iter().enumerate() {
        let Ok(name) = entry.filename().as_str() else {
            continue;
        };
        if !name.ends_with('/') && filter(name) && entry.uncompressed_size() <= MAX_ZIP_ENTRY_BYTES
        {
            entries.push((name.to_string(), index));
        }
    }

    let mut out = Vec::with_capacity(entries.len());
    for (name, index) in entries {
        let declared = reader.file().entries()[index].uncompressed_size();
        let entry_reader = reader.reader_without_entry(index).await?;
        let data = read_entry(entry_reader, declared, MAX_ZIP_ENTRY_BYTES).await?;
        if data.len() as u64 <= MAX_ZIP_ENTRY_BYTES {
            out.push((name, data));
        }
    }

    Ok(out)
}

pub const MAX_STREAMED_ENTRY_BYTES: u64 = 1024 * 1024 * 1024;

pub const MAX_METADATA_ENTRY_BYTES: u64 = 64 * 1024 * 1024;

pub struct ZipEntryCursor {
    reader: FileZipReader,
    indices: std::collections::HashMap<String, usize>,
}

impl ZipEntryCursor {
    #[tracing::instrument(level = "debug", skip(zip_path, filter), fields(zip_path = %zip_path.as_ref().display()))]
    pub async fn open(
        zip_path: impl AsRef<std::path::Path>,
        filter: impl Fn(&str) -> bool,
    ) -> PolyIOResult<Self> {
        let reader = open_zip_file(zip_path.as_ref()).await?;

        let mut indices = std::collections::HashMap::new();
        for (index, entry) in reader.file().entries().iter().enumerate() {
            let Ok(name) = entry.filename().as_str() else {
                continue;
            };
            if name.ends_with('/') || !filter(name) {
                continue;
            }
            indices.insert(name.to_string(), index);
        }

        Ok(Self { reader, indices })
    }

    pub fn names(&self) -> impl Iterator<Item = &String> {
        self.indices.keys()
    }

    #[must_use]
    pub fn uncompressed_size(&self, name: &str) -> Option<u64> {
        let index = *self.indices.get(name)?;
        Some(self.reader.file().entries()[index].uncompressed_size())
    }

    pub async fn read(&mut self, name: &str) -> PolyIOResult<Vec<u8>> {
        let index = *self
            .indices
            .get(name)
            .ok_or_else(|| IOError::FileNotFoundInZip {
                file_name: name.to_string(),
            })?;

        let declared = self.reader.file().entries()[index].uncompressed_size();
        if declared > MAX_STREAMED_ENTRY_BYTES {
            return Err(IOError::IOError(std::io::Error::other(format!(
                "'{name}' declares {declared} bytes, over the {MAX_STREAMED_ENTRY_BYTES} byte limit"
            ))));
        }

        let entry_reader = self.reader.reader_without_entry(index).await?;
        let data = read_entry(entry_reader, declared, MAX_STREAMED_ENTRY_BYTES).await?;

        if data.len() as u64 > MAX_STREAMED_ENTRY_BYTES {
            return Err(IOError::IOError(std::io::Error::other(format!(
                "'{name}' decompressed past the {MAX_STREAMED_ENTRY_BYTES} byte limit"
            ))));
        }

        Ok(data)
    }
}

#[tracing::instrument(
    level = "debug",
    skip(zip_path),
    fields(zip_path = %zip_path.as_ref().display())
)]
pub async fn zip_entry_names(zip_path: impl AsRef<std::path::Path>) -> PolyIOResult<Vec<String>> {
    let reader = open_zip_file(zip_path.as_ref()).await?;

    Ok(reader
        .file()
        .entries()
        .iter()
        .filter_map(|entry| entry.filename().as_str().ok().map(ToString::to_string))
        .collect())
}

pub async fn zip_entry_names_lossy(
    zip_path: impl AsRef<std::path::Path>,
) -> PolyIOResult<Vec<String>> {
    let reader = open_zip_file(zip_path.as_ref()).await?;

    Ok(reader
        .file()
        .entries()
        .iter()
        .map(|entry| entry_name(entry).into_owned())
        .collect())
}

const ZIP_END_SIGNATURE: &[u8] = b"PK\x05\x06";
const ZIP_END_MIN_LEN: u64 = 22;
const ZIP_COMMENT_MAX_LEN: u64 = u16::MAX as u64;

pub async fn has_zip_end(path: impl AsRef<Path>) -> bool {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    let Ok(mut file) = tokio::fs::File::open(path.as_ref()).await else {
        return false;
    };
    let Ok(len) = file.metadata().await.map(|meta| meta.len()) else {
        return false;
    };
    if len < ZIP_END_MIN_LEN {
        return false;
    }

    let window = len.min(ZIP_END_MIN_LEN + ZIP_COMMENT_MAX_LEN);
    if file
        .seek(std::io::SeekFrom::Start(len - window))
        .await
        .is_err()
    {
        return false;
    }
    let mut tail = vec![0u8; window as usize];
    if file.read_exact(&mut tail).await.is_err() {
        return false;
    }

    let min = ZIP_END_MIN_LEN as usize;
    (0..=tail.len() - min).rev().any(|at| {
        tail[at..at + ZIP_END_SIGNATURE.len()] == *ZIP_END_SIGNATURE
            && at + min + u16::from_le_bytes([tail[at + min - 2], tail[at + min - 1]]) as usize
                == tail.len()
    })
}

/// Returns a zip file entry's bytes without reading the entire file into memory
#[tracing::instrument(level = "debug", skip(reader))]
pub async fn try_read_zip_entry_bytes<R>(reader: R, file_name: &str) -> PolyIOResult<Vec<u8>>
where
    R: tokio::io::AsyncRead + tokio::io::AsyncBufRead + tokio::io::AsyncSeek + Unpin,
{
    let mut zip_reader = open_zip(reader.compat()).await?;

    let index = zip_reader
        .file()
        .entries()
        .iter()
        .position(|entry| entry.filename().as_bytes() == file_name.as_bytes())
        .ok_or_else(|| IOError::FileNotFoundInZip {
            file_name: file_name.to_string(),
        })?;

    let declared = zip_reader.file().entries()[index].uncompressed_size();
    let entry_reader = zip_reader.reader_without_entry(index).await?;

    let data = read_entry(entry_reader, declared, MAX_METADATA_ENTRY_BYTES).await?;

    if data.len() as u64 > MAX_METADATA_ENTRY_BYTES {
        return Err(IOError::IOError(std::io::Error::other(format!(
            "'{file_name}' is over the {MAX_METADATA_ENTRY_BYTES} byte limit"
        ))));
    }

    Ok(data)
}

#[tracing::instrument(
    level = "debug",
    skip(archive, dest),
    fields(
        archive = %archive.as_ref().display(),
        dest = %dest.as_ref().display(),
    )
)]
pub async fn extract_tar_gz(
    archive: impl AsRef<std::path::Path>,
    dest: impl AsRef<std::path::Path>,
) -> PolyIOResult<()> {
    let archive = archive.as_ref().to_path_buf();
    let dest = dest.as_ref().to_path_buf();

    off_caller_thread(move || async move {
        crate::create_dir_all(&dest).await?;

        let file = tokio::fs::File::open(&archive)
            .await
            .map_err(IOError::at_path(&archive))?;
        let buf_reader = tokio::io::BufReader::new(file);
        let gzip_decoder = async_compression::tokio::bufread::GzipDecoder::new(buf_reader);

        let mut tar_archive = tokio_tar::ArchiveBuilder::new(gzip_decoder)
            .set_preserve_permissions(true)
            .build();
        tar_archive.unpack(dest).await.map_err(with_root_cause)?;

        Ok(())
    })
    .await
}

fn with_root_cause(err: std::io::Error) -> std::io::Error {
    let mut cause = std::error::Error::source(&err);
    while let Some(next) = cause.and_then(std::error::Error::source) {
        cause = Some(next);
    }
    match cause {
        Some(cause) => std::io::Error::new(err.kind(), format!("{err}: {cause}")),
        None => err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_blocked_entry_is_named_in_the_error() {
        let dir = std::env::temp_dir().join(format!("polyio-blocked-{}", std::process::id()));
        let blocked = dir.join("out").join("java.dll");
        std::fs::create_dir_all(&blocked).unwrap();
        let archive = dir.join("jdk.zip");

        let file = tokio::fs::File::create(&archive).await.unwrap();
        let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
        let builder = async_zip::ZipEntryBuilder::new(
            "java.dll".to_string().into(),
            async_zip::Compression::Deflate,
        );
        writer.write_entry_whole(builder, b"dll").await.unwrap();
        let mut file = writer.close().await.unwrap().into_inner();
        tokio::io::AsyncWriteExt::flush(&mut file).await.unwrap();

        let err = extract_zip(&archive, dir.join("out")).await.unwrap_err();
        std::fs::remove_dir_all(&dir).ok();

        assert!(
            matches!(&err, IOError::PathIOError { path, .. } if Path::new(path) == blocked),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_blocked_tar_entry_is_named_with_the_reason() {
        use tokio::io::AsyncWriteExt;

        let dir = std::env::temp_dir().join(format!("polyio-blocked-tar-{}", std::process::id()));
        let blocked = dir.join("out").join("java");
        std::fs::create_dir_all(&blocked).unwrap();
        let archive = dir.join("jdk.tar.gz");

        let mut header = tokio_tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o755);
        let mut builder = tokio_tar::Builder::new(Vec::new());
        builder
            .append_data(&mut header, "java", &b"java"[..])
            .await
            .unwrap();
        let tar = builder.into_inner().await.unwrap();
        let mut gzip = async_compression::tokio::write::GzipEncoder::new(Vec::new());
        gzip.write_all(&tar).await.unwrap();
        gzip.shutdown().await.unwrap();
        std::fs::write(&archive, gzip.into_inner()).unwrap();

        let err = extract_tar_gz(&archive, dir.join("out")).await.unwrap_err();
        std::fs::remove_dir_all(&dir).ok();

        let message = err.to_string();
        assert!(message.contains("java`"), "{message}");
        assert!(message.contains("(os error "), "{message}");
    }

    #[tokio::test]
    async fn an_oversized_entry_is_refused_instead_of_read() {
        let dir = std::env::temp_dir().join(format!("polyio-entry-cap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bomb.zip");

        let file = tokio::fs::File::create(&path).await.unwrap();
        let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
        let builder = async_zip::ZipEntryBuilder::new(
            "big.json".to_string().into(),
            async_zip::Compression::Deflate,
        );
        let zeros = vec![0u8; (MAX_METADATA_ENTRY_BYTES + 1) as usize];
        writer.write_entry_whole(builder, &zeros).await.unwrap();
        let builder = async_zip::ZipEntryBuilder::new(
            "small.json".to_string().into(),
            async_zip::Compression::Deflate,
        );
        writer.write_entry_whole(builder, b"{}").await.unwrap();
        writer.close().await.unwrap();

        let open =
            || async { tokio::io::BufReader::new(tokio::fs::File::open(&path).await.unwrap()) };
        assert!(
            try_read_zip_entry_bytes(open().await, "big.json")
                .await
                .is_err()
        );
        assert_eq!(
            try_read_zip_entry_bytes(open().await, "small.json")
                .await
                .unwrap(),
            b"{}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_large_entry_streams_back_intact_and_quickly() {
        let dir = std::env::temp_dir().join(format!("polyio-large-entry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pack.zip");

        let mut seed = 0x2545_f491_u32;
        let bytes: Vec<u8> = (0..48 * 1024 * 1024)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                seed as u8
            })
            .collect();
        let file = tokio::fs::File::create(&path).await.unwrap();
        let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
        let builder = async_zip::ZipEntryBuilder::new(
            "overrides/soundtrack.zip".to_string().into(),
            async_zip::Compression::Deflate,
        );
        writer.write_entry_whole(builder, &bytes).await.unwrap();
        writer.close().await.unwrap();

        let mut cursor = ZipEntryCursor::open(&path, |_| true).await.unwrap();
        let read = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            cursor.read("overrides/soundtrack.zip"),
        )
        .await;
        std::fs::remove_dir_all(&dir).ok();

        assert!(read.expect("reading the entry took too long").unwrap() == bytes);
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;

    #[tokio::test]
    async fn extraction_stops_at_the_limit() {
        let dir = std::env::temp_dir().join(format!("polyio-extract-limit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("archive.zip");

        let file = tokio::fs::File::create(&zip).await.unwrap();
        let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
        for (name, size) in [("a.bin", 600usize), ("b.bin", 600)] {
            let builder = async_zip::ZipEntryBuilder::new(
                name.to_string().into(),
                async_zip::Compression::Deflate,
            );
            writer
                .write_entry_whole(builder, &vec![7u8; size])
                .await
                .unwrap();
        }
        writer.close().await.unwrap();

        assert_eq!(zip_uncompressed_size(&zip, |_| true).await.unwrap(), 1200);
        assert_eq!(
            zip_uncompressed_size(&zip, |name| name == "a.bin")
                .await
                .unwrap(),
            600
        );
        assert!(
            extract_zip_limited(&zip, dir.join("small"), 1000, true, |_| true)
                .await
                .is_err()
        );
        extract_zip_limited(&zip, dir.join("exact"), 1200, true, |_| true)
            .await
            .unwrap();
        assert_eq!(std::fs::read(dir.join("exact/b.bin")).unwrap().len(), 600);
        extract_zip_limited(&zip, dir.join("only-a"), 600, true, |name| name == "a.bin")
            .await
            .unwrap();
        assert!(dir.join("only-a/a.bin").is_file());
        assert!(!dir.join("only-a/b.bin").exists());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_damaged_entry_fails_the_extraction() {
        let dir = std::env::temp_dir().join(format!("polyio-damaged-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("archive.zip");

        let file = tokio::fs::File::create(&zip).await.unwrap();
        let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
        let entry = async_zip::ZipEntryBuilder::new(
            "region.mca".to_string().into(),
            async_zip::Compression::Stored,
        );
        writer.write_entry_whole(entry, b"chunks").await.unwrap();
        writer.close().await.unwrap();
        extract_zip_limited(&zip, dir.join("whole"), 6, true, |_| true)
            .await
            .unwrap();

        let mut bytes = std::fs::read(&zip).unwrap();
        let at = bytes.windows(6).position(|w| w == b"chunks").unwrap();
        bytes[at] ^= 1;
        std::fs::write(&zip, &bytes).unwrap();
        assert!(
            extract_zip_limited(&zip, dir.join("damaged"), 6, true, |_| true)
                .await
                .is_err()
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_zeroed_or_cut_tail_has_no_zip_end() {
        let dir = std::env::temp_dir().join(format!("polyio-zip-end-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("whole.jar");

        let file = tokio::fs::File::create(&zip).await.unwrap();
        let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
        let entry = async_zip::ZipEntryBuilder::new(
            "fabric.mod.json".to_string().into(),
            async_zip::Compression::Stored,
        );
        writer
            .write_entry_whole(entry, &[b'x'; 4096])
            .await
            .unwrap();
        writer.close().await.unwrap();
        assert!(has_zip_end(&zip).await);

        let bytes = std::fs::read(&zip).unwrap();
        let mut zeroed = bytes.clone();
        let tail = zeroed.len() - 64;
        zeroed[tail..].fill(0);
        let zeroed_path = dir.join("zeroed.jar");
        std::fs::write(&zeroed_path, &zeroed).unwrap();
        assert!(!has_zip_end(&zeroed_path).await);

        let cut = dir.join("cut.jar");
        std::fs::write(&cut, &bytes[..bytes.len() / 2]).unwrap();
        assert!(!has_zip_end(&cut).await);

        assert!(!has_zip_end(dir.join("missing.jar")).await);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_folder_entry_ending_in_a_backslash_unpacks_as_a_folder() {
        let dir = std::env::temp_dir().join(format!("polyio-backslash-{}", std::process::id()));
        let mut bytes = Vec::new();
        let mut writer = async_zip::base::write::ZipFileWriter::new(&mut bytes);
        for (name, body) in [
            ("config\\", b"".as_slice()),
            ("config\\mod.json", b"{}".as_slice()),
        ] {
            let builder = async_zip::ZipEntryBuilder::new(
                name.to_string().into(),
                async_zip::Compression::Stored,
            );
            writer.write_entry_whole(builder, body).await.unwrap();
        }
        writer.close().await.unwrap();

        unzip_bytes(bytes, &dir).await.unwrap();

        assert!(dir.join("config").is_dir());
        assert_eq!(
            std::fs::read(dir.join("config").join("mod.json")).unwrap(),
            b"{}"
        );

        std::fs::remove_dir_all(&dir).ok();
    }
}
