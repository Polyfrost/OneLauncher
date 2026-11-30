use std::path::{Component, Path, PathBuf};

use chrono::{DateTime, Local};
use tokio::io::AsyncReadExt;

use super::properties::Properties;
use super::store::BACKUPS_DIR;
use crate::{LauncherError, LauncherResult};

#[derive(Debug, Clone, PartialEq)]
pub struct BackupInfo {
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
    pub created: DateTime<Local>,
}

pub async fn world_name(dir: &Path) -> String {
    Properties::read(dir).await.get_or("level-name", "world")
}

const DIMENSION_SUFFIXES: [&str; 3] = ["", "_nether", "_the_end"];

pub async fn world_folders(dir: &Path) -> LauncherResult<Vec<String>> {
    let name = world_name(dir).await;
    checked_world(&name)?;
    Ok(DIMENSION_SUFFIXES
        .iter()
        .map(|suffix| format!("{name}{suffix}"))
        .collect())
}

const RESERVED_FOLDERS: [&str; 9] = [
    BACKUPS_DIR,
    "mods",
    "plugins",
    "config",
    "libraries",
    "logs",
    "cache",
    "versions",
    "crash-reports",
];

fn checked_world(name: &str) -> LauncherResult<()> {
    let mut parts = Path::new(name).components();
    let plain = matches!(
        (parts.next(), parts.next()),
        (Some(Component::Normal(_)), None)
    );
    let reserved = name.starts_with('.')
        || RESERVED_FOLDERS
            .iter()
            .any(|folder| folder.eq_ignore_ascii_case(name));
    if plain && !reserved {
        Ok(())
    } else {
        Err(LauncherError::Server(format!(
            "level-name {name:?} must be a plain folder name the server does not use for anything else"
        )))
    }
}

pub async fn list_backups(dir: &Path) -> Vec<BackupInfo> {
    let mut out = Vec::new();
    let Ok(mut entries) = tokio::fs::read_dir(dir.join(BACKUPS_DIR)).await else {
        return out;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "zip") {
            continue;
        }
        let Ok(meta) = entry.metadata().await else {
            continue;
        };
        out.push(BackupInfo {
            name: entry
                .file_name()
                .to_string_lossy()
                .trim_end_matches(".zip")
                .to_string(),
            size: meta.len(),
            created: meta
                .modified()
                .map(DateTime::<Local>::from)
                .unwrap_or_else(|_| Local::now()),
            path,
        });
    }
    out.sort_by_key(|b| std::cmp::Reverse(b.created));
    out
}

/// Zips the world folder, then drops the oldest backups past `keep`
pub async fn create_backup(dir: &Path, keep: u32) -> LauncherResult<PathBuf> {
    create_backup_if(dir, keep, || true).await
}

pub async fn create_backup_if(
    dir: &Path,
    keep: u32,
    intact: impl Fn() -> bool,
) -> LauncherResult<PathBuf> {
    backup_keeping(dir, keep, None, intact).await
}

const STAMP: &str = "%Y-%m-%d_%H-%M-%S";

#[must_use]
pub fn is_own_backup(name: &str) -> bool {
    const STAMP_LEN: usize = "2026-11-15_13-00-00".len();
    let (Some(stamp), Some(rest)) = (name.get(..STAMP_LEN), name.get(STAMP_LEN..)) else {
        return false;
    };
    let counted = rest.is_empty()
        || rest
            .strip_prefix('-')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    counted && chrono::NaiveDateTime::parse_from_str(stamp, STAMP).is_ok()
}

