use std::collections::HashMap;

use chrono::Utc;
use sqlx::{SqliteExecutor, SqlitePool};

use crate::models::{BundleTrackedArtifactRow, ClusterBundleOverrideRow, OverrideType};

pub async fn track_bundle_artifact(
    pool: &SqlitePool,
    cluster_id: i64,
    hash: &str,
    bundle_name: &str,
    bundle_version_id: &str,
    package_id: &str,
) -> Result<BundleTrackedArtifactRow, sqlx::Error> {
    let installed_at = Utc::now().to_rfc3339();
    sqlx::query_as!(
        BundleTrackedArtifactRow,
        r#"
        UPDATE cluster_artifacts
        SET
            bundle_name = ?,
            bundle_version_id = ?,
            package_id = ?,
            installed_at = ?
        WHERE cluster_id = ? AND hash = ?
        RETURNING
            cluster_id, hash, cluster_file_name, enabled,
            bundle_name, bundle_version_id, package_id, installed_at
        "#,
        bundle_name,
        bundle_version_id,
        package_id,
        installed_at,
        cluster_id,
        hash
    )
    .fetch_one(pool)
    .await
}

pub async fn clear_bundle_tracking(
    pool: &SqlitePool,
    cluster_id: i64,
    hash: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        UPDATE cluster_artifacts
        SET bundle_name = NULL, bundle_version_id = NULL, package_id = NULL, installed_at = NULL
        WHERE cluster_id = ? AND hash = ?
        "#,
        cluster_id,
        hash
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_bundle_tracked(
    pool: &SqlitePool,
    cluster_id: i64,
) -> Result<Vec<BundleTrackedArtifactRow>, sqlx::Error> {
    sqlx::query_as!(
        BundleTrackedArtifactRow,
        r#"
        SELECT
            cluster_id, hash, cluster_file_name, enabled,
            bundle_name, bundle_version_id, package_id, installed_at
        FROM cluster_artifacts
        WHERE cluster_id = ? AND bundle_name IS NOT NULL
        "#,
        cluster_id
    )
    .fetch_all(pool)
    .await
}

pub async fn get_bundle_tracked(
    pool: &SqlitePool,
    cluster_id: i64,
    hash: &str,
) -> Result<Option<BundleTrackedArtifactRow>, sqlx::Error> {
    sqlx::query_as!(
        BundleTrackedArtifactRow,
        r#"
        SELECT
            cluster_id, hash, cluster_file_name, enabled,
            bundle_name, bundle_version_id, package_id, installed_at
        FROM cluster_artifacts
        WHERE cluster_id = ? AND hash = ? AND bundle_name IS NOT NULL
        "#,
        cluster_id,
        hash
    )
    .fetch_optional(pool)
    .await
}

pub async fn has_bundle_tracked(pool: &SqlitePool, cluster_id: i64) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_scalar!(
        r#"
        SELECT 1 FROM cluster_artifacts
        WHERE cluster_id = ? AND bundle_name IS NOT NULL
        LIMIT 1
        "#,
        cluster_id
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.is_some())
}

pub async fn has_bundle_mapping_for_package(
    pool: &SqlitePool,
    cluster_id: i64,
    package_id: &str,
) -> Result<bool, sqlx::Error> {
    let row = sqlx::query_scalar!(
        r#"
        SELECT 1 FROM cluster_artifacts
        WHERE cluster_id = ? AND bundle_name IS NOT NULL AND package_id = ?
        LIMIT 1
        "#,
        cluster_id,
        package_id
    )
    .fetch_optional(pool)
    .await?;

    Ok(row.is_some())
}

/// A `disabled` row remembers the opt-in it replaces, see [`restore_disabled_opt_ins`]
pub async fn save_override(
    executor: impl SqliteExecutor<'_>,
    cluster_id: i64,
    bundle_name: &str,
    package_id: &str,
    override_type: OverrideType,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        INSERT INTO cluster_bundle_overrides (cluster_id, bundle_name, package_id, override_type)
        VALUES (?, ?, ?, ?)
        ON CONFLICT(cluster_id, bundle_name, package_id) DO UPDATE SET
            opted_in = excluded.override_type = 'disabled'
                AND (override_type = 'enabled' OR (override_type = 'disabled' AND opted_in)),
            override_type = excluded.override_type
        "#,
        cluster_id,
        bundle_name,
        package_id,
        override_type.as_str()
    )
    .execute(executor)
    .await?;
    Ok(())
}

