//! Snapshots taken before a migration

use std::path::{Path, PathBuf};

use crate::{DbError, DbPool};

pub const KEEP: usize = 5;

const SIDECARS: &[&str] = &["-wal", "-shm", "-journal"];

pub fn dir(database_path: &Path) -> PathBuf {
    database_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("backups")
}

fn stem(database_path: &Path) -> String {
    database_path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "database".to_owned())
}

fn timestamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S").to_string()
}

/// A consistent copy without blocking on the journal, unlike a file copy
pub async fn snapshot(pool: &DbPool, database_path: &Path) -> Result<PathBuf, DbError> {
    let dir = dir(database_path);
    std::fs::create_dir_all(&dir)?;

    let target = dir.join(format!("{}-{}.db", stem(database_path), timestamp()));

    sqlx::query("VACUUM INTO ?")
        .bind(target.to_string_lossy().as_ref())
        .execute(pool)
        .await?;

    Ok(target)
}

/// Newest first
pub fn list(database_path: &Path) -> Vec<PathBuf> {
    let prefix = format!("{}-", stem(database_path));

    let Ok(entries) = std::fs::read_dir(dir(database_path)) else {
        return Vec::new();
    };

    let mut found: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.ends_with(".db")
                        && name
                            .strip_prefix(&prefix)
                            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
                })
        })
        .collect();

    found.sort();
    found.reverse();
    found
}

pub fn prune(database_path: &Path, keep: usize) {
    for old in list(database_path).into_iter().skip(keep) {
        if let Err(err) = std::fs::remove_file(&old) {
            tracing::warn!(path = %old.display(), %err, "could not remove old snapshot");
        }
    }
}

/// Moves the live database into `backups/` and returns where it went. The
/// caller is left with no database at `database_path`, which is what both
/// restore and reset want before they continue.
pub fn set_aside(database_path: &Path) -> Result<Option<PathBuf>, DbError> {
    let sidecars: Vec<&str> = SIDECARS
        .iter()
        .copied()
        .filter(|suffix| sidecar(database_path, suffix).exists())
        .collect();
    let has_database = database_path.exists();

    if !has_database && sidecars.is_empty() {
        return Ok(None);
    }

    let dir = dir(database_path);
    std::fs::create_dir_all(&dir)?;

    let base = format!("{}-replaced-{}", stem(database_path), timestamp());
    let target = reserve(&dir, &base)?;

    let mut moves: Vec<(PathBuf, PathBuf)> = sidecars
        .iter()
        .map(|suffix| (sidecar(database_path, suffix), sidecar(&target, suffix)))
        .collect();
    if has_database {
        moves.push((database_path.to_path_buf(), target.clone()));
    }

    for (done, (from, to)) in moves.iter().enumerate() {
        if let Err(err) = std::fs::rename(from, to) {
            for (from, to) in moves[..done].iter().rev() {
                if let Err(err) = std::fs::rename(to, from) {
                    tracing::error!(
                        from = %to.display(),
                        to = %from.display(),
                        %err,
                        "could not move a set-aside database file back"
                    );
                }
            }
            let _ = std::fs::remove_file(&target);
            return Err(err.into());
        }
    }

    Ok(has_database.then_some(target))
}

fn reserve(dir: &Path, base: &str) -> Result<PathBuf, DbError> {
    for n in 0.. {
        let target = match n {
            0 => dir.join(format!("{base}.db")),
            n => dir.join(format!("{base}-{n}.db")),
        };
        if SIDECARS
            .iter()
            .any(|suffix| sidecar(&target, suffix).exists())
        {
            continue;
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(_) => return Ok(target),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err.into()),
        }
    }
    unreachable!("ran out of names")
}

