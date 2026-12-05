#![recursion_limit = "256"]

use std::collections::HashMap;

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::bundles::{on_user_disable_artifact, on_user_remove_artifact};
use oneclient_content::packages::PackageStore;
use oneclient_content::packages::release_migration::{
    ReleaseMigrationPlan, apply_release_migration_package, has_content_to_carry,
    has_packages_to_migrate, plan_release_migrations,
};
use oneclient_core::LauncherState;
use oneclient_core::clusters::{ClusterKind, CreateClusterOptions, carry_bundle_choices};
use oneclient_db::dao::{artifact as artifact_dao, cluster_bundle as bundle_dao};

const BUNDLE: &str = "Test Bundle";
const SODIUM: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const IRIS: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn jar(tag: &str) -> Vec<u8> {
    let mut bytes = b"PK\x05\x06".to_vec();
    bytes.extend([0; 16]);
    bytes.extend((tag.len() as u16).to_le_bytes());
    bytes.extend(tag.as_bytes());
    bytes
}

async fn cluster(state: &LauncherState, name: &str, mc_version: &str) -> i64 {
    let global = state.settings.read().global_game_settings.clone();
    state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new(name, mc_version, GameLoader::Fabric),
        )
        .await
        .unwrap()
        .id
}

async fn give_bundle_mods(state: &LauncherState, cluster_id: i64) {
    let db = &state.services.db;
    for (hash, package) in [(SODIUM, "sodium"), (IRIS, "iris")] {
        let file = format!("{package}.jar");
        if artifact_dao::get_artifact_by_hash(db, hash)
            .await
            .unwrap()
            .is_none()
        {
            artifact_dao::insert_artifact(
                db,
                hash,
                ContentType::Mod as i64,
                &format!("artifacts/{file}"),
                &file,
                Some(1),
            )
            .await
            .unwrap();
        }
        artifact_dao::link_cluster_artifact(db, cluster_id, hash, &file)
            .await
            .unwrap();
        bundle_dao::track_bundle_artifact(db, cluster_id, hash, BUNDLE, "v1", package)
            .await
            .unwrap();
    }
}

async fn import(
    state: &LauncherState,
    cluster_id: i64,
    files: &[(&str, &str, ContentType)],
) -> HashMap<String, String> {
    let scratch = polyio::testing::ScratchDir::new(&format!("release-migration-{cluster_id}"));
    let paths: Vec<_> = files
        .iter()
        .map(|(name, tag, content_type)| {
            let path = scratch.path().join(name);
            std::fs::write(&path, jar(tag)).unwrap();
            (path, *content_type)
        })
        .collect();
    PackageStore::import_local_files(&paths, cluster_id, &state.services.content())
        .await
        .unwrap()
        .imported
        .into_iter()
        .map(|row| (row.file_name, row.hash))
        .collect()
}

