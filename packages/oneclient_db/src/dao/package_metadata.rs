use sqlx::{QueryBuilder, Sqlite, SqlitePool};

use crate::models::PackageMetadataRow;

pub async fn get_package_metadata_batch(
    pool: &SqlitePool,
    provider: i64,
    project_ids: &[String],
) -> Result<Vec<PackageMetadataRow>, sqlx::Error> {
    if project_ids.is_empty() {
        return Ok(Vec::new());
    }

    let mut builder: QueryBuilder<Sqlite> = QueryBuilder::new(
        "SELECT provider, project_id, name, summary, author, icon_url \
		 FROM package_metadata WHERE provider = ",
    );
    builder.push_bind(provider);
    builder.push(" AND project_id IN (");
    let mut separated = builder.separated(", ");
    for id in project_ids {
        separated.push_bind(id);
    }
    separated.push_unseparated(")");

    builder
        .build_query_as::<PackageMetadataRow>()
        .fetch_all(pool)
        .await
}

pub async fn list_stale_package_metadata(
    pool: &SqlitePool,
    provider: i64,
    project_ids: &[String],
    max_age_days: u32,
) -> Result<Vec<String>, sqlx::Error> {
    if project_ids.is_empty() {
        return Ok(Vec::new());
    }

    let mut builder: QueryBuilder<Sqlite> =
        QueryBuilder::new("SELECT project_id FROM package_metadata WHERE provider = ");
    builder.push_bind(provider);
    builder.push(" AND updated_at < datetime('now', ");
    builder.push_bind(format!("-{max_age_days} days"));
    builder.push(") AND project_id IN (");
    let mut separated = builder.separated(", ");
    for id in project_ids {
        separated.push_bind(id);
    }
    separated.push_unseparated(")");

    builder.build_query_scalar().fetch_all(pool).await
}

pub async fn touch_package_metadata(
    pool: &SqlitePool,
    provider: i64,
    project_ids: &[String],
) -> Result<u64, sqlx::Error> {
    if project_ids.is_empty() {
        return Ok(0);
    }

    let mut builder: QueryBuilder<Sqlite> = QueryBuilder::new(
        "UPDATE package_metadata SET updated_at = datetime('now') WHERE provider = ",
    );
    builder.push_bind(provider);
    builder.push(" AND project_id IN (");
    let mut separated = builder.separated(", ");
    for id in project_ids {
        separated.push_bind(id);
    }
    separated.push_unseparated(")");

    Ok(builder.build().execute(pool).await?.rows_affected())
}

pub async fn upsert_package_metadata(
    pool: &SqlitePool,
    provider: i64,
    project_id: &str,
    name: &str,
    summary: &str,
    author: &str,
    icon_url: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
		INSERT INTO package_metadata (provider, project_id, name, summary, author, icon_url, updated_at)
		VALUES (?, ?, ?, ?, ?, ?, datetime('now'))
		ON CONFLICT(provider, project_id) DO UPDATE SET
			name = excluded.name,
			summary = excluded.summary,
			author = excluded.author,
			icon_url = excluded.icon_url,
			updated_at = excluded.updated_at
		"#,
        provider,
        project_id,
        name,
        summary,
        author,
        icon_url
    )
    .execute(pool)
    .await?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool() -> SqlitePool {
        let pool = SqlitePool::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!("../oneclient_db/migrations")
            .run(&pool)
            .await
            .expect("migrations run");
        pool
    }

    async fn age(pool: &SqlitePool, project_id: &str, days: u32) {
        sqlx::query(
            "UPDATE package_metadata SET updated_at = datetime('now', ?) WHERE project_id = ?",
        )
        .bind(format!("-{days} days"))
        .bind(project_id)
        .execute(pool)
        .await
        .expect("age row");
    }

    #[tokio::test]
    async fn only_rows_past_the_age_are_stale_and_touching_freshens_them() {
        let pool = pool().await;
        for id in ["old", "new"] {
            upsert_package_metadata(&pool, 0, id, id, "", "a", None)
                .await
                .unwrap();
        }
        age(&pool, "old", 30).await;
        let ids = vec!["old".to_string(), "new".to_string(), "absent".to_string()];

        assert_eq!(
            list_stale_package_metadata(&pool, 0, &ids, 7)
                .await
                .unwrap(),
            vec!["old".to_string()]
        );
        assert!(
            list_stale_package_metadata(&pool, 1, &ids, 7)
                .await
                .unwrap()
                .is_empty()
        );

        assert_eq!(touch_package_metadata(&pool, 0, &ids).await.unwrap(), 2);
        assert!(
            list_stale_package_metadata(&pool, 0, &ids, 7)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
