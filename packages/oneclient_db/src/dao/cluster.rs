use chrono::Utc;
use sqlx::SqlitePool;

use crate::models::{ClusterPatch, ClusterRow, NewCluster};

pub async fn get_by_id(pool: &SqlitePool, id: i64) -> Result<Option<ClusterRow>, sqlx::Error> {
    sqlx::query_as!(
        ClusterRow,
        r#"
		SELECT
			id, name, folder_name, setting_profile_name, mc_version, mc_loader,
			stage, mc_loader_version, created_at, last_played, overall_played, linked_modpack_hash,
			kind, user_created, description, tags, cover_path, takes_bundles
		FROM clusters
		WHERE id = ?
		"#,
        id
    )
    .fetch_optional(pool)
    .await
}

pub async fn get_by_folder_name(
    pool: &SqlitePool,
    folder_name: &str,
) -> Result<Option<ClusterRow>, sqlx::Error> {
    sqlx::query_as!(
        ClusterRow,
        r#"
		SELECT
			id, name, folder_name, setting_profile_name, mc_version, mc_loader,
			stage, mc_loader_version, created_at, last_played, overall_played, linked_modpack_hash,
			kind, user_created, description, tags, cover_path, takes_bundles
		FROM clusters
		WHERE folder_name = ?
		"#,
        folder_name
    )
    .fetch_optional(pool)
    .await
}

pub async fn list_all(pool: &SqlitePool) -> Result<Vec<ClusterRow>, sqlx::Error> {
    sqlx::query_as!(
        ClusterRow,
        r#"
		SELECT
			id, name, folder_name, setting_profile_name, mc_version, mc_loader,
			stage, mc_loader_version, created_at, last_played, overall_played, linked_modpack_hash,
			kind, user_created, description, tags, cover_path, takes_bundles
		FROM clusters
		ORDER BY last_played IS NULL, last_played DESC, name ASC
		"#
    )
    .fetch_all(pool)
    .await
}

pub async fn find_by_version_loader(
    pool: &SqlitePool,
    mc_version: &str,
    mc_loader: i64,
) -> Result<Option<ClusterRow>, sqlx::Error> {
    sqlx::query_as!(
        ClusterRow,
        r#"
		SELECT
			id, name, folder_name, setting_profile_name, mc_version, mc_loader,
			stage, mc_loader_version, created_at, last_played, overall_played, linked_modpack_hash,
			kind, user_created, description, tags, cover_path, takes_bundles
		FROM clusters
		WHERE mc_version = ? AND mc_loader = ? AND user_created = 0
		LIMIT 1
		"#,
        mc_version,
        mc_loader
    )
    .fetch_optional(pool)
    .await
}

pub async fn dismiss_provision(
    pool: &SqlitePool,
    mc_version: &str,
    mc_loader: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT OR IGNORE INTO dismissed_provisions (mc_version, mc_loader) VALUES (?, ?)")
        .bind(mc_version)
        .bind(mc_loader)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn is_provision_dismissed(
    pool: &SqlitePool,
    mc_version: &str,
    mc_loader: i64,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM dismissed_provisions WHERE mc_version = ? AND mc_loader = ?",
    )
    .bind(mc_version)
    .bind(mc_loader)
    .fetch_optional(pool)
    .await
    .map(|row| row.is_some())
}

pub async fn insert(pool: &SqlitePool, new: &NewCluster<'_>) -> Result<ClusterRow, sqlx::Error> {
    let created_at = Utc::now().to_rfc3339();

    sqlx::query_as!(
        ClusterRow,
        r#"
		INSERT INTO clusters (
			name, folder_name, mc_version, mc_loader, mc_loader_version,
			setting_profile_name, stage, created_at,
			kind, user_created, description, tags, cover_path
		)
		VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
		RETURNING
			id, name, folder_name, setting_profile_name, mc_version, mc_loader,
			stage, mc_loader_version, created_at, last_played, overall_played, linked_modpack_hash,
			kind, user_created, description, tags, cover_path, takes_bundles
		"#,
        new.name,
        new.folder_name,
        new.mc_version,
        new.mc_loader,
        new.mc_loader_version,
        new.setting_profile_name,
        new.stage,
        created_at,
        new.kind,
        new.user_created,
        new.description,
        new.tags,
        new.cover_path
    )
    .fetch_one(pool)
    .await
}