async fn plan(state: &LauncherState, source: i64, target: i64) -> ReleaseMigrationPlan {
    plan_release_migrations(
        &[source],
        target,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    .remove(0)
    .1
    .unwrap()
}

async fn links(state: &LauncherState, cluster_id: i64) -> Vec<(String, bool)> {
    let mut links: Vec<(String, bool)> =
        PackageStore::list_linked_artifacts(cluster_id, &state.services.content())
            .await
            .unwrap()
            .into_iter()
            .map(|link| (link.cluster_file_name, link.enabled))
            .collect();
    links.sort();
    links
}

#[tokio::test]
async fn migrating_keeps_switched_off_bundle_mods_and_added_mods() {
    let _folder = GAME_FOLDER.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let source = cluster(&state, "Source", "1.21.1").await;
    let target = cluster(&state, "Target", "1.21.1").await;
    give_bundle_mods(&state, source).await;
    give_bundle_mods(&state, target).await;

    on_user_disable_artifact(source, SODIUM, &ctx)
        .await
        .unwrap();
    on_user_remove_artifact(source, IRIS, &ctx).await.unwrap();
    let added = import(
        &state,
        source,
        &[
            ("Kept-On.jar", "on", ContentType::Mod),
            ("switched-off.jar", "off", ContentType::Mod),
            ("Pack.zip", "pack", ContentType::ResourcePack),
        ],
    )
    .await;
    PackageStore::set_artifact_enabled_to(source, &added["switched-off.jar"], false, &ctx)
        .await
        .unwrap();
    let source_links = links(&state, source).await;

    let ctx = &ctx;
    assert!(
        has_packages_to_migrate(source, target, state.bundles.as_ref(), ctx)
            .await
            .unwrap()
    );
    let plan = plan(&state, source, target).await;
    assert_eq!(plan.bundle_choices, 2);
    let mut offered: Vec<(&str, bool)> = plan
        .packages
        .iter()
        .map(|package| {
            assert_eq!(package.provider, ProviderId::Local);
            (package.version.files[0].file_name.as_str(), package.enabled)
        })
        .collect();
    offered.sort();
    assert_eq!(
        offered,
        [
            ("Kept-On.jar", true),
            ("Pack.zip", true),
            ("switched-off.jar", false)
        ]
    );

    carry_bundle_choices(&state, source, target).await.unwrap();
    for package in &plan.packages {
        apply_release_migration_package(target, package, None, ctx)
            .await
            .unwrap();
    }

    assert_eq!(
        links(&state, target).await,
        [
            ("Kept-On.jar".to_string(), true),
            ("Pack.zip".to_string(), true),
            ("sodium.jar".to_string(), false),
            ("switched-off.jar".to_string(), false),
        ]
    );
    let mut overrides: Vec<(String, String)> =
        bundle_dao::list_overrides(&state.services.db, target)
            .await
            .unwrap()
            .into_iter()
            .map(|row| (row.package_id, row.override_type))
            .collect();
    overrides.sort();
    assert_eq!(
        overrides,
        [
            ("iris".to_string(), "removed".to_string()),
            ("sodium".to_string(), "disabled".to_string()),
        ]
    );

    let on_disk = materialize(&state, target).await;
    assert!(on_disk.contains("game/mods/Kept-On.jar"), "{on_disk:?}");
    assert!(
        on_disk.contains("game/resourcepacks/Pack.zip"),
        "{on_disk:?}"
    );
    assert!(
        !on_disk.iter().any(|file| file.contains("switched-off")),
        "{on_disk:?}"
    );
    assert!(
        !on_disk.iter().any(|file| file.contains("sodium")),
        "{on_disk:?}"
    );

    assert_eq!(links(&state, source).await, source_links);
    let on_disk = materialize(&state, source).await;
    assert!(on_disk.contains("game/mods/Kept-On.jar"), "{on_disk:?}");

    assert!(
        !has_packages_to_migrate(source, target, state.bundles.as_ref(), ctx)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn an_added_mod_does_not_land_on_a_file_that_differs_only_by_case() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let source = cluster(&state, "Source", "1.21.1").await;
    let target = cluster(&state, "Target", "1.21.1").await;
    import(&state, source, &[("Zoom.jar", "mine", ContentType::Mod)]).await;
    import(&state, target, &[("zoom.jar", "theirs", ContentType::Mod)]).await;

    assert!(plan(&state, source, target).await.packages.is_empty());
    assert!(
        !has_packages_to_migrate(
            source,
            target,
            state.bundles.as_ref(),
            &state.services.content()
        )
        .await
        .unwrap()
    );
}

#[tokio::test]
async fn an_added_mod_moved_to_another_game_version_arrives_switched_off() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let source = cluster(&state, "Source", "1.21.1").await;
    let target = cluster(&state, "Target", "1.21.4").await;
    import(
        &state,
        source,
        &[
            ("mod.jar", "mod", ContentType::Mod),
            ("Pack.zip", "pack", ContentType::ResourcePack),
        ],
    )
    .await;

    let mut offered: Vec<(String, bool)> = plan(&state, source, target)
        .await
        .packages
        .into_iter()
        .map(|package| (package.version.files[0].file_name.clone(), package.enabled))
        .collect();
    offered.sort();
    assert_eq!(
        offered,
        [
            ("Pack.zip".to_string(), true),
            ("mod.jar".to_string(), false)
        ]
    );
}

fn files_under(root: &std::path::Path) -> std::collections::BTreeSet<String> {
    fn walk(
        root: &std::path::Path,
        dir: &std::path::Path,
        out: &mut std::collections::BTreeSet<String>,
    ) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).unwrap();
                let rel: Vec<String> = rel
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy().into_owned())
                    .collect();
                out.insert(rel.join("/"));
            }
        }
    }
    let mut out = std::collections::BTreeSet::new();
    walk(root, root, &mut out);
    out
}

