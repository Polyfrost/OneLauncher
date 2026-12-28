mod common;

use oneclient_common::domain::{ContentType, GameLoader, ProviderId};
use oneclient_content::packages::store::{cache_file_path, relative_cache_path};
use oneclient_core::clusters::{ClusterKind, CreateClusterOptions};
use oneclient_core::game::{CrashDiagnosis, ModProblem, ModProblemKind, ModRef, crash_mod_issues};
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_events::{CrashModAction, VersionRange};

const NEOFORGE: &str = "META-INF/neoforge.mods.toml";
const FORGE: &str = "META-INF/mods.toml";
const LEGACY_FORGE: &str = "mcmod.info";

#[tokio::test]
async fn a_disabled_forge_jar_is_judged_by_its_own_version() {
    let state = oneclient_core::dev::ephemeral_state().await.unwrap();
    let global = state.settings.read().global_game_settings.clone();

    for (case, (manifest, version, jar_version, label, fits)) in [
        (NEOFORGE, "1.4.23", "2.0", Some("foo-neoforge.jar"), false),
        (FORGE, "1.4.23", "2.0", None, false),
        (NEOFORGE, "2.0", "1.4.23", Some("Foo-1.21-2.0.jar"), true),
        (NEOFORGE, "${file.jarVersion}", "1.4.23", None, false),
        (NEOFORGE, "${file.jarVersion}", "2.0", Some("1.4.23"), true),
        (NEOFORGE, "${version}", "1.4.23", Some("1.4.23"), true),
        (LEGACY_FORGE, "1.4.23", "2.0", None, false),
        (LEGACY_FORGE, "2.0", "1.4.23", None, true),
        (LEGACY_FORGE, "${version}", "1.4.23", None, true),
    ]
    .into_iter()
    .enumerate()
    {
        let mut options =
            CreateClusterOptions::new(format!("Crash{case}"), "1.21.1", GameLoader::NeoForge)
                .kind(ClusterKind::Modded);
        options.mc_loader_version = Some("21.1.0".into());
        let cluster = state.clusters.create(&global, options).await.unwrap();

        let jar = std::env::temp_dir().join(format!("crash-mods-{}-{case}", std::process::id()));
        let metadata = if manifest == LEGACY_FORGE {
            format!(r#"[{{"modid":"foo","version":"{version}"}}]"#)
        } else {
            format!("[[mods]]\nmodId = \"foo\"\nversion = \"{version}\"\n")
        };
        let jar_manifest =
            format!("Manifest-Version: 1.0\r\nImplementation-Version: {jar_version}\r\n");
        common::write_archive(
            &jar,
            vec![
                (manifest, metadata.into_bytes()),
                ("META-INF/MANIFEST.MF", jar_manifest.into_bytes()),
            ],
        )
        .await;
        let bytes = std::fs::read(&jar).unwrap();
        std::fs::remove_file(&jar).unwrap();
        let hash = polyio::sha1_bytes(&bytes);

        let file_name = format!("foo-{case}.jar");
        let cached = cache_file_path(
            ContentType::Mod,
            ProviderId::CurseForge,
            "foo",
            &case.to_string(),
            &file_name,
        )
        .unwrap();
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, &bytes).unwrap();
        let db = &state.services.db;
        artifact_dao::insert_artifact(
            db,
            &hash,
            ContentType::Mod as i64,
            &relative_cache_path(&cached).unwrap(),
            &file_name,
            Some(bytes.len() as i64),
        )
        .await
        .unwrap();
        if let Some(label) = label {
            artifact_dao::upsert_provider_release(
                db,
                ProviderId::CurseForge as i64,
                "foo",
                &case.to_string(),
                &hash,
                "Foo",
                label,
                None,
                "[]",
                "[]",
            )
            .await
            .unwrap();
        }
        artifact_dao::link_cluster_artifact(db, cluster.id, &hash, &file_name)
            .await
            .unwrap();
        oneclient_content::bundles::set_artifact_enabled_to(
            cluster.id,
            &hash,
            false,
            &state.services.content(),
        )
        .await
        .unwrap();

        let diagnosis = CrashDiagnosis::ModLoadFailure {
            problems: vec![ModProblem {
                kind: ModProblemKind::Missing,
                required_by: Some(ModRef::named("bar")),
                dependency: ModRef::with_id("Foo", "foo"),
                wanted: Some("2.0 or later".to_string()),
            }],
        };
        let issues = crash_mod_issues(&state.services, cluster.id, &diagnosis).await;
        let expected = if fits {
            CrashModAction::Enable { hash }
        } else {
            CrashModAction::Install {
                mod_id: "foo".to_string(),
                wanted: vec![vec![VersionRange::at_least("2.0")]],
            }
        };
        assert_eq!(issues[0].target.action, Some(expected), "case {case}");
    }
}