pub async fn restore_disabled_opt_ins(
    pool: &SqlitePool,
    cluster_id: i64,
    package_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        UPDATE cluster_bundle_overrides
        SET override_type = 'enabled'
        WHERE cluster_id = ? AND package_id = ? AND override_type = 'disabled' AND opted_in
        "#,
        cluster_id,
        package_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn rename_override_package(
    pool: &SqlitePool,
    id: i64,
    package_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        UPDATE OR REPLACE cluster_bundle_overrides
        SET package_id = ?
        WHERE id = ?
        "#,
        package_id,
        id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn save_overrides(
    pool: &SqlitePool,
    cluster_id: i64,
    overrides: &[(String, String, OverrideType)],
) -> Result<(), sqlx::Error> {
    if overrides.is_empty() {
        return Ok(());
    }

    let mut tx = pool.begin().await?;
    for (bundle_name, package_id, override_type) in overrides {
        sqlx::query!(
            r#"
        INSERT INTO cluster_bundle_overrides (cluster_id, bundle_name, package_id, override_type)
        VALUES (?, ?, ?, ?)
        ON CONFLICT(cluster_id, bundle_name, package_id) DO UPDATE SET
            override_type = excluded.override_type
        "#,
            cluster_id,
            bundle_name,
            package_id,
            override_type.as_str()
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

pub async fn remove_override(
    pool: &SqlitePool,
    cluster_id: i64,
    bundle_name: &str,
    package_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        DELETE FROM cluster_bundle_overrides
        WHERE cluster_id = ? AND bundle_name = ? AND package_id = ?
        "#,
        cluster_id,
        bundle_name,
        package_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn clear_disabled_overrides(
    pool: &SqlitePool,
    cluster_id: i64,
    package_id: &str,
) -> Result<u64, sqlx::Error> {
    let result = sqlx::query!(
        r#"
        DELETE FROM cluster_bundle_overrides
        WHERE cluster_id = ? AND package_id = ? AND override_type = 'disabled'
        "#,
        cluster_id,
        package_id
    )
    .execute(pool)
    .await?;

    Ok(result.rows_affected())
}

/// Opt-in (`enabled`) rows are left alone they say the opposite thing
pub async fn clear_suppressing_overrides(
    pool: &SqlitePool,
    cluster_id: i64,
    package_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        DELETE FROM cluster_bundle_overrides
        WHERE cluster_id = ? AND package_id = ? AND override_type IN ('disabled', 'removed')
        "#,
        cluster_id,
        package_id
    )
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn list_overrides(
    pool: &SqlitePool,
    cluster_id: i64,
) -> Result<Vec<ClusterBundleOverrideRow>, sqlx::Error> {
    sqlx::query_as!(
        ClusterBundleOverrideRow,
        r#"
        SELECT id, cluster_id, bundle_name, package_id, override_type
        FROM cluster_bundle_overrides
        WHERE cluster_id = ?
        "#,
        cluster_id
    )
    .fetch_all(pool)
    .await
}

pub async fn list_type_opt_outs(
    pool: &SqlitePool,
    cluster_id: i64,
) -> Result<Vec<(String, i64)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"
        SELECT bundle_name, content_type
        FROM cluster_bundle_type_opt_outs
        WHERE cluster_id = ?
        "#,
        cluster_id
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.bundle_name, r.content_type))
        .collect())
}

pub async fn set_type_opt_out(
    pool: &SqlitePool,
    cluster_id: i64,
    bundle_name: &str,
    content_type: i64,
    opted_out: bool,
) -> Result<(), sqlx::Error> {
    if opted_out {
        sqlx::query!(
            r#"
            INSERT OR IGNORE INTO cluster_bundle_type_opt_outs (cluster_id, bundle_name, content_type)
            VALUES (?, ?, ?)
            "#,
            cluster_id,
            bundle_name,
            content_type
        )
        .execute(pool)
        .await?;
    } else {
        sqlx::query!(
            r#"
            DELETE FROM cluster_bundle_type_opt_outs
            WHERE cluster_id = ? AND bundle_name = ? AND content_type = ?
            "#,
            cluster_id,
            bundle_name,
            content_type
        )
        .execute(pool)
        .await?;
    }
    Ok(())
}

pub async fn list_bundle_choices(
    pool: &SqlitePool,
    cluster_id: i64,
) -> Result<Vec<(String, bool)>, sqlx::Error> {
    let rows = sqlx::query!(
        r#"
        SELECT bundle_name, accepted
        FROM cluster_bundle_choices
        WHERE cluster_id = ?
        "#,
        cluster_id
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| (r.bundle_name, r.accepted != 0))
        .collect())
}

pub async fn save_bundle_choices(
    pool: &SqlitePool,
    cluster_id: i64,
    choices: &[(String, bool)],
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for (bundle_name, accepted) in choices {
        sqlx::query!(
            r#"
            INSERT OR REPLACE INTO cluster_bundle_choices (cluster_id, bundle_name, accepted)
            VALUES (?, ?, ?)
            "#,
            cluster_id,
            bundle_name,
            accepted
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await
}

pub async fn predates_bundle_choices(
    pool: &SqlitePool,
    cluster_id: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"
        SELECT EXISTS (
            SELECT 1
            FROM clusters c, _sqlx_migrations m
            WHERE c.id = ? AND m.version = 20261005120000
                AND (c.created_at IS NULL OR datetime(c.created_at) < m.installed_on)
        )
        "#,
    )
    .bind(cluster_id)
    .fetch_one(pool)
    .await
}

/// `packages` go to the bundle that ships them now, and what is left of each of
/// `bundles` follows its new name. Rows already under the new name win
pub async fn move_to_bundles(
    pool: &SqlitePool,
    cluster_id: i64,
    packages: &[(String, String, String)],
    bundles: &HashMap<String, String>,
    mod_type: i64,
) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for (from, package_id, to) in packages {
        for statement in [
            "UPDATE OR IGNORE cluster_bundle_overrides SET bundle_name = ?4 \
             WHERE cluster_id = ?1 AND bundle_name = ?2 AND package_id = ?3",
            "DELETE FROM cluster_bundle_overrides \
             WHERE cluster_id = ?1 AND bundle_name = ?2 AND package_id = ?3",
            "UPDATE cluster_artifacts SET bundle_name = ?4 \
             WHERE cluster_id = ?1 AND bundle_name = ?2 AND package_id = ?3",
        ] {
            sqlx::query(statement)
                .bind(cluster_id)
                .bind(from)
                .bind(package_id)
                .bind(to)
                .execute(&mut *tx)
                .await?;
        }
    }
    for (from, to) in bundles {
        for statement in [
            "UPDATE OR IGNORE cluster_bundle_choices SET bundle_name = ?3 \
             WHERE cluster_id = ?1 AND bundle_name = ?2",
            "DELETE FROM cluster_bundle_choices WHERE cluster_id = ?1 AND bundle_name = ?2",
            "UPDATE OR IGNORE cluster_bundle_type_opt_outs SET bundle_name = ?3 \
             WHERE cluster_id = ?1 AND bundle_name = ?2",
            "DELETE FROM cluster_bundle_type_opt_outs WHERE cluster_id = ?1 AND bundle_name = ?2",
            "UPDATE OR IGNORE cluster_bundle_overrides SET bundle_name = ?3 \
             WHERE cluster_id = ?1 AND bundle_name = ?2",
            "DELETE FROM cluster_bundle_overrides WHERE cluster_id = ?1 AND bundle_name = ?2",
            "UPDATE cluster_artifacts SET bundle_name = ?3 \
             WHERE cluster_id = ?1 AND bundle_name = ?2 \
             AND hash IN (SELECT hash FROM artifacts WHERE content_type = ?4)",
        ] {
            sqlx::query(statement)
                .bind(cluster_id)
                .bind(from)
                .bind(to)
                .bind(mod_type)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await
}

pub async fn copy_bundle_choices(
    pool: &SqlitePool,
    source_cluster_id: i64,
    target_cluster_id: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query!(
        r#"
        INSERT OR IGNORE INTO cluster_bundle_choices (cluster_id, bundle_name, accepted)
        SELECT ?, bundle_name, accepted
        FROM cluster_bundle_choices
        WHERE cluster_id = ?
        "#,
        target_cluster_id,
        source_cluster_id
    )
    .execute(pool)
    .await?;
    Ok(())
}