static GAME_FOLDER: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

async fn materialize(state: &LauncherState, cluster_id: i64) -> std::collections::BTreeSet<String> {
    let cluster = state.clusters.get(cluster_id).await.unwrap();
    let game_dir = cluster.game_dir().unwrap();
    oneclient_core::game::materialize_content(
        &state.services,
        &state.bundles,
        &cluster,
        &game_dir,
        false,
        false,
    )
    .await
    .unwrap();
    instance_files(state, cluster_id).await
}

async fn instance_files(
    state: &LauncherState,
    cluster_id: i64,
) -> std::collections::BTreeSet<String> {
    let cluster = state.clusters.get(cluster_id).await.unwrap();
    let own = oneclient_common::paths::cluster_dir(&cluster.folder_name).unwrap();
    let game = cluster.game_dir().unwrap();
    let mut out: std::collections::BTreeSet<String> = files_under(&own)
        .into_iter()
        .map(|rel| format!("instance/{rel}"))
        .collect();
    if game != own {
        out.extend(
            files_under(&game)
                .into_iter()
                .map(|rel| format!("game/{rel}")),
        );
    }
    out
}

#[tokio::test]
async fn a_removed_bundle_mod_deletes_only_its_own_file_in_the_target() {
    let _folder = GAME_FOLDER.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let db = &state.services.db;
    let source = cluster(&state, "Source", "1.21.1").await;
    let target = cluster(&state, "Target", "1.21.1").await;

    let bundled = import(
        &state,
        target,
        &[
            ("iris.jar", "iris", ContentType::Mod),
            ("sodium.jar", "sodium", ContentType::Mod),
        ],
    )
    .await;
    for (file, package) in [("iris.jar", "iris"), ("sodium.jar", "sodium")] {
        bundle_dao::track_bundle_artifact(db, target, &bundled[file], BUNDLE, "v1", package)
            .await
            .unwrap();
    }
    import(
        &state,
        target,
        &[
            ("iris-addon.jar", "addon", ContentType::Mod),
            ("Iris Pack.zip", "pack", ContentType::ResourcePack),
        ],
    )
    .await;
    let pack_copy = import(
        &state,
        target,
        &[("iris-modpack.jar", "iris-modpack", ContentType::Mod)],
    )
    .await;
    bundle_dao::track_bundle_artifact(
        db,
        target,
        &pack_copy["iris-modpack.jar"],
        oneclient_content::modpacks::MODPACK_BUNDLE_NAME,
        "v1",
        "iris",
    )
    .await
    .unwrap();
    let target_dir = state
        .clusters
        .get(target)
        .await
        .unwrap()
        .game_dir()
        .unwrap();
    std::fs::create_dir_all(target_dir.join("config")).unwrap();
    std::fs::write(target_dir.join("config").join("iris.properties"), "x").unwrap();
    std::fs::write(target_dir.join("options.txt"), "x").unwrap();

    import(
        &state,
        source,
        &[("source-own.jar", "own", ContentType::Mod)],
    )
    .await;
    for (package, state) in [("iris", "removed"), ("sodium", "disabled")] {
        bundle_dao::save_override(
            db,
            source,
            BUNDLE,
            package,
            oneclient_db::models::OverrideType::parse(state).unwrap(),
        )
        .await
        .unwrap();
    }
    let source_before = materialize(&state, source).await;
    let target_before = materialize(&state, target).await;

    carry_bundle_choices(&state, source, target).await.unwrap();

    let target_after = materialize(&state, target).await;
    let gone: Vec<&String> = target_before.difference(&target_after).collect();
    let added: Vec<&String> = target_after.difference(&target_before).collect();
    assert_eq!(gone, ["game/mods/iris.jar", "game/mods/sodium.jar"]);
    assert_eq!(added, Vec::<&String>::new());
    assert_eq!(materialize(&state, source).await, source_before);
    assert_eq!(
        links(&state, target).await,
        [
            ("Iris Pack.zip".to_string(), true),
            ("iris-addon.jar".to_string(), true),
            ("iris-modpack.jar".to_string(), true),
            ("sodium.jar".to_string(), false),
        ]
    );
}