async fn backup_keeping(
    dir: &Path,
    keep: u32,
    protect: Option<&Path>,
    intact: impl Fn() -> bool,
) -> LauncherResult<PathBuf> {
    let folders = world_folders(dir).await?;
    if !any_exists(dir, &folders).await? {
        return Err(LauncherError::Server(
            "there is no world to back up yet".into(),
        ));
    }
    let sources: Vec<PathBuf> = folders.iter().map(|f| dir.join(f)).collect();
    let files = tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        for source in sources.iter().filter(|s| s.is_dir()) {
            collect(source, &mut files)?;
        }
        Ok::<_, std::io::Error>(files)
    })
    .await
    .map_err(|e| LauncherError::Server(e.to_string()))??;

    let backups = dir.join(BACKUPS_DIR);
    tokio::fs::create_dir_all(&backups).await?;
    drop_unfinished(&backups).await;
    let (target, tmp, file) = reserve_target(
        &backups,
        &Local::now().format(STAMP).to_string(),
    )
    .await?;
    if let Err(err) = write_zip(dir, files, file).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(err);
    }
    if !intact() {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(LauncherError::Server(
            "the server stopped while the backup was running, no backup was made".into(),
        ));
    }
    tokio::fs::rename(&tmp, &target).await?;

    for old in list_backups(dir)
        .await
        .into_iter()
        .filter(|old| is_own_backup(&old.name))
        .skip(keep.max(1) as usize)
        .filter(|old| Some(old.path.as_path()) != protect)
    {
        let _ = tokio::fs::remove_file(old.path).await;
    }
    Ok(target)
}

async fn any_exists(dir: &Path, folders: &[String]) -> std::io::Result<bool> {
    for folder in folders {
        if tokio::fs::try_exists(dir.join(folder)).await? {
            return Ok(true);
        }
    }
    Ok(false)
}

async fn drop_unfinished(backups: &Path) {
    let Ok(mut entries) = tokio::fs::read_dir(backups).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        if name
            .to_str()
            .and_then(|name| name.strip_suffix(".zip.tmp"))
            .is_some_and(is_own_backup)
        {
            let _ = tokio::fs::remove_file(entry.path()).await;
        }
    }
}

