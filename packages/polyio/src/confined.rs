//! Files the launcher writes into, or reads out of, a folder someone else
//! can change: a sandboxed game's own folder. The game may have replaced any
//! folder below it with a link to anywhere, so plain paths would let it
//! steer the launcher's writes into the user's files (a login script, an
//! autostart entry) and its reads out of them.
//!
//! Every step below `root` refuses links and junctions. On Unix each folder
//! is opened relative to the last with `O_NOFOLLOW`; on Windows each one is
//! held open without delete sharing, so it can't be renamed or swapped
//! while the file is written. Files are written under a fresh name and then
//! renamed into place, which replaces a link at the destination rather than
//! writing through it. `root` itself is trusted: the game can't change it.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The plain names in `relative`; anything else (`..`, a root) is refused
fn names(relative: &Path) -> io::Result<Vec<&OsStr>> {
    relative
        .components()
        .map(|part| match part {
            Component::Normal(name) => Ok(name),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "only plain folder names below the root",
            )),
        })
        .collect()
}

fn temporary_name() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    format!(
        ".oneclient-{}-{}-{nanos}.part",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Copies `from` to `root/folder/name`, creating the folders below `root`.
/// Returns the path of the copy
pub fn copy_into(root: &Path, folder: &Path, name: &OsStr, from: &Path) -> io::Result<PathBuf> {
    let mut source = File::open(from)?;
    if !source.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
    }
    write_into(root, folder, name, &mut source)
}

/// Writes everything `content` yields to `root/folder/name`, as
/// [`copy_into`] does
pub fn write_into(
    root: &Path,
    folder: &Path,
    name: &OsStr,
    content: &mut impl io::Read,
) -> io::Result<PathBuf> {
    let names_below = names(folder)?;
    if names(Path::new(name))?.len() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a file name, not a path",
        ));
    }
    imp::write_into(root, &names_below, name, content)?;
    Ok(root.join(folder).join(name))
}

/// Opens the regular file `root/relative` for reading, refusing links on
/// the way and at the end
pub fn open_inside(root: &Path, relative: &Path) -> io::Result<File> {
    let all = names(relative)?;
    let Some((file, folders)) = all.split_last() else {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "no file name"));
    };
    let opened = imp::open_inside(root, folders, file)?;
    if !opened.metadata()?.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a file"));
    }
    Ok(opened)
}