#[tokio::test]
async fn an_added_share_does_not_override_choices_the_instance_already_made() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let target = cluster(&state, "Target", "1.21.1").await;
    give_bundle_mods(&state, target).await;
    on_user_disable_artifact(target, SODIUM, &ctx)
        .await
        .unwrap();
    PackageStore::set_artifact_enabled_to(target, SODIUM, false, &ctx)
        .await
        .unwrap();

    let share: oneclient_content::modpacks::ClusterShare =
        serde_json::from_value(serde_json::json!({
            "format": 1,
            "name": "Shared",
            "kind": "one_client",
            "mc_version": "1.21.1",
            "mc_loader": GameLoader::Fabric,
            "overrides": [
                {"bundle": BUNDLE, "package_id": "sodium", "state": "enabled"},
                {"bundle": BUNDLE, "package_id": "iris", "state": "disabled"}
            ]
        }))
        .unwrap();
    oneclient_content::modpacks::apply_shared_choices(
        target,
        &share,
        &std::collections::HashSet::new(),
        state.bundles.as_ref(),
        &ctx,
    )
    .await
    .unwrap();

    assert_eq!(
        links(&state, target).await,
        [
            ("iris.jar".to_string(), false),
            ("sodium.jar".to_string(), false)
        ]
    );
    let mut overrides: Vec<(String, String)> =
        bundle_dao::list_overrides(&state.services.db, target)
            .await
            .unwrap()
            .into_iter()
            .map(|row| (row.package_id, row.override_type))
            .collect();
    overrides.sort();
    assert_eq!(
        overrides,
        [
            ("iris".to_string(), "disabled".to_string()),
            ("sodium".to_string(), "disabled".to_string()),
        ]
    );
}

#[tokio::test]
async fn an_accepted_optional_bundle_alone_offers_a_migration() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = &state.services.content();
    let db = &state.services.db;
    let source = cluster(&state, "Source", "1.21.1").await;
    let target = cluster(&state, "Target", "1.21.1").await;
    let declined = cluster(&state, "Declined", "1.21.1").await;
    bundle_dao::save_bundle_choices(db, source, &[("Optional".to_string(), true)])
        .await
        .unwrap();
    bundle_dao::save_bundle_choices(db, declined, &[("Optional".to_string(), false)])
        .await
        .unwrap();

    assert!(has_content_to_carry(source, ctx).await.unwrap());
    assert!(!has_content_to_carry(declined, ctx).await.unwrap());
    assert!(
        has_packages_to_migrate(source, target, state.bundles.as_ref(), ctx)
            .await
            .unwrap()
    );
    assert_eq!(plan(&state, source, target).await.bundle_choices, 1);

    carry_bundle_choices(&state, source, target).await.unwrap();

    assert!(
        !has_packages_to_migrate(source, target, state.bundles.as_ref(), ctx)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn a_switched_off_pack_migrated_into_the_shared_folder_stays_on_for_other_instances() {
    let _folder = GAME_FOLDER.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let global = state.settings.read().global_game_settings.clone();
    let source = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Source", "1.21.1", GameLoader::Fabric)
                .kind(ClusterKind::Modded),
        )
        .await
        .unwrap()
        .id;
    let target = cluster(&state, "Target", "1.21.1").await;
    let other = cluster(&state, "Other", "1.21.1").await;
    import(
        &state,
        other,
        &[("Pack.zip", "pack", ContentType::ResourcePack)],
    )
    .await;
    let pack = import(
        &state,
        source,
        &[("Pack.zip", "pack", ContentType::ResourcePack)],
    )
    .await
    .remove("Pack.zip")
    .unwrap();
    PackageStore::set_artifact_enabled_to(source, &pack, false, &ctx)
        .await
        .unwrap();

    let package = plan(&state, source, target)
        .await
        .packages
        .into_iter()
        .find(|package| package.source_hash == pack)
        .unwrap();
    assert!(!package.enabled);
    apply_release_migration_package(target, &package, None, &ctx)
        .await
        .unwrap();

    assert_eq!(links(&state, other).await, [("Pack.zip".to_string(), true)]);
}