pub async fn update(
    pool: &SqlitePool,
    id: i64,
    patch: &ClusterPatch,
) -> Result<ClusterRow, sqlx::Error> {
    let existing = get_by_id(pool, id).await?.ok_or(sqlx::Error::RowNotFound)?;

    let name = patch.name.as_deref().unwrap_or(&existing.name);
    let setting_profile_name = patch
        .setting_profile_name
        .clone()
        .unwrap_or(existing.setting_profile_name);
    let mc_loader_version = patch
        .mc_loader_version
        .clone()
        .unwrap_or(existing.mc_loader_version);
    let linked_modpack_hash = patch
        .linked_modpack_hash
        .clone()
        .unwrap_or(existing.linked_modpack_hash);
    let description = patch.description.clone().unwrap_or(existing.description);
    let tags = patch.tags.clone().unwrap_or(existing.tags);
    let cover_path = patch.cover_path.clone().unwrap_or(existing.cover_path);

    sqlx::query_as!(
        ClusterRow,
        r#"
		UPDATE clusters
		SET name = ?,
		    setting_profile_name = ?,
		    mc_loader_version = ?,
		    linked_modpack_hash = ?,
		    description = ?,
		    tags = ?,
		    cover_path = ?
		WHERE id = ?
		RETURNING
			id, name, folder_name, setting_profile_name, mc_version, mc_loader,
			stage, mc_loader_version, created_at, last_played, overall_played, linked_modpack_hash,
			kind, user_created, description, tags, cover_path, takes_bundles
		"#,
        name,
        setting_profile_name,
        mc_loader_version,
        linked_modpack_hash,
        description,
        tags,
        cover_path,
        id
    )
    .fetch_one(pool)
    .await
}

pub struct ClusterMigration<'a> {
    pub mc_version: &'a str,
    pub mc_loader: i64,
    pub mc_loader_version: Option<&'a str>,
    pub stage: i64,
    pub name: Option<&'a str>,
    pub folder_name: &'a str,
}

pub async fn migrate_version_if_unchanged(
    pool: &SqlitePool,
    expected: &ClusterRow,
    migration: ClusterMigration<'_>,
) -> Result<Option<ClusterRow>, sqlx::Error> {
    sqlx::query_as::<_, ClusterRow>(
        r#"
		UPDATE clusters
		SET mc_version = ?,
		    mc_loader = ?,
		    mc_loader_version = ?,
		    stage = ?,
		    name = COALESCE(?, name),
		    folder_name = ?
		WHERE id = ? AND mc_version = ? AND mc_loader = ? AND folder_name = ?
		RETURNING
			id, name, folder_name, setting_profile_name, mc_version, mc_loader,
			stage, mc_loader_version, created_at, last_played, overall_played, linked_modpack_hash,
			kind, user_created, description, tags, cover_path, takes_bundles
		"#,
    )
    .bind(migration.mc_version)
    .bind(migration.mc_loader)
    .bind(migration.mc_loader_version)
    .bind(migration.stage)
    .bind(migration.name)
    .bind(migration.folder_name)
    .bind(expected.id)
    .bind(&expected.mc_version)
    .bind(expected.mc_loader)
    .bind(&expected.folder_name)
    .fetch_optional(pool)
    .await
}

pub async fn set_stage(pool: &SqlitePool, id: i64, stage: i64) -> Result<ClusterRow, sqlx::Error> {
    sqlx::query_as!(
        ClusterRow,
        r#"
		UPDATE clusters
		SET stage = ?
		WHERE id = ?
		RETURNING
			id, name, folder_name, setting_profile_name, mc_version, mc_loader,
			stage, mc_loader_version, created_at, last_played, overall_played, linked_modpack_hash,
			kind, user_created, description, tags, cover_path, takes_bundles
		"#,
        stage,
        id
    )
    .fetch_one(pool)
    .await
}

