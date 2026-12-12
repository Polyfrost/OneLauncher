use std::collections::HashMap;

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

pub async fn set_host(pool: &SqlitePool, absolute_path: &str, host: &str) -> Result<(), DbError> {
    sqlx::query("UPDATE java_versions SET host = ? WHERE absolute_path = ?")
        .bind(host)
        .bind(absolute_path)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn host_of(pool: &SqlitePool, absolute_path: &str) -> Result<String, DbError> {
    let host: Option<String> =
        sqlx::query_scalar("SELECT host FROM java_versions WHERE absolute_path = ?")
            .bind(absolute_path)
            .fetch_optional(pool)
            .await?;
    Ok(host.unwrap_or_default())
}

pub async fn hosts(pool: &SqlitePool) -> Result<HashMap<String, String>, DbError> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT absolute_path, host FROM java_versions")
            .fetch_all(pool)
            .await?;
    Ok(rows.into_iter().collect())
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
    async fn host_is_kept_across_upserts() {
        let pool = SqlitePool::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!().run(&pool).await.expect("migrations run");

        insert(&pool, "/jdk/bin/java", 21, "21.0.1", "Zulu", "x64", true, 1)
            .await
            .unwrap();
        assert_eq!(host_of(&pool, "/jdk/bin/java").await.unwrap(), "");

        set_host(&pool, "/jdk/bin/java", "install-a").await.unwrap();
        insert(&pool, "/jdk/bin/java", 21, "21.0.2", "Zulu", "x64", true, 2)
            .await
            .unwrap();

        assert_eq!(host_of(&pool, "/jdk/bin/java").await.unwrap(), "install-a");
        assert_eq!(
            hosts(&pool)
                .await
                .unwrap()
                .get("/jdk/bin/java")
                .map(String::as_str),
            Some("install-a")
        );
    }
}
