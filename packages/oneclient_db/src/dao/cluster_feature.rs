use sqlx::SqlitePool;

#[derive(sqlx::FromRow)]
pub struct FeatureState {
    pub java_before: Option<String>,
    pub java_set: Option<String>,
    pub java_profile: Option<String>,
    pub loader_before: Option<i64>,
    pub loader_version_before: Option<String>,
    pub loader_set: Option<i64>,
    pub stage_before: Option<i64>,
    pub phase: String,
}

pub async fn get(pool: &SqlitePool, id: i64) -> Result<Option<FeatureState>, sqlx::Error> {
    sqlx::query_as("SELECT java_before, java_set, java_profile, loader_before, loader_version_before, loader_set, stage_before, phase FROM cluster_feature_state WHERE cluster_id = ?")
        .bind(id)
        .fetch_optional(pool)
        .await
}

pub async fn begin(pool: &SqlitePool, id: i64, state: &FeatureState) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO cluster_feature_state (cluster_id, java_before, java_profile, loader_before, loader_version_before, loader_set, stage_before) VALUES (?, ?, ?, ?, ?, ?, ?)")
        .bind(id)
        .bind(&state.java_before)
        .bind(&state.java_profile)
        .bind(state.loader_before)
        .bind(&state.loader_version_before)
        .bind(state.loader_set)
        .bind(state.stage_before)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO cluster_feature_existing_artifacts (cluster_id, hash, enabled) SELECT cluster_id, hash, enabled FROM cluster_artifacts WHERE cluster_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub async fn record_java(pool: &SqlitePool, id: i64, path: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE cluster_feature_state SET java_set = ? WHERE cluster_id = ?")
        .bind(path)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn existing_hashes(pool: &SqlitePool, id: i64) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT hash FROM cluster_feature_existing_artifacts WHERE cluster_id = ?")
        .bind(id)
        .fetch_all(pool)
        .await
}

pub async fn displace_package(
    pool: &SqlitePool,
    id: i64,
    bundle: &str,
    package: &str,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "INSERT OR IGNORE INTO cluster_feature_displaced_packages (cluster_id, bundle_name, package_id, previous_override)
         VALUES (?, ?, ?, (SELECT override_type FROM cluster_bundle_overrides WHERE cluster_id = ? AND bundle_name = ? AND package_id = ?))",
    )
    .bind(id)
    .bind(bundle)
    .bind(package)
    .bind(id)
    .bind(bundle)
    .bind(package)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO cluster_bundle_overrides (cluster_id, bundle_name, package_id, override_type)
         VALUES (?, ?, ?, 'disabled') ON CONFLICT DO UPDATE SET override_type = excluded.override_type",
    )
    .bind(id)
    .bind(bundle)
    .bind(package)
    .execute(&mut *tx)
    .await?;
    tx.commit().await
}

pub async fn finish(pool: &SqlitePool, id: i64) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(
        "UPDATE cluster_bundle_overrides AS overrides SET override_type = (
             SELECT previous_override FROM cluster_feature_displaced_packages AS displaced
             WHERE displaced.cluster_id = overrides.cluster_id AND displaced.bundle_name = overrides.bundle_name
               AND displaced.package_id = overrides.package_id
         ) WHERE overrides.cluster_id = ? AND overrides.override_type = 'disabled' AND EXISTS (
             SELECT 1 FROM cluster_feature_displaced_packages AS displaced
             WHERE displaced.cluster_id = overrides.cluster_id AND displaced.bundle_name = overrides.bundle_name
               AND displaced.package_id = overrides.package_id AND displaced.previous_override IS NOT NULL
         )",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "DELETE FROM cluster_bundle_overrides AS overrides WHERE overrides.cluster_id = ? AND overrides.override_type = 'disabled' AND EXISTS (
             SELECT 1 FROM cluster_feature_displaced_packages AS displaced
             WHERE displaced.cluster_id = overrides.cluster_id AND displaced.bundle_name = overrides.bundle_name
               AND displaced.package_id = overrides.package_id AND displaced.previous_override IS NULL
         )",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM cluster_feature_state WHERE cluster_id = ?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}

pub async fn record_bundle(pool: &SqlitePool, id: i64, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT OR IGNORE INTO cluster_feature_bundle_names (cluster_id, name) VALUES (?, ?)",
    )
    .bind(id)
    .bind(name)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn bundle_names(pool: &SqlitePool, id: i64) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar("SELECT name FROM cluster_feature_bundle_names WHERE cluster_id = ?")
        .bind(id)
        .fetch_all(pool)
        .await
}

pub async fn set_phase(pool: &SqlitePool, id: i64, phase: &str) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE cluster_feature_state SET phase = ? WHERE cluster_id = ?")
        .bind(phase)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn link_artifact(
    pool: &SqlitePool,
    id: i64,
    hash: &str,
    file_name: &str,
    bundle_name: &str,
    bundle_version: &str,
    package: &str,
) -> Result<bool, sqlx::Error> {
    let now = chrono::Utc::now().to_rfc3339();
    let mut tx = pool.begin().await?;
    let result = sqlx::query(
        "INSERT INTO cluster_artifacts
         (cluster_id, hash, cluster_file_name, bundle_name, bundle_version_id, package_id, installed_at, added_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(cluster_id, hash) DO NOTHING",
    )
    .bind(id)
    .bind(hash)
    .bind(file_name)
    .bind(bundle_name)
    .bind(bundle_version)
    .bind(package)
    .bind(&now)
    .bind(&now)
    .execute(&mut *tx)
    .await?;
    let linked = result.rows_affected() == 1;
    if linked {
        // The player's own copy of this file is gone: the new one is not theirs
        sqlx::query(
            "DELETE FROM cluster_feature_existing_artifacts WHERE cluster_id = ? AND hash = ?",
        )
        .bind(id)
        .bind(hash)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(linked)
}
