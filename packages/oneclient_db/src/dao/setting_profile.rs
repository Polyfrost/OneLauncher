use sqlx::SqlitePool;

use crate::DbError;
use crate::error::DbResult;
use crate::models::SettingProfileRow;

const GLOBAL_PROFILE_NAME: &str = "Global";

pub fn is_reserved_global_name(name: &str) -> bool {
    name == GLOBAL_PROFILE_NAME
}

pub async fn list_all(pool: &SqlitePool) -> DbResult<Vec<SettingProfileRow>> {
    list_all_on(pool, std::env::consts::OS).await
}

async fn list_all_on(pool: &SqlitePool, os: &str) -> DbResult<Vec<SettingProfileRow>> {
    let rows = sqlx::query_as!(
        SettingProfileRow,
        r#"
		SELECT p.name,
		       CASE WHEN o.os IS NULL THEN p.java_path ELSE o.java_path END AS java_path,
		       p.resolution, p.force_fullscreen, p.mem_max, p.launch_args, p.game_args,
		       CASE WHEN o.os IS NULL THEN p.launch_env ELSE o.launch_env END AS launch_env,
		       CASE WHEN o.os IS NULL THEN p.hook_pre ELSE o.hook_pre END AS hook_pre,
		       CASE WHEN o.os IS NULL THEN p.hook_wrapper ELSE o.hook_wrapper END AS hook_wrapper,
		       CASE WHEN o.os IS NULL THEN p.hook_post ELSE o.hook_post END AS hook_post,
		       p.os_extra, p.browser_update_mode, p.copy_mod_files
		FROM setting_profiles p
		LEFT JOIN setting_profile_os_commands o ON o.profile_name = p.name AND o.os = ?
		ORDER BY p.name ASC
		"#,
        os,
    )
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

pub async fn get_by_name(pool: &SqlitePool, name: &str) -> DbResult<Option<SettingProfileRow>> {
    get_by_name_on(pool, name, std::env::consts::OS).await
}

async fn get_by_name_on(
    pool: &SqlitePool,
    name: &str,
    os: &str,
) -> DbResult<Option<SettingProfileRow>> {
    let row = sqlx::query_as!(
        SettingProfileRow,
        r#"
		SELECT p.name,
		       CASE WHEN o.os IS NULL THEN p.java_path ELSE o.java_path END AS java_path,
		       p.resolution, p.force_fullscreen, p.mem_max, p.launch_args, p.game_args,
		       CASE WHEN o.os IS NULL THEN p.launch_env ELSE o.launch_env END AS launch_env,
		       CASE WHEN o.os IS NULL THEN p.hook_pre ELSE o.hook_pre END AS hook_pre,
		       CASE WHEN o.os IS NULL THEN p.hook_wrapper ELSE o.hook_wrapper END AS hook_wrapper,
		       CASE WHEN o.os IS NULL THEN p.hook_post ELSE o.hook_post END AS hook_post,
		       p.os_extra, p.browser_update_mode, p.copy_mod_files
		FROM setting_profiles p
		LEFT JOIN setting_profile_os_commands o ON o.profile_name = p.name AND o.os = ?
		WHERE p.name = ?
		"#,
        os,
        name,
    )
    .fetch_optional(pool)
    .await?;

    Ok(row)
}

pub async fn upsert(
    pool: &SqlitePool,
    row: &SettingProfileRow,
    shared: bool,
) -> Result<SettingProfileRow, DbError> {
    upsert_on(pool, row, std::env::consts::OS, shared).await
}

async fn upsert_on(
    pool: &SqlitePool,
    row: &SettingProfileRow,
    os: &str,
    shared: bool,
) -> Result<SettingProfileRow, DbError> {
    if row.name.is_empty() || is_reserved_global_name(&row.name) {
        return Err(DbError::InvalidValue {
            field: "name".into(),
            value: row.name.clone(),
        });
    }

    let mut tx = pool.begin().await?;

    sqlx::query!(
        r#"
		INSERT INTO setting_profiles (
			name, resolution, force_fullscreen, mem_max, launch_args, game_args,
			os_extra, browser_update_mode, copy_mod_files
		)
		VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
		ON CONFLICT(name) DO UPDATE SET
			resolution = excluded.resolution,
			force_fullscreen = excluded.force_fullscreen,
			mem_max = excluded.mem_max,
			launch_args = excluded.launch_args,
			game_args = excluded.game_args,
			os_extra = excluded.os_extra,
			browser_update_mode = excluded.browser_update_mode,
			copy_mod_files = excluded.copy_mod_files
		"#,
        &row.name,
        &row.resolution,
        row.force_fullscreen,
        row.mem_max,
        &row.launch_args,
        &row.game_args,
        &row.os_extra,
        &row.browser_update_mode,
        row.copy_mod_files,
    )
    .execute(&mut *tx)
    .await?;

    let per_os = shared
        || sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM setting_profile_os_commands) \
             OR EXISTS (SELECT 1 FROM java_versions WHERE (absolute_path LIKE '%.exe') <> ?)",
        )
        .bind(os == "windows")
        .fetch_one(&mut *tx)
        .await?;

    if per_os {
        sqlx::query!(
            r#"
		INSERT INTO setting_profile_os_commands (profile_name, os, java_path, hook_pre, hook_wrapper, hook_post, launch_env)
		VALUES (?, ?, ?, ?, ?, ?, ?)
		ON CONFLICT(profile_name, os) DO UPDATE SET
			java_path = excluded.java_path,
			hook_pre = excluded.hook_pre,
			hook_wrapper = excluded.hook_wrapper,
			hook_post = excluded.hook_post,
			launch_env = excluded.launch_env
		"#,
            &row.name,
            os,
            &row.java_path,
            &row.hook_pre,
            &row.hook_wrapper,
            &row.hook_post,
            &row.launch_env,
        )
        .execute(&mut *tx)
        .await?;
    } else {
        sqlx::query(
            "UPDATE setting_profiles SET java_path = ?, hook_pre = ?, hook_wrapper = ?, hook_post = ?, \
             launch_env = ? WHERE name = ?",
        )
        .bind(&row.java_path)
        .bind(&row.hook_pre)
        .bind(&row.hook_wrapper)
        .bind(&row.hook_post)
        .bind(&row.launch_env)
        .bind(&row.name)
        .execute(&mut *tx)
        .await?;
    }

    tx.commit().await?;

    get_by_name_on(pool, &row.name, os)
        .await?
        .ok_or(DbError::NotFound)
}