pub async fn set_takes_bundles(pool: &SqlitePool, id: i64, on: bool) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE clusters SET takes_bundles = ? WHERE id = ?")
        .bind(on)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn set_loader(
    pool: &SqlitePool,
    id: i64,
    loader: i64,
    version: Option<&str>,
    stage: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE clusters SET mc_loader = ?, mc_loader_version = ?, stage = ? WHERE id = ?")
        .bind(loader)
        .bind(version)
        .bind(stage)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn touch_last_played(pool: &SqlitePool, id: i64) -> Result<(), sqlx::Error> {
    set_last_played(pool, id, Some(&Utc::now().to_rfc3339())).await
}

pub async fn set_last_played(
    pool: impl sqlx::SqliteExecutor<'_>,
    id: i64,
    at: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE clusters SET last_played = ? WHERE id = ?")
        .bind(at)
        .bind(id)
        .execute(pool)
        .await?;
    Ok(())
}

pub async fn add_playtime(
    pool: impl sqlx::SqliteExecutor<'_>,
    id: i64,
    seconds: i64,
) -> Result<ClusterRow, sqlx::Error> {
    let now = Utc::now().to_rfc3339();

    sqlx::query_as!(
        ClusterRow,
        r#"
		UPDATE clusters
		SET overall_played = COALESCE(overall_played, 0) + ?,
		    last_played = ?
		WHERE id = ?
		RETURNING
			id, name, folder_name, setting_profile_name, mc_version, mc_loader,
			stage, mc_loader_version, created_at, last_played, overall_played, linked_modpack_hash,
			kind, user_created, description, tags, cover_path, takes_bundles
		"#,
        seconds,
        now,
        id
    )
    .fetch_one(pool)
    .await
}

pub async fn delete_by_id(pool: &SqlitePool, id: i64) -> Result<bool, sqlx::Error> {
    let result = sqlx::query!("DELETE FROM clusters WHERE id = ?", id)
        .execute(pool)
        .await?;

    Ok(result.rows_affected() > 0)
}

pub async fn reset_content_state(
    pool: &SqlitePool,
    id: i64,
    kept_content_types: &[i64],
) -> Result<(), sqlx::Error> {
    let kept = format!(
        "[{}]",
        kept_content_types
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",")
    );

    let mut tx = pool.begin().await?;

    sqlx::query(
        r#"
		DELETE FROM cluster_artifacts
		WHERE cluster_id = ?
		AND hash NOT IN (
			SELECT hash FROM artifacts
			WHERE content_type IN (SELECT value FROM json_each(?))
		)
		"#,
    )
    .bind(id)
    .bind(&kept)
    .execute(&mut *tx)
    .await?;

    sqlx::query(
        r#"
		DELETE FROM browser_package_updates
		WHERE cluster_id = ?
		AND hash NOT IN (SELECT hash FROM cluster_artifacts WHERE cluster_id = ?)
		"#,
    )
    .bind(id)
    .bind(id)
    .execute(&mut *tx)
    .await?;

    for statement in [
        "DELETE FROM cluster_bundle_overrides WHERE cluster_id = ?",
        "DELETE FROM cluster_optional_mods WHERE cluster_id = ?",
        "DELETE FROM cluster_bundle_choices WHERE cluster_id = ?",
        "DELETE FROM cluster_bundle_type_opt_outs WHERE cluster_id = ?",
        // Packages a release migration is still waiting to bring over would come back later
        "DELETE FROM release_migration_waitlist WHERE target_cluster_id = ?",
    ] {
        sqlx::query(statement).bind(id).execute(&mut *tx).await?;
    }

    tx.commit().await
}