#[cfg(unix)]
mod imp {
    use std::ffi::{CString, OsStr};
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    fn c(name: &OsStr) -> io::Result<CString> {
        CString::new(name.as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "a name holds a NUL"))
    }

    fn open_at(dir: &OwnedFd, name: &OsStr, flags: libc::c_int) -> io::Result<OwnedFd> {
        let name = c(name)?;
        // SAFETY: a valid directory fd and NUL-terminated name
        let fd = unsafe {
            libc::openat(
                dir.as_raw_fd(),
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o644,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a new fd nobody else owns
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    /// `root`, then each folder below it, made if missing, never a link
    fn walk(root: &Path, folders: &[&OsStr], create: bool) -> io::Result<OwnedFd> {
        let mut dir: OwnedFd = File::open(root)?.into();
        for name in folders {
            let next = match open_at(&dir, name, libc::O_DIRECTORY | libc::O_RDONLY) {
                Err(err) if create && err.kind() == io::ErrorKind::NotFound => {
                    let c_name = c(name)?;
                    // SAFETY: valid fd and name
                    if unsafe { libc::mkdirat(dir.as_raw_fd(), c_name.as_ptr(), 0o755) } != 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() != io::ErrorKind::AlreadyExists {
                            return Err(err);
                        }
                    }
                    open_at(&dir, name, libc::O_DIRECTORY | libc::O_RDONLY)?
                }
                other => other?,
            };
            dir = next;
        }
        Ok(dir)
    }

    pub(super) fn write_into(
        root: &Path,
        folders: &[&OsStr],
        name: &OsStr,
        content: &mut impl io::Read,
    ) -> io::Result<()> {
        let dir = walk(root, folders, true)?;
        let part = super::temporary_name();
        let part_name = OsStr::new(&part);
        let mut file = File::from(open_at(
            &dir,
            part_name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL,
        )?);
        let written = io::copy(content, &mut file).and_then(|_| file.sync_all());
        drop(file);
        let (part_c, name_c) = (c(part_name)?, c(name)?);
        let renamed = written.and_then(|()| {
            // SAFETY: valid fds and names; replaces whatever `name` is,
            // a link included, without following it
            if unsafe {
                libc::renameat(
                    dir.as_raw_fd(),
                    part_c.as_ptr(),
                    dir.as_raw_fd(),
                    name_c.as_ptr(),
                )
            } != 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
        if renamed.is_err() {
            // SAFETY: valid fd and name
            unsafe { libc::unlinkat(dir.as_raw_fd(), part_c.as_ptr(), 0) };
        }
        renamed
    }

    pub(super) fn open_inside(root: &Path, folders: &[&OsStr], file: &OsStr) -> io::Result<File> {
        let dir = walk(root, folders, false)?;
        Ok(File::from(open_at(&dir, file, libc::O_RDONLY)?))
    }
}

#[cfg(windows)]
mod imp {
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use std::path::{Path, PathBuf};

    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileInformationByHandle, MOVEFILE_REPLACE_EXISTING,
        MoveFileExW, OPEN_EXISTING,
    };

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    /// Opens `path` itself, never what a link there points at, and shares it
    /// for reading and writing only: while it's open, nobody can rename or
    /// delete it, or swap it for something else
    fn open(path: &Path, access: u32, disposition: u32, flags: u32) -> io::Result<OwnedHandle> {
        // SAFETY: a NUL-terminated path; the handle is checked below
        let handle = unsafe {
            CreateFileW(
                wide(path).as_ptr(),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                disposition,
                flags | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: a new handle nobody else owns
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    fn attributes(handle: &OwnedHandle) -> io::Result<u32> {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: a valid handle and out struct
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(handle.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.dwFileAttributes)
    }

    fn not_a_link(handle: &OwnedHandle, want_directory: bool) -> io::Result<()> {
        let attributes = attributes(handle)?;
        if attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a link where a folder or file should be",
            ));
        }
        if (attributes & FILE_ATTRIBUTE_DIRECTORY != 0) != want_directory {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not the kind of entry expected",
            ));
        }
        Ok(())
    }

    /// Each folder below `root`, made if missing, held open
    fn walk(
        root: &Path,
        folders: &[&OsStr],
        create: bool,
    ) -> io::Result<(PathBuf, Vec<OwnedHandle>)> {
        let mut path = root.to_path_buf();
        let mut held = Vec::new();
        for name in folders {
            path.push(name);
            let opened = match open(
                &path,
                FILE_LIST_DIRECTORY,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
            ) {
                Err(err) if create && err.kind() == io::ErrorKind::NotFound => {
                    // SAFETY: a NUL-terminated path
                    if unsafe { CreateDirectoryW(wide(&path).as_ptr(), std::ptr::null()) } == 0 {
                        let err = io::Error::last_os_error();
                        if err.kind() != io::ErrorKind::AlreadyExists {
                            return Err(err);
                        }
                    }
                    open(
                        &path,
                        FILE_LIST_DIRECTORY,
                        OPEN_EXISTING,
                        FILE_FLAG_BACKUP_SEMANTICS,
                    )?
                }
                other => other?,
            };
            not_a_link(&opened, true)?;
            held.push(opened);
        }
        Ok((path, held))
    }

    pub(super) fn write_into(
        root: &Path,
        folders: &[&OsStr],
        name: &OsStr,
        content: &mut impl io::Read,
    ) -> io::Result<()> {
        let (dir, _held) = walk(root, folders, true)?;
        let part = dir.join(super::temporary_name());
        let mut file = File::from(open(
            &part,
            GENERIC_READ | GENERIC_WRITE,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
        )?);
        let written = io::copy(content, &mut file).and_then(|_| file.sync_all());
        drop(file);
        let target = dir.join(name);
        let renamed = written.and_then(|()| {
            // SAFETY: NUL-terminated paths; replaces whatever is at
            // `target`, a link included, without following it
            if unsafe {
                MoveFileExW(
                    wide(&part).as_ptr(),
                    wide(&target).as_ptr(),
                    MOVEFILE_REPLACE_EXISTING,
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
        if renamed.is_err() {
            let _ = std::fs::remove_file(&part);
        }
        renamed
    }

    pub(super) fn open_inside(root: &Path, folders: &[&OsStr], file: &OsStr) -> io::Result<File> {
        let (dir, _held) = walk(root, folders, false)?;
        let opened = open(
            &dir.join(file),
            GENERIC_READ,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
        )?;
        not_a_link(&opened, false)?;
        Ok(File::from(opened))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("polyio-confined-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A link to a folder: a symlink on Unix, a junction on Windows (which
    /// a sandboxed game can make without any privilege)
    fn link_folder(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        junction::create(target, link).unwrap();
    }

    #[test]
    fn copies_land_inside_and_replace_what_was_there() {
        let root = scratch("copy");
        let source = root.join("source.txt");
        std::fs::write(&source, b"picked").unwrap();
        let instance = root.join("instance");
        std::fs::create_dir_all(&instance).unwrap();

        let copy = copy_into(
            &instance,
            Path::new(".oneclient/imports"),
            OsStr::new("skin.png"),
            &source,
        )
        .unwrap();
        assert_eq!(copy, instance.join(".oneclient/imports/skin.png"));
        assert_eq!(std::fs::read(&copy).unwrap(), b"picked");
        // again: replaced, and no partial files left behind
        copy_into(
            &instance,
            Path::new(".oneclient/imports"),
            OsStr::new("skin.png"),
            &source,
        )
        .unwrap();
        assert_eq!(
            std::fs::read_dir(instance.join(".oneclient/imports"))
                .unwrap()
                .count(),
            1
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_folder_swapped_for_a_link_stops_the_copy() {
        let root = scratch("folder-link");
        let source = root.join("source.txt");
        std::fs::write(&source, b"picked").unwrap();
        let instance = root.join("instance");
        let outside = root.join("user-files");
        std::fs::create_dir_all(instance.join(".oneclient")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        link_folder(&outside, &instance.join(".oneclient/imports"));

        assert!(
            copy_into(
                &instance,
                Path::new(".oneclient/imports"),
                OsStr::new("autostart.desktop"),
                &source,
            )
            .is_err()
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        assert!(open_inside(&instance, Path::new(".oneclient/imports/autostart.desktop")).is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_link_is_replaced_not_written_through() {
        let root = scratch("file-link");
        let source = root.join("source.txt");
        std::fs::write(&source, b"picked").unwrap();
        let instance = root.join("instance");
        std::fs::create_dir_all(instance.join("imports")).unwrap();
        let victim = root.join("victim.txt");
        std::fs::write(&victim, b"untouched").unwrap();
        std::os::unix::fs::symlink(&victim, instance.join("imports/x.txt")).unwrap();

        // reading through it is refused; writing replaces the link itself
        assert!(open_inside(&instance, Path::new("imports/x.txt")).is_err());
        copy_into(
            &instance,
            Path::new("imports"),
            OsStr::new("x.txt"),
            &source,
        )
        .unwrap();
        assert_eq!(std::fs::read(&victim).unwrap(), b"untouched");
        assert_eq!(
            std::fs::read(instance.join("imports/x.txt")).unwrap(),
            b"picked"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn only_plain_names_below_the_root() {
        let root = scratch("names");
        let source = root.join("source.txt");
        std::fs::write(&source, b"x").unwrap();
        for (folder, name) in [("..", "a"), ("ok", "../a"), ("ok", "a/b")] {
            assert!(
                copy_into(&root, Path::new(folder), OsStr::new(name), &source).is_err(),
                "{folder} {name}"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