pub async fn start_blank_on_this_os(pool: &SqlitePool) -> Result<(), DbError> {
    start_blank_on(pool, std::env::consts::OS).await
}

async fn start_blank_on(pool: &SqlitePool, os: &str) -> Result<(), DbError> {
    sqlx::query(
        "INSERT OR IGNORE INTO setting_profile_os_commands (profile_name, os) \
         SELECT name, ? FROM setting_profiles",
    )
    .bind(os)
    .execute(pool)
    .await?;
    Ok(())
}

/// Copies the Java path, hooks and launch environment every OS saved for `from` onto `to`,
/// along with the shared ones an OS without its own row falls back to
pub async fn copy_os_commands(pool: &SqlitePool, from: &str, to: &str) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;

    sqlx::query(
        "UPDATE setting_profiles SET \
         (java_path, hook_pre, hook_wrapper, hook_post, launch_env) = \
         (SELECT java_path, hook_pre, hook_wrapper, hook_post, launch_env FROM setting_profiles WHERE name = ?) \
         WHERE name = ? AND EXISTS (SELECT 1 FROM setting_profiles WHERE name = ?)",
    )
    .bind(from)
    .bind(to)
    .bind(from)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT OR IGNORE INTO setting_profile_os_commands \
         (profile_name, os, java_path, hook_pre, hook_wrapper, hook_post, launch_env) \
         SELECT ?, os, java_path, hook_pre, hook_wrapper, hook_post, launch_env \
         FROM setting_profile_os_commands WHERE profile_name = ?",
    )
    .bind(to)
    .bind(from)
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn delete_by_name(pool: &SqlitePool, name: &str) -> Result<(), DbError> {
    let result = sqlx::query!(r#"DELETE FROM setting_profiles WHERE name = ?"#, name,)
        .execute(pool)
        .await?;

    if result.rows_affected() == 0 {
        return Err(DbError::NotFound);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    type Commands = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    );

    fn commands(row: &SettingProfileRow) -> Commands {
        (
            row.hook_pre.clone(),
            row.hook_wrapper.clone(),
            row.hook_post.clone(),
            row.launch_env.clone(),
        )
    }

    fn some(pre: &str, wrapper: &str, post: &str, env: &str) -> Commands {
        (
            Some(pre.into()),
            Some(wrapper.into()),
            Some(post.into()),
            Some(env.into()),
        )
    }

    async fn stored(pool: &SqlitePool, sql: &'static str) -> Commands {
        sqlx::query_as(sql).fetch_one(pool).await.expect("row")
    }

    #[tokio::test]
    async fn each_os_keeps_its_own_commands_and_never_touches_the_legacy_ones() {
        let pool = SqlitePool::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!().run(&pool).await.expect("migrations run");

        sqlx::query(
            "INSERT INTO setting_profiles (name, mem_max, hook_pre, hook_wrapper, hook_post, launch_env)
             VALUES ('Shared', 2048, 'legacy-pre', 'legacy-wrap', 'legacy-post', 'LEGACY=1')",
        )
        .execute(&pool)
        .await
        .expect("legacy profile");
        let legacy = some("legacy-pre", "legacy-wrap", "legacy-post", "LEGACY=1");

        for os in ["windows", "linux"] {
            let row = get_by_name_on(&pool, "Shared", os).await.unwrap().unwrap();
            assert_eq!(commands(&row), legacy, "{os} reads the legacy columns");
        }

        let mut row = get_by_name_on(&pool, "Shared", "windows")
            .await
            .unwrap()
            .unwrap();
        row.mem_max = Some(4096);
        (
            row.hook_pre,
            row.hook_wrapper,
            row.hook_post,
            row.launch_env,
        ) = some("win-pre.bat", "", "win-post.bat", "WIN=1");
        upsert_on(&pool, &row, "windows", true).await.unwrap();

        let mut row = get_by_name_on(&pool, "Shared", "linux")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.mem_max, Some(4096));
        assert_eq!(commands(&row), legacy, "linux has no row of its own yet");
        (
            row.hook_pre,
            row.hook_wrapper,
            row.hook_post,
            row.launch_env,
        ) = (None, Some("prime-run".into()), None, None);
        let saved = upsert_on(&pool, &row, "linux", true).await.unwrap();
        assert_eq!(
            commands(&saved),
            (None, Some("prime-run".into()), None, None),
            "NULL inherits, it does not fall back to the legacy columns"
        );

        assert_eq!(
            stored(
                &pool,
                "SELECT hook_pre, hook_wrapper, hook_post, launch_env FROM setting_profile_os_commands
                 WHERE profile_name = 'Shared' AND os = 'windows'"
            )
            .await,
            some("win-pre.bat", "", "win-post.bat", "WIN=1")
        );
        assert_eq!(
            stored(
                &pool,
                "SELECT hook_pre, hook_wrapper, hook_post, launch_env FROM setting_profiles
                 WHERE name = 'Shared'"
            )
            .await,
            legacy
        );
        let windows = get_by_name_on(&pool, "Shared", "windows")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            commands(&windows),
            some("win-pre.bat", "", "win-post.bat", "WIN=1")
        );
        assert_eq!(
            commands(&list_all_on(&pool, "macos").await.unwrap()[0]),
            legacy
        );

        let mut copy = get_by_name_on(&pool, "Shared", "windows")
            .await
            .unwrap()
            .unwrap();
        copy.name = "Shared (1)".into();
        upsert_on(&pool, &copy, "windows", true).await.unwrap();
        copy_os_commands(&pool, "Shared", "Shared (1)")
            .await
            .unwrap();
        assert_eq!(
            commands(
                &get_by_name_on(&pool, "Shared (1)", "macos")
                    .await
                    .unwrap()
                    .unwrap()
            ),
            legacy,
            "an OS with no row of its own still falls back to the copied shared commands"
        );
        assert_eq!(
            commands(
                &get_by_name_on(&pool, "Shared (1)", "linux")
                    .await
                    .unwrap()
                    .unwrap()
            ),
            (None, Some("prime-run".into()), None, None)
        );
        delete_by_name(&pool, "Shared (1)").await.unwrap();

        delete_by_name(&pool, "Shared").await.unwrap();
        let left: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM setting_profile_os_commands")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn an_unshared_folder_keeps_commands_where_older_builds_read_them() {
        let pool = SqlitePool::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!().run(&pool).await.expect("migrations run");
        sqlx::query("INSERT INTO setting_profiles (name) VALUES ('Own')")
            .execute(&pool)
            .await
            .unwrap();
        let mut row = get_by_name_on(&pool, "Own", "linux")
            .await
            .unwrap()
            .unwrap();
        let set = |row: &mut SettingProfileRow, to: &Commands| {
            (
                row.hook_pre,
                row.hook_wrapper,
                row.hook_post,
                row.launch_env,
            ) = to.clone();
        };

        let own = some("pre", "wrap", "post", "OWN=1");
        set(&mut row, &own);
        let saved = upsert_on(&pool, &row, "linux", false).await.unwrap();
        assert_eq!(commands(&saved), own);
        let legacy = "SELECT hook_pre, hook_wrapper, hook_post, launch_env FROM setting_profiles
                      WHERE name = 'Own'";
        assert_eq!(stored(&pool, legacy).await, own);

        upsert_on(&pool, &row, "windows", true).await.unwrap();
        let copy = some("copy-pre", "copy-wrap", "copy-post", "COPY=1");
        set(&mut row, &copy);
        let saved = upsert_on(&pool, &row, "linux", false).await.unwrap();
        assert_eq!(commands(&saved), copy);
        assert_eq!(
            stored(&pool, legacy).await,
            own,
            "a copy of a shared folder still keeps each OS apart"
        );
    }

    #[tokio::test]
    async fn an_os_that_joins_a_folder_inherits_no_commands_or_java() {
        let pool = SqlitePool::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!().run(&pool).await.expect("migrations run");
        let theirs = r"D:\OneClient\metadata\java\bin\javaw.exe";
        let ours = "/mnt/OneClient/metadata/java/bin/java";
        let add =
            |path| crate::dao::java::insert(&pool, path, 21, "21.0.1", "Zulu", "x64", true, 1);
        add(theirs).await.unwrap();
        sqlx::query(
            "INSERT INTO setting_profiles (name, java_path, hook_wrapper) VALUES ('Own', ?, 'wrap.exe')",
        )
        .bind(theirs)
        .execute(&pool)
        .await
        .unwrap();

        start_blank_on(&pool, "linux").await.unwrap();
        let mut row = get_by_name_on(&pool, "Own", "linux")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(row.java_path, None);
        assert_eq!(commands(&row), (None, None, None, None));

        add(ours).await.unwrap();
        row.java_path = Some(ours.into());
        row.hook_wrapper = Some("gamemoderun".into());
        upsert_on(&pool, &row, "linux", true).await.unwrap();
        start_blank_on(&pool, "linux").await.unwrap();
        let linux = get_by_name_on(&pool, "Own", "linux")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            linux.java_path.as_deref(),
            Some(ours),
            "joining again keeps it"
        );

        let windows = get_by_name_on(&pool, "Own", "windows")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(windows.java_path.as_deref(), Some(theirs));
        assert_eq!(windows.hook_wrapper.as_deref(), Some("wrap.exe"));

        crate::dao::java::delete_by_path(&pool, ours).await.unwrap();
        let linux = get_by_name_on(&pool, "Own", "linux")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(linux.java_path, None);
        assert_eq!(linux.hook_wrapper.as_deref(), Some("gamemoderun"));
    }
}