async fn reserve_target(
    backups: &Path,
    stamp: &str,
) -> std::io::Result<(PathBuf, PathBuf, tokio::fs::File)> {
    let mut n = 1;
    loop {
        let name = if n == 1 {
            stamp.to_string()
        } else {
            format!("{stamp}-{n}")
        };
        n += 1;
        let target = backups.join(format!("{name}.zip"));
        if tokio::fs::try_exists(&target).await? {
            continue;
        }
        let tmp = backups.join(format!("{name}.zip.tmp"));
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        match options.open(&tmp).await {
            Ok(file) => return Ok((target, tmp, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
}

const WHOLE_FILE_LIMIT: u64 = 16 * 1024 * 1024;
const STREAM_CHUNK: usize = 256 * 1024;

async fn write_zip(dir: &Path, files: Vec<PathBuf>, file: tokio::fs::File) -> LauncherResult<()> {
    let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
    for path in files {
        // The server holds session.lock open on Windows, and it is meaningless in a copy
        if path.file_name().is_some_and(|n| n == "session.lock") {
            continue;
        }
        let unreadable = |err: std::io::Error| {
            LauncherError::Server(format!("could not read {}: {err}", path.display()))
        };
        let relative = entry_name(dir, &path)?;
        let meta = match tokio::fs::metadata(&path).await {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(unreadable(err)),
        };
        if meta.is_dir() {
            if !relative.is_empty() {
                let builder = entry_builder(format!("{relative}/"), &meta);
                writer
                    .write_entry_whole(builder, &[])
                    .await
                    .map_err(|e| LauncherError::Server(e.to_string()))?;
            }
            continue;
        }
        let mut source = match tokio::fs::File::open(&path).await {
            Ok(source) => source,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(unreadable(err)),
        };
        let mut bytes = Vec::new();
        (&mut source)
            .take(WHOLE_FILE_LIMIT)
            .read_to_end(&mut bytes)
            .await
            .map_err(unreadable)?;
        let builder = entry_builder(relative, &meta);
        if (bytes.len() as u64) < WHOLE_FILE_LIMIT {
            writer
                .write_entry_whole(builder, &bytes)
                .await
                .map_err(|e| LauncherError::Server(e.to_string()))?;
            continue;
        }
        let mut entry = writer
            .write_entry_stream(builder)
            .await
            .map_err(|e| LauncherError::Server(e.to_string()))?;
        let mut filled = bytes.len();
        while filled > 0 {
            futures_lite::AsyncWriteExt::write_all(&mut entry, &bytes[..filled]).await?;
            bytes.resize(STREAM_CHUNK, 0);
            filled = source.read(&mut bytes).await.map_err(unreadable)?;
        }
        entry
            .close()
            .await
            .map_err(|e| LauncherError::Server(e.to_string()))?;
    }
    let mut file = writer
        .close()
        .await
        .map_err(|e| LauncherError::Server(e.to_string()))?
        .into_inner();
    tokio::io::AsyncWriteExt::flush(&mut file).await?;
    file.sync_all().await?;
    Ok(())
}

fn entry_name(dir: &Path, path: &Path) -> LauncherResult<String> {
    path.strip_prefix(dir)
        .unwrap_or(path)
        .components()
        .map(|part| part.as_os_str().to_str())
        .collect::<Option<Vec<_>>>()
        .map(|parts| parts.join("/"))
        .ok_or_else(|| {
            LauncherError::Server(format!(
                "{} has a name that is not valid text, rename it to back up the world",
                path.display()
            ))
        })
}

fn entry_builder(name: String, meta: &std::fs::Metadata) -> async_zip::ZipEntryBuilder {
    let builder = async_zip::ZipEntryBuilder::new(name.into(), async_zip::Compression::Deflate);
    #[cfg(unix)]
    let builder = builder
        .unix_permissions(std::os::unix::fs::MetadataExt::mode(meta) as u16);
    #[cfg(not(unix))]
    let _ = meta;
    builder
}

pub async fn world_has_links(dir: &Path) -> LauncherResult<bool> {
    let roots: Vec<PathBuf> = world_folders(dir)
        .await?
        .into_iter()
        .map(|folder| dir.join(folder))
        .collect();
    let found = tokio::task::spawn_blocking(move || {
        for root in roots {
            match std::fs::symlink_metadata(&root) {
                Ok(meta) if meta.is_symlink() || holds_links(&root)? => return Ok(true),
                Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
                _ => {}
            }
        }
        Ok::<_, std::io::Error>(false)
    })
    .await
    .map_err(|e| LauncherError::Server(e.to_string()))??;
    Ok(found)
}

fn holds_links(dir: &Path) -> std::io::Result<bool> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() || kind.is_dir() && holds_links(&entry.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    collect_inside(dir, &mut Vec::new(), out)
}

fn collect_inside(
    dir: &Path,
    parents: &mut Vec<PathBuf>,
    out: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    let real = std::fs::canonicalize(dir)?;
    if parents.contains(&real) {
        return Ok(());
    }
    parents.push(real);
    out.push(dir.to_path_buf());
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let mut kind = entry.file_type()?;
        if kind.is_symlink() {
            kind = match std::fs::metadata(&path) {
                Ok(meta) => meta.file_type(),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };
        }
        if kind.is_dir() {
            collect_inside(&path, parents, out)?;
        } else if kind.is_file() {
            out.push(path);
        }
    }
    parents.pop();
    Ok(())
}

/// Replaces the world with the one in the backup, only while the server is stopped
pub async fn restore_backup(dir: &Path, backup: &Path, keep: u32) -> LauncherResult<()> {
    let staging = dir.join(".restore");
    let _ = tokio::fs::remove_dir_all(&staging).await;
    let result = async {
        let builder = tokio::fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            let mut private = builder;
            private.mode(0o700);
            private
        };
        builder.create(&staging).await?;
        let own = backup
            .file_stem()
            .and_then(|name| name.to_str())
            .is_some_and(is_own_backup);
        if cfg!(unix) && own {
            polyio::extract_zip_exact(backup, &staging).await?;
        } else {
            polyio::extract_zip(backup, &staging).await?;
        }
        let base = backup_base(worlds_in(&staging).await?, &world_name(dir).await)?;
        if any_exists(dir, &world_folders(dir).await?).await? {
            backup_keeping(dir, keep, Some(backup), || true).await?;
        }
        swap_in_backup(dir, &staging, &base).await
    }
    .await;
    let _ = tokio::fs::remove_dir_all(&staging).await;
    result
}

async fn worlds_in(staging: &Path) -> std::io::Result<Vec<String>> {
    let mut found = Vec::new();
    let mut entries = tokio::fs::read_dir(staging).await?;
    while let Some(entry) = entries.next_entry().await? {
        let is_world = ["level.dat", "level.dat_old"]
            .iter()
            .any(|file| entry.path().join(file).is_file());
        if is_world {
            found.push(entry.file_name().to_string_lossy().to_string());
        }
    }
    Ok(found)
}

fn backup_base(worlds: Vec<String>, current: &str) -> LauncherResult<String> {
    let ours = DIMENSION_SUFFIXES
        .iter()
        .any(|suffix| worlds.contains(&format!("{current}{suffix}")));
    if ours {
        return Ok(current.to_string());
    }
    let mut mains = worlds
        .into_iter()
        .filter(|n| !n.ends_with("_nether") && !n.ends_with("_the_end"));
    match (mains.next(), mains.next()) {
        (Some(base), None) => Ok(base),
        (None, _) => Err(LauncherError::Server(
            "the backup has no world folder with a level.dat in it".into(),
        )),
        (Some(_), Some(_)) => Err(LauncherError::Server(
            "the backup has several worlds in it and none is named like this server's world".into(),
        )),
    }
}

async fn swap_in_backup(dir: &Path, staging: &Path, base: &str) -> LauncherResult<()> {
    let whole = tokio::fs::try_exists(staging.join(base)).await?;
    let mut moves = Vec::new();
    for (suffix, target) in DIMENSION_SUFFIXES.iter().zip(world_folders(dir).await?) {
        let from = staging.join(format!("{base}{suffix}"));
        let from = tokio::fs::try_exists(&from)
            .await
            .unwrap_or(false)
            .then_some(from);
        if from.is_none() && !whole {
            continue;
        }
        moves.push((from, dir.join(&target), dir.join(format!(".{target}-replaced"))));
    }

    let mut set_aside = Vec::new();
    let mut moved_in = Vec::new();
    let result = async {
        for (_, to, aside) in &moves {
            if tokio::fs::try_exists(to).await? {
                let _ = tokio::fs::remove_dir_all(aside).await;
                tokio::fs::rename(to, aside).await?;
                set_aside.push((aside.clone(), to.clone()));
            }
        }
        for (from, to, _) in &moves {
            let Some(from) = from else { continue };
            tokio::fs::rename(from, to).await?;
            moved_in.push(to.clone());
        }
        Ok::<_, std::io::Error>(())
    }
    .await;

    if let Err(err) = result {
        for to in &moved_in {
            let _ = tokio::fs::remove_dir_all(to).await;
        }
        for (aside, to) in &set_aside {
            let _ = tokio::fs::rename(aside, to).await;
        }
        return Err(err.into());
    }
    for (aside, _) in &set_aside {
        let _ = tokio::fs::remove_dir_all(aside).await;
    }
    Ok(())
}

/// Backs the world up then deletes it so the next start generates a new one
pub async fn reset_world(dir: &Path, keep: u32) -> LauncherResult<()> {
    let folders = world_folders(dir).await?;
    if !tokio::fs::try_exists(dir.join(&folders[0]))
        .await
        .unwrap_or(false)
    {
        return Ok(());
    }
    create_backup(dir, keep).await?;
    for folder in &folders {
        let path = dir.join(folder);
        if tokio::fs::try_exists(&path).await.unwrap_or(false) {
            tokio::fs::remove_dir_all(&path).await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        backup_base, checked_world, create_backup, create_backup_if, is_own_backup, list_backups,
        reserve_target, reset_world, restore_backup,
    };

    #[test]
    fn only_names_the_launcher_writes_count_as_its_backups() {
        assert!(is_own_backup("2026-11-15_13-00-00"));
        assert!(is_own_backup("2026-11-15_13-00-00-12"));
        assert!(!is_own_backup("2026-11-15-13-00-00"));
        assert!(!is_own_backup("2026-11-15_13-00-00-"));
        assert!(!is_own_backup("2026-11-15_13-00-00-old"));
        assert!(!is_own_backup("world_2026-11-15_13-00-00"));
        assert!(!is_own_backup("2026-99-15_13-00-00"));
        assert!(!is_own_backup(""));
        assert!(!is_own_backup(&"\u{e9}".repeat(10)));
    }

    #[tokio::test]
    async fn pruning_and_reset_keep_foreign_zips_and_a_readable_backup() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let level = dir.join("world").join("level.dat");
        tokio::fs::create_dir_all(dir.join("world")).await.unwrap();
        tokio::fs::create_dir_all(dir.join("backups")).await.unwrap();
        tokio::fs::write(&level, b"first").await.unwrap();
        let foreign = dir.join("backups").join("2026-01-01-00-00-00.zip");
        tokio::fs::write(&foreign, b"theirs").await.unwrap();

        let unfinished = dir.join("backups").join("2026-01-01_00-00-00.zip.tmp");
        tokio::fs::write(&unfinished, b"half").await.unwrap();

        let kept = create_backup(dir, 1).await.unwrap();
        assert!(!unfinished.exists());
        assert!(create_backup_if(dir, 1, || false).await.is_err());
        assert!(kept.is_file());

        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        tokio::fs::write(&level, b"second").await.unwrap();
        reset_world(dir, 1).await.unwrap();

        assert!(!level.exists());
        assert!(!kept.exists());
        assert_eq!(tokio::fs::read(&foreign).await.unwrap(), b"theirs");
        let backups = list_backups(dir).await;
        assert_eq!(backups.len(), 2);
        let own = backups.iter().find(|b| is_own_backup(&b.name)).unwrap();
        let check = dir.join("check");
        polyio::extract_zip(&own.path, &check).await.unwrap();
        assert_eq!(
            tokio::fs::read(check.join("world").join("level.dat")).await.unwrap(),
            b"second"
        );
        assert_eq!(std::fs::read_dir(dir.join("backups")).unwrap().count(), 2);
    }

    #[tokio::test]
    async fn backups_in_the_same_second_get_their_own_file() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let stamp = "2026-11-15_13-00-00";
        let (first, first_tmp, _) = reserve_target(dir, stamp).await.unwrap();
        assert_eq!(first, dir.join(format!("{stamp}.zip")));
        let (second, second_tmp, _) = reserve_target(dir, stamp).await.unwrap();
        assert_eq!(second, dir.join(format!("{stamp}-2.zip")));
        assert_ne!(first_tmp, second_tmp);
        polyio::write(&dir.join(format!("{stamp}-3.zip")), b"zip")
            .await
            .unwrap();
        let (third, ..) = reserve_target(dir, stamp).await.unwrap();
        assert_eq!(third, dir.join(format!("{stamp}-4.zip")));
    }

    #[tokio::test]
    async fn restore_brings_the_world_back_and_backs_up_the_replaced_one() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let level = dir.join("world").join("level.dat");
        tokio::fs::create_dir_all(dir.join("world")).await.unwrap();
        tokio::fs::write(&level, b"original").await.unwrap();
        let backup = create_backup(dir, 10).await.unwrap();

        tokio::fs::write(&level, b"modified").await.unwrap();
        restore_backup(dir, &backup, 10).await.unwrap();
        assert_eq!(tokio::fs::read(&level).await.unwrap(), b"original");

        let backups = list_backups(dir).await;
        assert_eq!(backups.len(), 2);
        let safety = backups.iter().find(|b| b.path != backup).unwrap();
        let check = dir.join("check");
        polyio::extract_zip(&safety.path, &check).await.unwrap();
        assert_eq!(
            tokio::fs::read(check.join("world").join("level.dat"))
                .await
                .unwrap(),
            b"modified"
        );
    }

    #[tokio::test]
    async fn restore_keeps_its_backup_and_drops_dimensions_the_backup_lacks() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        tokio::fs::create_dir_all(dir.join("world")).await.unwrap();
        tokio::fs::write(dir.join("world").join("level.dat"), b"original")
            .await
            .unwrap();
        let backup = create_backup(dir, 1).await.unwrap();

        tokio::fs::create_dir_all(dir.join("world_nether")).await.unwrap();
        restore_backup(dir, &backup, 1).await.unwrap();

        assert!(backup.is_file());
        assert!(!dir.join("world_nether").exists());
        assert!(!dir.join(".world_nether-replaced").exists());
    }

    #[test]
    fn level_name_must_stay_inside_the_server_folder() {
        assert!(checked_world("world").is_ok());
        assert!(checked_world("my world").is_ok());
        assert!(checked_world("..").is_err());
        assert!(checked_world("a/b").is_err());
        assert!(checked_world("/etc").is_err());
        assert!(checked_world("").is_err());
        assert!(checked_world("backups").is_err());
        assert!(checked_world("Mods").is_err());
        assert!(checked_world("plugins").is_err());
        assert!(checked_world(".restore").is_err());
        assert!(checked_world(".hidden").is_err());
        assert!(checked_world("world_backups").is_ok());
    }

    #[test]
    fn restore_finds_the_overworld_beside_paper_dimensions() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let base = |n: &[&str]| backup_base(names(n), "world").ok();
        assert_eq!(
            base(&["world_the_end", "world_nether", "world"]).as_deref(),
            Some("world")
        );
        assert_eq!(base(&["old_nether", "old"]).as_deref(), Some("old"));
        assert_eq!(base(&["old", "other", "world"]).as_deref(), Some("world"));
        assert_eq!(base(&["world_nether"]).as_deref(), Some("world"));
        assert_eq!(base(&["old", "other"]), None);
        assert_eq!(base(&["old_nether"]), None);
        assert_eq!(base(&[]), None);
    }

    #[tokio::test]
    async fn restore_only_touches_worlds_the_zip_really_holds() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let pack = async |name: &str, files: &[&str]| {
            let root = dir.join(name);
            for file in files {
                let path = root.join(file);
                tokio::fs::create_dir_all(path.parent().unwrap()).await.unwrap();
                tokio::fs::write(&path, b"zip").await.unwrap();
            }
            let mut found = Vec::new();
            super::collect(&root, &mut found).unwrap();
            let zip = dir.join(format!("{name}.zip"));
            let out = tokio::fs::File::create(&zip).await.unwrap();
            super::write_zip(&root, found, out).await.unwrap();
            zip
        };
        let mixed = pack("mixed", &["config/a.txt", "world/level.dat"]).await;
        let contents = pack("contents", &["level.dat", "region/r.0.0.mca"]).await;
        let wrapped = pack("wrapped", &["outer/world/level.dat"]).await;
        let nether = pack("nether", &["world_nether/level.dat"]).await;

        let level = dir.join("world").join("level.dat");
        let nether_level = dir.join("world_nether").join("level.dat");
        tokio::fs::create_dir_all(dir.join("world")).await.unwrap();
        tokio::fs::write(&level, b"mine").await.unwrap();
        for bad in [&contents, &wrapped] {
            assert!(restore_backup(dir, bad, 10).await.is_err());
        }
        assert!(list_backups(dir).await.is_empty());

        restore_backup(dir, &nether, 10).await.unwrap();
        assert_eq!(tokio::fs::read(&level).await.unwrap(), b"mine");
        assert_eq!(tokio::fs::read(&nether_level).await.unwrap(), b"zip");

        tokio::fs::remove_dir_all(dir.join("world")).await.unwrap();
        let before = list_backups(dir).await.len();
        restore_backup(dir, &mixed, 10).await.unwrap();
        assert_eq!(tokio::fs::read(&level).await.unwrap(), b"zip");
        assert!(!dir.join("world").join("a.txt").exists());
        assert!(!nether_level.exists());
        assert_eq!(list_backups(dir).await.len(), before + 1);
    }

    #[tokio::test]
    async fn linked_folders_are_backed_up_once_and_survive_a_restore() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let (world, elsewhere) = (dir.join("world"), dir.join("elsewhere"));
        std::fs::create_dir_all(&world).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(world.join("level.dat"), b"level").unwrap();
        std::fs::write(elsewhere.join("r.0.0.mca"), b"region").unwrap();
        let link = |target: &std::path::Path, at: &std::path::Path| {
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, at).unwrap();
            #[cfg(windows)]
            assert!(
                std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(at)
                    .arg(target)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        link(&elsewhere, &world.join("region"));
        link(&world, &world.join("loop"));
        link(&dir.join("missing"), &world.join("dangling"));

        let backup = create_backup(dir, 10).await.unwrap();
        assert!(super::world_has_links(dir).await.unwrap());
        restore_backup(dir, &backup, 10).await.unwrap();
        assert!(!super::world_has_links(dir).await.unwrap());

        let restored = world.join("region").join("r.0.0.mca");
        assert_eq!(std::fs::read(restored).unwrap(), b"region");
        assert!(!world.join("loop").exists());
        assert!(elsewhere.join("r.0.0.mca").is_file());
    }

    #[tokio::test]
    async fn a_linked_world_folder_counts_as_a_link() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let (world, elsewhere) = (dir.join("world"), dir.join("elsewhere"));
        assert!(!super::world_has_links(dir).await.unwrap());
        std::fs::create_dir_all(&elsewhere).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&elsewhere, &world).unwrap();
        #[cfg(windows)]
        assert!(
            std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(&world)
                .arg(&elsewhere)
                .status()
                .unwrap()
                .success()
        );
        assert!(super::world_has_links(dir).await.unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn unix_modes_and_names_survive_a_restore() {
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::fs::PermissionsExt;

        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let world = dir.join("world");
        let mode = |path: &std::path::Path| {
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777
        };
        let set = |path: &std::path::Path, mode: u32| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        std::fs::create_dir_all(world.join("private")).unwrap();
        let files = [
            ("level.dat", 0o600),
            ("run.sh", 0o755),
            ("locked", 0o400),
            ("a\\b", 0o644),
            ("a:b", 0o640),
            ("ab", 0o600),
            ("private/inside", 0o644),
        ];
        for (name, mode) in files {
            std::fs::write(world.join(name), name).unwrap();
            set(&world.join(name), mode);
        }
        set(&world.join("private"), 0o700);

        let backup = create_backup(dir, 10).await.unwrap();
        assert_eq!(mode(&backup), 0o600);
        restore_backup(dir, &backup, 10).await.unwrap();
        for (name, expected) in files {
            let path = world.join(name);
            assert_eq!(std::fs::read(&path).unwrap(), name.as_bytes(), "{name}");
            assert_eq!(mode(&path), expected, "{name}");
        }
        assert_eq!(mode(&world.join("private")), 0o700);

        let bad = dir.join(std::ffi::OsStr::from_bytes(b"world/\xff"));
        assert!(super::entry_name(dir, &bad).is_err());
    }

    #[tokio::test]
    async fn big_files_are_streamed_and_restored_unchanged() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let world = dir.join("world");
        tokio::fs::create_dir_all(&world).await.unwrap();
        tokio::fs::write(world.join("level.dat"), b"level").await.unwrap();
        let limit = super::WHOLE_FILE_LIMIT as usize;
        let bytes = |len: usize| (0..len).map(|i| (i / 7 % 251) as u8).collect::<Vec<_>>();
        let sizes = [0, limit - 1, limit, limit + super::STREAM_CHUNK + 5];
        for len in sizes {
            tokio::fs::write(world.join(len.to_string()), bytes(len)).await.unwrap();
        }
        let backup = create_backup(dir, 10).await.unwrap();
        tokio::fs::remove_dir_all(&world).await.unwrap();
        restore_backup(dir, &backup, 10).await.unwrap();
        for len in sizes {
            let restored = tokio::fs::read(world.join(len.to_string())).await.unwrap();
            assert!(restored == bytes(len), "{len}");
        }
    }
}