pub async fn copy_content_state(pool: &SqlitePool, from: i64, to: i64) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    for statement in [
        r#"INSERT INTO cluster_artifacts (cluster_id, hash, cluster_file_name, enabled, bundle_name, bundle_version_id, package_id, installed_at, seen_status, added_at)
        SELECT ?, hash, cluster_file_name, enabled, bundle_name, bundle_version_id, package_id, installed_at, seen_status, added_at FROM cluster_artifacts WHERE cluster_id = ?"#,
        r#"INSERT INTO cluster_bundle_overrides (cluster_id, bundle_name, package_id, override_type)
        SELECT ?, bundle_name, package_id, override_type FROM cluster_bundle_overrides WHERE cluster_id = ?"#,
        r#"INSERT INTO cluster_optional_mods (cluster_id, bundle_name, package_id, bundle_version_id, seen_status, queued_at)
        SELECT ?, bundle_name, package_id, bundle_version_id, seen_status, queued_at FROM cluster_optional_mods WHERE cluster_id = ?"#,
        r#"INSERT INTO cluster_bundle_type_opt_outs (cluster_id, bundle_name, content_type)
        SELECT ?, bundle_name, content_type FROM cluster_bundle_type_opt_outs WHERE cluster_id = ?"#,
        r#"INSERT INTO cluster_bundle_choices (cluster_id, bundle_name, accepted)
        SELECT ?, bundle_name, accepted FROM cluster_bundle_choices WHERE cluster_id = ?"#,
        r#"INSERT INTO cluster_flags (cluster_id, key, value)
        SELECT ?, key, value FROM cluster_flags WHERE cluster_id = ?"#,
        r#"INSERT INTO browser_package_updates (cluster_id, hash, provider, project_id, installed_version_id, installed_version_name, latest_version_id, latest_version_name, display_name, checked_at, skipped)
        SELECT ?, hash, provider, project_id, installed_version_id, installed_version_name, latest_version_id, latest_version_name, display_name, checked_at, skipped FROM browser_package_updates WHERE cluster_id = ?"#,
        r#"INSERT INTO release_migration_waitlist (target_cluster_id, provider, project_id, content_type, source_hash, display_name, added_at, expires_at, enabled)
        SELECT ?, provider, project_id, content_type, source_hash, display_name, added_at, expires_at, enabled FROM release_migration_waitlist WHERE target_cluster_id = ?"#,
        // Which mods and settings the features brought, so they can be turned
        // off in the copy too. The copy has its own settings profile
        r#"INSERT INTO cluster_feature_state (cluster_id, java_before, java_set, java_profile, loader_before, loader_version_before, loader_set, stage_before, phase)
        SELECT ?1, java_before, java_set, CASE WHEN java_profile IS NOT NULL THEN (SELECT setting_profile_name FROM clusters WHERE id = ?1) END, loader_before, loader_version_before, loader_set, stage_before, phase FROM cluster_feature_state WHERE cluster_id = ?2"#,
        r#"INSERT INTO cluster_feature_existing_artifacts (cluster_id, hash, enabled)
        SELECT ?, hash, enabled FROM cluster_feature_existing_artifacts WHERE cluster_id = ?"#,
        r#"INSERT INTO cluster_feature_displaced_packages (cluster_id, bundle_name, package_id, previous_override)
        SELECT ?, bundle_name, package_id, previous_override FROM cluster_feature_displaced_packages WHERE cluster_id = ?"#,
        r#"INSERT INTO cluster_feature_bundle_names (cluster_id, name)
        SELECT ?, name FROM cluster_feature_bundle_names WHERE cluster_id = ?"#,
    ] {
        sqlx::query(statement)
            .bind(to)
            .bind(from)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dao::applied_migration;

    async fn pool() -> SqlitePool {
        let pool = SqlitePool::connect("sqlite::memory:")
            .await
            .expect("in-memory sqlite");
        sqlx::migrate!().run(&pool).await.expect("migrations run");
        pool
    }

    #[tokio::test]
    async fn a_copy_knows_what_its_features_brought() {
        use crate::dao::cluster_feature as feature;
        let pool = pool().await;
        let source = seed(&pool, "1.21.1", "source").await;
        let copy = seed(&pool, "1.21.1", "copy").await;
        let state = feature::FeatureState {
            java_before: None,
            java_set: None,
            java_profile: Some("source".into()),
            loader_before: Some(0),
            loader_version_before: None,
            loader_set: Some(1),
            stage_before: None,
            phase: String::new(),
        };
        feature::begin(&pool, source.id, &state).await.unwrap();
        feature::record_bundle(&pool, source.id, "HUD")
            .await
            .unwrap();
        feature::set_phase(&pool, source.id, "active")
            .await
            .unwrap();

        copy_content_state(&pool, source.id, copy.id).await.unwrap();

        let copied = feature::get(&pool, copy.id).await.unwrap().unwrap();
        assert_eq!(copied.phase, "active");
        assert_eq!(copied.loader_before, Some(0));
        // Never the source's own settings
        assert_ne!(copied.java_profile.as_deref(), Some("source"));
        assert_eq!(
            feature::bundle_names(&pool, copy.id).await.unwrap(),
            ["HUD"]
        );
    }

    async fn seed(pool: &SqlitePool, mc_version: &str, folder: &str) -> ClusterRow {
        insert(
            pool,
            &NewCluster {
                name: &format!("{mc_version} fabric"),
                folder_name: folder,
                mc_version,
                mc_loader: 1,
                mc_loader_version: None,
                setting_profile_name: None,
                stage: 0,
                kind: 0,
                user_created: 0,
                description: None,
                tags: "[]",
                cover_path: None,
            },
        )
        .await
        .expect("insert cluster")
    }

    #[tokio::test]
    async fn copying_content_state_leaves_the_source_untouched() {
        let pool = pool().await;
        let source = seed(&pool, "1.21.1", "Source").await;
        let copy = seed(&pool, "1.21.1", "Copy").await;
        for statement in [
            "INSERT INTO artifacts (hash, content_type, path, file_name) VALUES ('h', 1, 'p', 'f.jar')",
            "INSERT INTO cluster_artifacts (cluster_id, hash, cluster_file_name, enabled) VALUES (?, 'h', 'f.jar', 0)",
            "INSERT INTO cluster_bundle_choices (cluster_id, bundle_name, accepted) VALUES (?, 'b', 1)",
            "INSERT INTO cluster_flags (cluster_id, key, value) VALUES (?, 'k', 'v')",
            "INSERT INTO release_migration_waitlist (target_cluster_id, provider, project_id, content_type, source_hash, added_at, expires_at) VALUES (?, 1, 'p', 1, 'h', 'a', 'e')",
        ] {
            sqlx::query(statement)
                .bind(source.id)
                .execute(&pool)
                .await
                .unwrap();
        }

        copy_content_state(&pool, source.id, copy.id).await.unwrap();

        for query in [
            "SELECT COUNT(*) FROM cluster_artifacts WHERE cluster_id = ?",
            "SELECT COUNT(*) FROM cluster_bundle_choices WHERE cluster_id = ?",
            "SELECT COUNT(*) FROM cluster_flags WHERE cluster_id = ?",
            "SELECT COUNT(*) FROM release_migration_waitlist WHERE target_cluster_id = ?",
        ] {
            for id in [source.id, copy.id] {
                let count: i64 = sqlx::query_scalar(query)
                    .bind(id)
                    .fetch_one(&pool)
                    .await
                    .unwrap();
                assert_eq!(count, 1, "{query} for {id}");
            }
        }
        let enabled: i64 =
            sqlx::query_scalar("SELECT enabled FROM cluster_artifacts WHERE cluster_id = ?")
                .bind(copy.id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(enabled, 0);
    }

    #[tokio::test]
    async fn a_modded_cluster_takes_bundles_only_once_turned_on() {
        let pool = pool().await;
        let seeded = seed(&pool, "1.21.1", "Improved").await;
        sqlx::query("UPDATE clusters SET kind = 2 WHERE id = ?")
            .bind(seeded.id)
            .execute(&pool)
            .await
            .unwrap();
        let modded = get_by_id(&pool, seeded.id).await.unwrap().unwrap();
        assert!(modded.is_isolated());
        assert!(!modded.uses_bundles());

        set_takes_bundles(&pool, seeded.id, true).await.unwrap();

        let improved = get_by_id(&pool, seeded.id).await.unwrap().unwrap();
        assert!(improved.is_isolated());
        assert!(improved.uses_bundles());

        set_takes_bundles(&pool, seeded.id, false).await.unwrap();
        let plain = get_by_id(&pool, seeded.id).await.unwrap().unwrap();
        assert!(!plain.uses_bundles());
    }

    #[tokio::test]
    async fn dismissed_provision_is_remembered_per_version_and_loader() {
        let pool = pool().await;
        assert!(!is_provision_dismissed(&pool, "26.1", 1).await.unwrap());

        dismiss_provision(&pool, "26.1", 1).await.unwrap();
        dismiss_provision(&pool, "26.1", 1).await.unwrap();

        assert!(is_provision_dismissed(&pool, "26.1", 1).await.unwrap());
        assert!(!is_provision_dismissed(&pool, "26.1", 2).await.unwrap());
        assert!(!is_provision_dismissed(&pool, "26.2", 1).await.unwrap());
    }

    #[tokio::test]
    async fn migrate_version_rewrites_identity_and_keeps_history() {
        let pool = pool().await;
        let cluster = seed(&pool, "26.1", "26.1 fabric").await;
        add_playtime(&pool, cluster.id, 3600)
            .await
            .expect("record playtime");

        let migrated = migrate_version_if_unchanged(
            &pool,
            &cluster,
            ClusterMigration {
                mc_version: "26.1.2",
                mc_loader: 1,
                mc_loader_version: None,
                stage: 0,
                name: Some("26.1.2 fabric"),
                folder_name: "26.1.2 fabric",
            },
        )
        .await
        .expect("migrate")
        .expect("row unchanged");

        assert_eq!(migrated.id, cluster.id, "must move the row, not replace it");
        assert_eq!(migrated.mc_version, "26.1.2");
        assert_eq!(migrated.folder_name, "26.1.2 fabric");
        assert_eq!(migrated.name, "26.1.2 fabric");
        assert_eq!(migrated.overall_played, Some(3600));
        assert_eq!(migrated.created_at, cluster.created_at);

        assert!(
            find_by_version_loader(&pool, "26.1", 1)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            find_by_version_loader(&pool, "26.1.2", 1)
                .await
                .unwrap()
                .unwrap()
                .id,
            cluster.id
        );
    }

    #[tokio::test]
    async fn migrate_version_can_leave_name_and_folder_untouched() {
        let pool = pool().await;
        let cluster = seed(&pool, "26.1", "my cool pack").await;

        let migrated = migrate_version_if_unchanged(
            &pool,
            &cluster,
            ClusterMigration {
                mc_version: "26.1.2",
                mc_loader: 1,
                mc_loader_version: None,
                stage: 0,
                name: None,
                folder_name: "my cool pack",
            },
        )
        .await
        .expect("migrate")
        .expect("row unchanged");

        assert_eq!(migrated.mc_version, "26.1.2");
        assert_eq!(migrated.name, "26.1 fabric", "custom name must survive");
        assert_eq!(migrated.folder_name, "my cool pack");
    }

    #[tokio::test]
    async fn migrate_version_switches_loader_and_resets_preparation() {
        let pool = pool().await;
        let cluster = seed(&pool, "1.20.1", "1.20.1 Forge").await;
        set_stage(&pool, cluster.id, 3).await.expect("mark ready");

        let migrated = migrate_version_if_unchanged(
            &pool,
            &cluster,
            ClusterMigration {
                mc_version: "1.20.1",
                mc_loader: 2,
                mc_loader_version: None,
                stage: 0,
                name: Some("1.20.1 NeoForge"),
                folder_name: "1.20.1 NeoForge",
            },
        )
        .await
        .expect("migrate")
        .expect("row unchanged");

        assert_eq!(migrated.id, cluster.id);
        assert_eq!(migrated.mc_loader, 2);
        assert_eq!(migrated.mc_loader_version, None);
        assert_eq!(migrated.stage, 0);
        assert!(
            find_by_version_loader(&pool, "1.20.1", 1)
                .await
                .unwrap()
                .is_none()
        );
        assert_eq!(
            find_by_version_loader(&pool, "1.20.1", 2)
                .await
                .unwrap()
                .unwrap()
                .id,
            cluster.id
        );
    }

    #[tokio::test]
    async fn conditional_migration_skips_a_row_that_already_moved() {
        let pool = pool().await;
        let cluster = seed(&pool, "1.20.1", "1.20.1 Forge").await;
        let stale = cluster.clone();

        let first = migrate_version_if_unchanged(
            &pool,
            &cluster,
            ClusterMigration {
                mc_version: "1.20.1",
                mc_loader: 2,
                mc_loader_version: None,
                stage: 0,
                name: Some("1.20.1 NeoForge"),
                folder_name: "1.20.1 NeoForge",
            },
        )
        .await
        .expect("migrate")
        .expect("row matched");
        assert_eq!(first.folder_name, "1.20.1 NeoForge");

        let second = migrate_version_if_unchanged(
            &pool,
            &stale,
            ClusterMigration {
                mc_version: "1.20.1",
                mc_loader: 2,
                mc_loader_version: None,
                stage: 0,
                name: None,
                folder_name: "1.20.1 Forge",
            },
        )
        .await
        .expect("migrate");
        assert!(second.is_none());

        let row = get_by_id(&pool, cluster.id).await.unwrap().unwrap();
        assert_eq!(row.folder_name, "1.20.1 NeoForge");
        assert_eq!(row.name, "1.20.1 NeoForge");
    }

    #[tokio::test]
    async fn applied_migrations_ledger_is_idempotent() {
        let pool = pool().await;

        assert!(
            !applied_migration::is_applied(&pool, "rule-a")
                .await
                .unwrap()
        );
        applied_migration::mark_applied(&pool, "rule-a")
            .await
            .unwrap();
        assert!(
            applied_migration::is_applied(&pool, "rule-a")
                .await
                .unwrap()
        );

        applied_migration::mark_applied(&pool, "rule-a")
            .await
            .unwrap();
        assert!(
            applied_migration::is_applied(&pool, "rule-a")
                .await
                .unwrap()
        );
        assert!(
            !applied_migration::is_applied(&pool, "rule-b")
                .await
                .unwrap()
        );
    }
}