#[tokio::test]
async fn an_enabled_pack_migrated_into_the_shared_folder_stays_off_for_other_instances() {
    let _folder = GAME_FOLDER.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let global = state.settings.read().global_game_settings.clone();
    let source = state
        .clusters
        .create(
            &global,
            CreateClusterOptions::new("Source", "1.21.1", GameLoader::Fabric)
                .kind(ClusterKind::Modded),
        )
        .await
        .unwrap()
        .id;
    let target = cluster(&state, "Target", "1.21.1").await;
    let other = cluster(&state, "Other", "1.21.1").await;
    let pack = import(
        &state,
        other,
        &[("Pack.zip", "pack", ContentType::ResourcePack)],
    )
    .await
    .remove("Pack.zip")
    .unwrap();
    PackageStore::set_artifact_enabled_to(other, &pack, false, &ctx)
        .await
        .unwrap();
    import(
        &state,
        source,
        &[("Pack.zip", "pack", ContentType::ResourcePack)],
    )
    .await;

    let package = plan(&state, source, target)
        .await
        .packages
        .into_iter()
        .find(|package| package.source_hash == pack)
        .unwrap();
    assert!(package.enabled);
    apply_release_migration_package(target, &package, None, &ctx)
        .await
        .unwrap();

    assert_eq!(
        links(&state, other).await,
        [("Pack.zip".to_string(), false)]
    );
}

#[tokio::test]
async fn a_carried_enabled_bundle_pack_stays_off_for_other_instances() {
    let _folder = GAME_FOLDER.lock().await;
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let db = &state.services.db;
    let source = cluster(&state, "Source", "1.21.1").await;
    let target = cluster(&state, "Target", "1.21.1").await;
    let other = cluster(&state, "Other", "1.21.1").await;
    let pack = import(
        &state,
        other,
        &[("Pack.zip", "pack", ContentType::ResourcePack)],
    )
    .await
    .remove("Pack.zip")
    .unwrap();
    import(
        &state,
        target,
        &[("Pack.zip", "pack", ContentType::ResourcePack)],
    )
    .await;
    PackageStore::set_artifact_enabled_to(other, &pack, false, &ctx)
        .await
        .unwrap();
    assert_eq!(
        links(&state, target).await,
        [("Pack.zip".to_string(), false)]
    );
    bundle_dao::track_bundle_artifact(db, target, &pack, BUNDLE, "v1", "pack")
        .await
        .unwrap();
    bundle_dao::save_override(
        db,
        source,
        BUNDLE,
        "pack",
        oneclient_db::models::OverrideType::Enabled,
    )
    .await
    .unwrap();

    carry_bundle_choices(&state, source, target).await.unwrap();

    assert_eq!(
        links(&state, other).await,
        [("Pack.zip".to_string(), false)]
    );
}

#[tokio::test]
async fn an_added_share_carries_the_optional_bundles_it_accepted() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let ctx = state.services.content();
    let db = &state.services.db;
    let target = cluster(&state, "Target", "1.21.1").await;
    bundle_dao::save_bundle_choices(db, target, &[("Decided".to_string(), false)])
        .await
        .unwrap();

    let share: oneclient_content::modpacks::ClusterShare =
        serde_json::from_value(serde_json::json!({
            "format": 1,
            "name": "Shared",
            "kind": "one_client",
            "mc_version": "1.21.1",
            "mc_loader": GameLoader::Fabric,
            "bundles": [
                {"name": "Optional", "accepted": true},
                {"name": "Decided", "accepted": true},
                {"name": "Declined", "accepted": false}
            ]
        }))
        .unwrap();
    let missing = oneclient_content::modpacks::apply_shared_choices(
        target,
        &share,
        &std::collections::HashSet::new(),
        state.bundles.as_ref(),
        &ctx,
    )
    .await
    .unwrap();

    assert!(missing);
    let mut choices = bundle_dao::list_bundle_choices(db, target).await.unwrap();
    choices.sort();
    assert_eq!(
        choices,
        [
            ("Decided".to_string(), false),
            ("Optional".to_string(), true)
        ]
    );
}