fn sidecar(database_path: &Path, suffix: &str) -> PathBuf {
    let mut name = database_path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Puts `snapshot` back, keeping the current database in `backups/` first
pub fn restore(database_path: &Path, snapshot: &Path) -> Result<Option<PathBuf>, DbError> {
    let replaced = set_aside(database_path)?;
    std::fs::copy(snapshot, database_path)?;

    tracing::info!(
        snapshot = %snapshot.display(),
        "restored the database from a snapshot"
    );

    Ok(replaced)
}

/// Starts over. The old database is moved aside, never deleted, so it is
/// recoverable by hand afterwards.
pub fn reset(database_path: &Path) -> Result<Option<PathBuf>, DbError> {
    let replaced = set_aside(database_path)?;

    tracing::warn!(
        replaced = ?replaced.as_ref().map(|path| path.display().to_string()),
        "reset the database"
    );

    Ok(replaced)
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_tempfile::TempDir;
    use sqlx::SqlitePool;
    #[cfg(unix)]
    use sqlx::{
        Connection,
        sqlite::{SqliteConnectOptions, SqliteConnection, SqliteJournalMode},
    };

    async fn pool_at(path: &Path) -> SqlitePool {
        SqlitePool::connect(&format!("sqlite://{}?mode=rwc", path.display()))
            .await
            .expect("open sqlite")
    }

    #[tokio::test]
    async fn a_snapshot_is_a_usable_database() {
        let dir = TempDir::new().await.expect("tempdir");
        let db = dir.dir_path().join("user_data.db");

        let pool = pool_at(&db).await;
        sqlx::query("CREATE TABLE demo (id INTEGER PRIMARY KEY)")
            .execute(&pool)
            .await
            .expect("create");

        let snapshot = snapshot(&pool, &db).await.expect("snapshot");
        assert!(snapshot.exists());

        let restored = pool_at(&snapshot).await;
        let found: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE name = 'demo'")
                .fetch_optional(&restored)
                .await
                .expect("probe");
        assert!(found.is_some());
    }

    #[tokio::test]
    async fn restoring_keeps_the_replaced_database() {
        let dir = TempDir::new().await.expect("tempdir");
        let db = dir.dir_path().join("user_data.db");

        let pool = pool_at(&db).await;
        sqlx::query("CREATE TABLE before_snapshot (id INTEGER PRIMARY KEY)")
            .execute(&pool)
            .await
            .expect("create");
        let snapshot = snapshot(&pool, &db).await.expect("snapshot");

        sqlx::query("CREATE TABLE after_snapshot (id INTEGER PRIMARY KEY)")
            .execute(&pool)
            .await
            .expect("create");
        pool.close().await;

        let replaced = restore(&db, &snapshot).expect("restore").expect("moved");

        let now = pool_at(&db).await;
        let after: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE name = 'after_snapshot'")
                .fetch_optional(&now)
                .await
                .expect("probe");
        assert!(after.is_none(), "the snapshot should be what is live now");

        let kept = pool_at(&replaced).await;
        let after: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM sqlite_master WHERE name = 'after_snapshot'")
                .fetch_optional(&kept)
                .await
                .expect("probe");
        assert!(
            after.is_some(),
            "the replaced database must still be intact"
        );
    }

    #[tokio::test]
    async fn a_reset_moves_the_database_rather_than_deleting_it() {
        let dir = TempDir::new().await.expect("tempdir");
        let db = dir.dir_path().join("user_data.db");

        let pool = pool_at(&db).await;
        sqlx::query("CREATE TABLE demo (id INTEGER PRIMARY KEY)")
            .execute(&pool)
            .await
            .expect("create");
        pool.close().await;

        let moved = reset(&db).expect("reset").expect("moved");

        assert!(!db.exists());
        assert!(moved.exists());
    }

    #[tokio::test]
    async fn a_set_aside_file_is_not_offered_as_a_snapshot() {
        let dir = TempDir::new().await.expect("tempdir");
        let db = dir.dir_path().join("user_data.db");

        let pool = pool_at(&db).await;
        sqlx::query("CREATE TABLE demo (id INTEGER PRIMARY KEY)")
            .execute(&pool)
            .await
            .expect("create");
        let snapshot = snapshot(&pool, &db).await.expect("snapshot");
        pool.close().await;

        reset(&db).expect("reset");

        assert_eq!(list(&db), vec![snapshot]);
    }

    #[tokio::test]
    async fn setting_aside_moves_the_journal_files_with_the_database() {
        let dir = TempDir::new().await.expect("tempdir");
        let db = dir.dir_path().join("user_data.db");
        std::fs::write(&db, b"main").expect("write");
        std::fs::write(sidecar(&db, "-wal"), b"wal").expect("write");
        std::fs::write(sidecar(&db, "-shm"), b"shm").expect("write");

        let moved = set_aside(&db).expect("set aside").expect("moved");

        assert!(!db.exists());
        for suffix in SIDECARS {
            assert!(!sidecar(&db, suffix).exists(), "{suffix} left behind");
        }
        assert_eq!(std::fs::read(&moved).expect("read"), b"main");
        assert_eq!(
            std::fs::read(sidecar(&moved, "-wal")).expect("read"),
            b"wal"
        );
        assert_eq!(
            std::fs::read(sidecar(&moved, "-shm")).expect("read"),
            b"shm"
        );
        assert!(!sidecar(&moved, "-journal").exists());
    }

    #[tokio::test]
    async fn setting_aside_twice_never_pairs_a_database_with_an_older_wal() {
        let dir = TempDir::new().await.expect("tempdir");
        let db = dir.dir_path().join("user_data.db");
        std::fs::write(&db, b"first").expect("write");
        std::fs::write(sidecar(&db, "-wal"), b"first wal").expect("write");
        let first = set_aside(&db).expect("set aside").expect("moved");

        std::fs::write(&db, b"second").expect("write");
        let second = set_aside(&db).expect("set aside").expect("moved");

        assert_ne!(first, second);
        assert_eq!(std::fs::read(&first).expect("read"), b"first");
        assert_eq!(std::fs::read(&second).expect("read"), b"second");
        assert!(!sidecar(&second, "-wal").exists());
    }

    #[tokio::test]
    async fn a_stray_journal_is_moved_even_without_a_database() {
        let dir = TempDir::new().await.expect("tempdir");
        let db = dir.dir_path().join("user_data.db");
        std::fs::write(sidecar(&db, "-wal"), b"wal").expect("write");

        assert!(set_aside(&db).expect("set aside").is_none());
        assert!(!sidecar(&db, "-wal").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn the_replaced_database_keeps_writes_only_in_its_wal() {
        let dir = TempDir::new().await.expect("tempdir");
        let db = dir.dir_path().join("user_data.db");

        let options = SqliteConnectOptions::new()
            .filename(&db)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal);
        let mut live = SqliteConnection::connect_with(&options)
            .await
            .expect("open sqlite");
        sqlx::query("PRAGMA wal_autocheckpoint = 0")
            .execute(&mut live)
            .await
            .expect("no checkpoints");
        sqlx::query("CREATE TABLE demo (id INTEGER PRIMARY KEY)")
            .execute(&mut live)
            .await
            .expect("create");
        let snapshot = snapshot_with(&mut live, &db).await;
        sqlx::query("INSERT INTO demo (id) VALUES (42)")
            .execute(&mut live)
            .await
            .expect("insert");
        assert!(
            std::fs::metadata(sidecar(&db, "-wal")).expect("wal").len() > 0,
            "the insert must still be in the WAL"
        );

        let replaced = restore(&db, &snapshot).expect("restore").expect("moved");
        std::mem::forget(live);

        let kept = pool_at(&replaced).await;
        let found: Option<i64> = sqlx::query_scalar("SELECT id FROM demo WHERE id = 42")
            .fetch_optional(&kept)
            .await
            .expect("probe");
        assert_eq!(found, Some(42));

        let now = pool_at(&db).await;
        let found: Option<i64> = sqlx::query_scalar("SELECT id FROM demo WHERE id = 42")
            .fetch_optional(&now)
            .await
            .expect("probe");
        assert_eq!(
            found, None,
            "the old WAL must not leak into the restored copy"
        );
    }

    #[cfg(unix)]
    async fn snapshot_with(conn: &mut SqliteConnection, database_path: &Path) -> PathBuf {
        let target = dir(database_path).join(format!("{}-20260101-000000.db", stem(database_path)));
        std::fs::create_dir_all(target.parent().expect("parent")).expect("mkdir");
        sqlx::query("VACUUM INTO ?")
            .bind(target.to_string_lossy().as_ref())
            .execute(conn)
            .await
            .expect("vacuum into");
        target
    }

    #[tokio::test]
    async fn pruning_keeps_the_newest() {
        let dir = TempDir::new().await.expect("tempdir");
        let db = dir.dir_path().join("user_data.db");
        let backups = self::dir(&db);
        std::fs::create_dir_all(&backups).expect("mkdir");

        for stamp in ["20260101-000000", "20260102-000000", "20260103-000000"] {
            std::fs::write(backups.join(format!("user_data-{stamp}.db")), b"").expect("write");
        }

        prune(&db, 2);

        let left = list(&db);
        assert_eq!(left.len(), 2);
        assert!(
            left[0].ends_with("user_data-20260103-000000.db"),
            "the newest must survive"
        );
    }
}
