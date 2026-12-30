use std::io;
use std::os::windows::{ffi::OsStrExt, fs::MetadataExt, io::AsRawHandle};
use std::path::Path;
use std::ptr::{null, null_mut};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use windows_sys::Win32::Foundation::LocalFree;
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_GENERIC_READ, FILE_SHARE_READ, FileDispositionInfo, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    SetFileInformationByHandle,
};
use zeroize::{Zeroize, Zeroizing};

use crate::{AuthResult, CredentialsStore};

#[derive(Deserialize, Serialize)]
struct ProtectedStore {
    dpapi: String,
}

pub(super) async fn read(path: &Path) -> AuthResult<CredentialsStore> {
    let store: ProtectedStore = polyio::read_json(path).await?;
    let encrypted = STANDARD.decode(store.dpapi).map_err(invalid_data)?;
    let input = input_blob(&encrypted)?;
    let mut output = DpapiBuffer(CRYPT_INTEGER_BLOB::default());
    // SAFETY: The input lives through the call, the output is writable, and
    // optional pointers are null. The output allocation is owned by the guard.
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            null_mut(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )
    };
    let clear = output.bytes(ok != 0)?;
    Ok(serde_json::from_slice(clear).map_err(invalid_data)?)
}

pub(super) async fn write(path: &Path, store: &CredentialsStore) -> AuthResult<()> {
    let dpapi = encrypt(store)?;
    polyio::write_json_atomic_private(path, &ProtectedStore { dpapi }).await?;
    Ok(())
}

/// Publish a migrated store only if no other instance has created one.
pub(super) async fn write_new(path: &Path, store: &CredentialsStore) -> AuthResult<bool> {
    let parent =
        tokio::fs::canonicalize(path.parent().ok_or_else(|| invalid_data("no parent"))?).await?;
    let dest = parent.join(
        path.file_name()
            .ok_or_else(|| invalid_data("no filename"))?,
    );
    let temp = parent.join(format!(".auth-migration-{}.tmp", uuid::Uuid::new_v4()));
    write(&temp, store).await?;

    let old = wide_path(&temp);
    let new = wide_path(&dest);
    // SAFETY: Both path buffers are NUL-terminated and live through the call.
    // Omitting REPLACE_EXISTING leaves a concurrently published store intact.
    let moved = unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if moved != 0 {
        return Ok(true);
    }

    let err = io::Error::last_os_error();
    if let Err(cleanup_err) = tokio::fs::remove_file(&temp).await {
        tracing::warn!(%cleanup_err, "could not remove encrypted migration scratch file");
    }
    if err.kind() == io::ErrorKind::AlreadyExists {
        Ok(false)
    } else {
        Err(err.into())
    }
}

/// Compare and delete the same open legacy file, denying concurrent writes
/// and replacements while the file is checked.
pub(super) async fn remove_legacy_copy(
    path: &Path,
    migrated: &CredentialsStore,
) -> AuthResult<bool> {
    let mut file = match tokio::fs::OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .await
    {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(err) => return Err(err.into()),
    };
    let metadata = file.metadata().await?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Ok(false);
    }

    let mut clear = Zeroizing::new(Vec::new());
    file.read_to_end(&mut clear).await?;
    let matches = serde_json::from_slice::<CredentialsStore>(&clear)
        .is_ok_and(|old| old.users == migrated.users && old.default_user == migrated.default_user);
    if !matches {
        return Ok(false);
    }

    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: The file handle is valid and has DELETE access. The buffer
    // points to the live structure required by FileDispositionInfo.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&raw const disposition).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(true)
}

fn wide_path(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain([0]).collect()
}

fn encrypt(store: &CredentialsStore) -> io::Result<String> {
    let clear = Zeroizing::new(serde_json::to_vec(store).map_err(invalid_data)?);
    let input = input_blob(&clear)?;
    let mut output = DpapiBuffer(CRYPT_INTEGER_BLOB::default());
    // SAFETY: The input lives through the call, the output is writable, and
    // optional pointers are null. With no machine flag DPAPI uses the user scope.
    let ok = unsafe {
        CryptProtectData(
            &input,
            null(),
            null(),
            null(),
            null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output.0,
        )
    };
    Ok(STANDARD.encode(output.bytes(ok != 0)?))
}

fn input_blob(bytes: &[u8]) -> io::Result<CRYPT_INTEGER_BLOB> {
    Ok(CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(bytes.len()).map_err(invalid_data)?,
        // DPAPI declares the outer blob const and only reads the input buffer.
        pbData: bytes.as_ptr().cast_mut(),
    })
}

fn invalid_data(_: impl std::fmt::Display) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid Windows account storage",
    )
}

struct DpapiBuffer(CRYPT_INTEGER_BLOB);

impl DpapiBuffer {
    fn bytes(&self, ok: bool) -> io::Result<&[u8]> {
        if !ok {
            return Err(io::Error::last_os_error());
        }
        if self.0.pbData.is_null() || self.0.cbData == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "empty Windows account storage",
            ));
        }
        // SAFETY: DPAPI returned a valid buffer of cbData bytes. The result
        // borrows the guard and cannot survive the allocation.
        Ok(unsafe { std::slice::from_raw_parts(self.0.pbData, self.0.cbData as usize) })
    }
}

impl Drop for DpapiBuffer {
    fn drop(&mut self) {
        if !self.0.pbData.is_null() {
            // SAFETY: The guard exclusively owns this DPAPI buffer. LocalFree
            // is the API-prescribed deallocator.
            unsafe {
                std::slice::from_raw_parts_mut(self.0.pbData, self.0.cbData as usize).zeroize();
                LocalFree(self.0.pbData.cast());
            }
        }
    }
}
