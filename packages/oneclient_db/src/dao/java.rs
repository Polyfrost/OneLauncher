use sqlx::SqlitePool;

use crate::DbError;
use crate::models::JavaVersionRow;

#[allow(clippy::too_many_arguments)]
pub async fn insert(
    pool: &SqlitePool,
    absolute_path: &str,
    major: u32,
    version: &str,
    vendor: &str,
    os_arch: &str,
    is_jdk: bool,
    probe_version: u32,
) -> Result<JavaVersionRow, DbError> {
    sqlx::query_as!(
        JavaVersionRow,
        r#"
		INSERT INTO java_versions (absolute_path, major, version, vendor, os_arch, is_jdk, probe_version)
		VALUES (?, ?, ?, ?, ?, ?, ?)
		ON CONFLICT(absolute_path) DO UPDATE SET
			major = excluded.major,
			version = excluded.version,
			vendor = excluded.vendor,
			os_arch = excluded.os_arch,
			is_jdk = excluded.is_jdk,
			probe_version = excluded.probe_version
		RETURNING absolute_path, major, version, vendor, os_arch, is_jdk as "is_jdk: bool", probe_version
		"#,
        absolute_path,
        i64::from(major),
        version,
        vendor,
        os_arch,
        is_jdk,
        i64::from(probe_version),
    )
    .fetch_one(pool)
    .await
    .map_err(Into::into)
}

pub async fn get_by_path(
    pool: &SqlitePool,
    absolute_path: &str,
) -> Result<Option<JavaVersionRow>, DbError> {
    let row = sqlx::query_as!(
        JavaVersionRow,
        r#"
        SELECT absolute_path, major, version, vendor, os_arch, is_jdk as "is_jdk: bool", probe_version
        FROM java_versions
        WHERE absolute_path = ?
        "#,
        absolute_path,
    )
    .fetch_optional(pool)
    .await?;

    Ok(row)
}

pub async fn get_latest_by_major(
    pool: &SqlitePool,
    major: u32,
) -> Result<Option<JavaVersionRow>, DbError> {
    let row = sqlx::query_as!(
        JavaVersionRow,
        r#"
		SELECT absolute_path, major, version, vendor, os_arch, is_jdk as "is_jdk: bool", probe_version
		FROM java_versions
		WHERE major = ?
		ORDER BY version DESC
		LIMIT 1
		"#,
        i64::from(major)
    )
    .fetch_optional(pool)
    .await?;

    Ok(row)
}

pub async fn delete_by_path(pool: &SqlitePool, absolute_path: &str) -> Result<(), DbError> {
    let mut tx = pool.begin().await?;

    sqlx::query!(
        r#"
        UPDATE setting_profiles SET java_path = NULL WHERE java_path = ?
        "#,
        absolute_path,
    )
    .execute(&mut *tx)
    .await?;

    sqlx::query!(
        r#"
        DELETE FROM java_versions WHERE absolute_path = ?
        "#,
        absolute_path,
    )
    .execute(&mut *tx)
    .await?;

    tx.commit().await?;
    Ok(())
}

pub async fn retarget_profiles(pool: &SqlitePool, from: &str, to: &str) -> Result<u64, DbError> {
    let result = sqlx::query("UPDATE setting_profiles SET java_path = ? WHERE java_path = ?")
        .bind(to)
        .bind(from)
        .execute(pool)
        .await?;
    Ok(result.rows_affected())
}

pub async fn pinned_paths(pool: &SqlitePool) -> Result<Vec<String>, DbError> {
    Ok(sqlx::query_scalar(
        "SELECT DISTINCT java_path FROM setting_profiles WHERE java_path IS NOT NULL",
    )
    .fetch_all(pool)
    .await?)
}

pub async fn list_all(pool: &SqlitePool) -> Result<Vec<JavaVersionRow>, DbError> {
    let rows = sqlx::query_as!(
        JavaVersionRow,
        r#"
        SELECT absolute_path, major, version, vendor, os_arch, is_jdk as "is_jdk: bool", probe_version
        FROM java_versions
        ORDER BY major DESC, version DESC
        "#,
    )
    .fetch_all(pool)
    .await?;

    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn delete_clears_profile_reference() {
        let pool = SqlitePool::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!().run(&pool).await.expect("migrations run");

        insert(&pool, "/jdk/bin/java", 21, "21.0.1", "Zulu", "x64", true, 1)
            .await
            .expect("insert java");
        sqlx::query("INSERT INTO setting_profiles (name, java_path) VALUES ('p', '/jdk/bin/java')")
            .execute(&pool)
            .await
            .expect("insert profile");

        delete_by_path(&pool, "/jdk/bin/java")
            .await
            .expect("delete despite profile reference");

        let java_path: Option<String> =
            sqlx::query_scalar("SELECT java_path FROM setting_profiles WHERE name = 'p'")
                .fetch_one(&pool)
                .await
                .expect("profile kept");
        assert_eq!(java_path, None);
        assert!(get_by_path(&pool, "/jdk/bin/java").await.unwrap().is_none());
    }

    #[tokio::test]
    async fn retarget_moves_only_matching_profiles() {
        let pool = SqlitePool::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!().run(&pool).await.expect("migrations run");

        for path in ["/old/bin/java", "/new/bin/java", "/other/bin/java"] {
            insert(&pool, path, 21, "21.0.1", "Zulu", "x64", true, 1)
                .await
                .expect("insert java");
        }
        sqlx::query(
            "INSERT INTO setting_profiles (name, java_path) VALUES ('a', '/old/bin/java'), ('b', '/other/bin/java'), ('c', NULL)",
        )
        .execute(&pool)
        .await
        .expect("insert profiles");

        let moved = retarget_profiles(&pool, "/old/bin/java", "/new/bin/java")
            .await
            .expect("retarget");
        assert_eq!(moved, 1);

        let pins: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT name, java_path FROM setting_profiles ORDER BY name")
                .fetch_all(&pool)
                .await
                .expect("profiles");
        assert_eq!(
            pins,
            vec![
                ("a".into(), Some("/new/bin/java".into())),
                ("b".into(), Some("/other/bin/java".into())),
                ("c".into(), None),
            ]
        );
    }
}
