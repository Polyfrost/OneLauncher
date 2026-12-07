//! `cluster_artifacts` is unique on `(cluster_id, hash)` so duplicate versions
//! of one package are legal rows
//! the newest stays enabled the rest are switched off rather than unlinked

use std::collections::HashMap;

use oneclient_common::domain::ProviderId;

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::bridge::{Game, PackageKey, Packages};
use crate::packages::store::PackageStore;
use crate::packages::types::LinkedArtifactInfo;

struct Copy {
    hash: String,
    enabled: bool,
    published_at: Option<String>,
}

#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn reconcile_duplicate_activity(
    cluster_id: i64,
    ctx: &ContentCtx,
) -> ContentResult<Vec<String>> {
    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let mut switched_off = Vec::new();

    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let game = Game::from(&cluster);
    let shared: Vec<String> = group_duplicates(&linked, &Packages::unbridged(game))
        .into_iter()
        .flat_map(|(_, copies)| copies.into_iter().map(|copy| copy.hash))
        .collect();
    let packages = if shared.is_empty() {
        Packages::unbridged(game)
    } else {
        Packages::load(game, &linked, shared, ctx).await
    };

    for hash in duplicates_to_disable(&linked, &packages) {
        tracing::info!(
            cluster_id,
            %hash,
            "resolving duplicate versions of a package to the newest live one"
        );

        PackageStore::set_artifact_enabled_to(cluster_id, &hash, false, ctx).await?;
        switched_off.push(hash);
    }

    Ok(switched_off)
}

fn duplicates_to_disable(linked: &[LinkedArtifactInfo], packages: &Packages<'_>) -> Vec<String> {
    let mut out = Vec::new();

    for (_, copies) in group_duplicates(linked, packages) {
        let live: Vec<&Copy> = copies.iter().filter(|copy| copy.enabled).collect();
        if live.len() < 2 {
            continue;
        }

        let Some(winner) = newest(live.iter().copied()) else {
            continue;
        };

        out.extend(
            live.iter()
                .filter(|copy| copy.hash != winner)
                .map(|copy| copy.hash.clone()),
        );
    }

    out
}

/// Local files and a bundle's external files have no project to group on so
/// they are left out
/// two of those are two packages not two copies
fn group_duplicates(
    linked: &[LinkedArtifactInfo],
    packages: &Packages<'_>,
) -> Vec<((ProviderId, PackageKey), Vec<Copy>)> {
    let mut by_project: HashMap<(ProviderId, PackageKey), Vec<Copy>> = HashMap::new();

    for info in linked {
        let (Some(provider), Some(project_id)) = (info.provider, info.project_id.as_deref()) else {
            continue;
        };

        by_project
            .entry((
                provider,
                packages.key(project_id, &info.hash, info.content_type),
            ))
            .or_default()
            .push(Copy {
                hash: info.hash.clone(),
                enabled: info.enabled,
                published_at: info.published_at.clone(),
            });
    }

    by_project.retain(|_, copies| copies.len() > 1);
    by_project.into_iter().collect()
}

/// `published_at` is RFC 3339 so string order matches time order
/// undated copies lose to dated ones and an all-undated group still picks one
fn newest<'a>(copies: impl IntoIterator<Item = &'a Copy>) -> Option<String> {
    copies
        .into_iter()
        .max_by(|a, b| a.published_at.cmp(&b.published_at))
        .map(|copy| copy.hash.clone())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;
    use crate::packages::GameLoader;
    use crate::packages::bridge::tests::{connector, kilt};

    fn plain() -> Packages<'static> {
        Packages::unbridged(Game::new(GameLoader::Fabric, "1.21.1"))
    }
    use oneclient_common::domain::ContentType;
    use oneclient_db::models::SeenStatus;

    fn info(
        project_id: Option<&str>,
        hash: &str,
        enabled: bool,
        published_at: Option<&str>,
    ) -> LinkedArtifactInfo {
        LinkedArtifactInfo {
            hash: hash.into(),
            cluster_file_name: format!("{hash}.jar"),
            enabled,
            content_type: ContentType::Mod,
            file_name: format!("{hash}.jar"),
            size_bytes: None,
            project_id: project_id.map(Into::into),
            version_id: Some(format!("v-{hash}")),
            display_name: None,
            display_version: None,
            provider: project_id.map(|_| ProviderId::Modrinth),
            published_at: published_at.map(Into::into),
            added_at: None,
            seen_status: SeenStatus::Seen,
        }
    }

    fn copies(specs: &[(&str, bool, Option<&str>)]) -> Vec<Copy> {
        specs
            .iter()
            .map(|(hash, enabled, published)| Copy {
                hash: (*hash).into(),
                enabled: *enabled,
                published_at: published.map(Into::into),
            })
            .collect()
    }

    #[test]
    fn the_newest_publication_wins() {
        let picked = newest(&copies(&[
            ("old", true, Some("2026-01-01T00:00:00Z")),
            ("new", false, Some("2026-06-01T00:00:00Z")),
            ("middle", false, Some("2026-03-01T00:00:00Z")),
        ]));

        assert_eq!(
            picked.as_deref(),
            Some("new"),
            "being enabled does not win it"
        );
    }

    #[test]
    fn a_dated_copy_beats_an_undated_one() {
        let picked = newest(&copies(&[
            ("undated", true, None),
            ("dated", false, Some("2026-01-01T00:00:00Z")),
        ]));

        assert_eq!(picked.as_deref(), Some("dated"));
    }

    #[test]
    fn an_undated_group_still_picks_one() {
        let picked = newest(&copies(&[("a", false, None), ("b", false, None)]));

        assert!(
            picked.is_some(),
            "a group with no dates must not go unresolved"
        );
    }

    #[test]
    fn only_projects_with_several_copies_are_reconciled() {
        let groups = group_duplicates(
            &[
                info(Some("sodium"), "s1", true, None),
                info(Some("sodium"), "s2", true, None),
                info(Some("lithium"), "l1", true, None),
            ],
            &plain(),
        );

        assert_eq!(groups.len(), 1, "a single copy is nothing to resolve");
        assert_eq!(groups[0].0.1, plain().key("sodium", "s1", ContentType::Mod));
        assert_eq!(groups[0].1.len(), 2);
    }

    #[test]
    fn the_newest_live_copy_survives_and_the_rest_go_quiet() {
        let mut disable = duplicates_to_disable(
            &[
                info(Some("sodium"), "old", true, Some("2026-01-01T00:00:00Z")),
                info(Some("sodium"), "new", true, Some("2026-06-01T00:00:00Z")),
                info(Some("sodium"), "middle", true, Some("2026-03-01T00:00:00Z")),
            ],
            &plain(),
        );
        disable.sort();
        assert_eq!(disable, vec!["middle".to_string(), "old".to_string()]);
    }

    #[test]
    fn a_copy_that_is_already_off_is_not_counted_as_a_conflict() {
        let disable = duplicates_to_disable(
            &[
                info(Some("sodium"), "live", true, Some("2026-01-01T00:00:00Z")),
                info(Some("sodium"), "off", false, Some("2026-06-01T00:00:00Z")),
            ],
            &plain(),
        );

        assert!(
            disable.is_empty(),
            "one live copy is not a duplicate, however many switched-off copies sit beside it"
        );
    }

    #[test]
    fn the_user_disabling_the_newest_copy_is_left_standing() {
        let disable = duplicates_to_disable(
            &[
                info(Some("sodium"), "chosen", true, Some("2026-01-01T00:00:00Z")),
                info(
                    Some("sodium"),
                    "newest",
                    false,
                    Some("2026-06-01T00:00:00Z"),
                ),
            ],
            &plain(),
        );

        assert!(
            disable.is_empty(),
            "picking the older version on purpose must not be undone, and the newest must not be \
             switched back on"
        );
    }

    #[test]
    fn a_project_with_no_live_copy_at_all_is_left_alone() {
        let disable = duplicates_to_disable(
            &[
                info(Some("sodium"), "a", false, Some("2026-01-01T00:00:00Z")),
                info(Some("sodium"), "b", false, Some("2026-06-01T00:00:00Z")),
            ],
            &plain(),
        );

        assert!(disable.is_empty());
    }

    #[test]
    fn content_with_no_project_is_left_alone() {
        let groups = group_duplicates(
            &[
                info(None, "local-1", true, None),
                info(None, "local-2", true, None),
            ],
            &plain(),
        );

        assert!(
            groups.is_empty(),
            "two local files are two packages, not two copies of one"
        );
    }

    fn resourcefullib() -> Vec<LinkedArtifactInfo> {
        vec![
            info(Some("kilt"), "kilt", true, None),
            info(
                Some("resourcefullib"),
                "rl-fabric",
                true,
                Some("2026-01-01T00:00:00Z"),
            ),
            info(
                Some("resourcefullib"),
                "rl-neoforge",
                true,
                Some("2026-06-01T00:00:00Z"),
            ),
        ]
    }

    fn loaders(pairs: &[(&str, GameLoader)]) -> HashMap<String, Vec<GameLoader>> {
        pairs
            .iter()
            .map(|(hash, loader)| ((*hash).to_string(), vec![*loader]))
            .collect()
    }

    fn on_fabric(
        bridges: crate::packages::bridge::Bridges,
        known: &[(&str, GameLoader)],
    ) -> Packages<'static> {
        Packages::new(
            Game::new(GameLoader::Fabric, "1.21.1"),
            bridges,
            loaders(known),
        )
    }

    #[test]
    fn with_kilt_both_loader_builds_stay_on() {
        let packages = on_fabric(
            kilt(),
            &[
                ("rl-fabric", GameLoader::Fabric),
                ("rl-neoforge", GameLoader::NeoForge),
            ],
        );

        assert!(
            duplicates_to_disable(&resourcefullib(), &packages).is_empty(),
            "nothing is switched off, so the launch cleanup leaves both jars in mods"
        );
    }

    #[test]
    fn without_a_bridge_the_older_loader_build_is_switched_off() {
        let packages = on_fabric(
            Default::default(),
            &[
                ("rl-fabric", GameLoader::Fabric),
                ("rl-neoforge", GameLoader::NeoForge),
            ],
        );

        assert_eq!(
            duplicates_to_disable(&resourcefullib(), &packages),
            vec!["rl-fabric".to_string()]
        );
    }

    #[test]
    fn with_kilt_two_neoforge_builds_still_resolve_to_the_newest() {
        let mut linked = resourcefullib();
        linked.push(info(
            Some("resourcefullib"),
            "rl-neoforge-old",
            true,
            Some("2026-03-01T00:00:00Z"),
        ));
        let packages = on_fabric(
            kilt(),
            &[
                ("rl-fabric", GameLoader::Fabric),
                ("rl-neoforge", GameLoader::NeoForge),
                ("rl-neoforge-old", GameLoader::NeoForge),
            ],
        );

        assert_eq!(
            duplicates_to_disable(&linked, &packages),
            vec!["rl-neoforge-old".to_string()]
        );
    }

    #[test]
    fn forge_and_neoforge_copies_on_neoforge_1_20_1_still_dedup() {
        let linked = vec![
            info(Some("connector"), "connector", true, None),
            info(Some("jei"), "jei-forge", true, Some("2026-01-01T00:00:00Z")),
            info(
                Some("jei"),
                "jei-neoforge",
                true,
                Some("2026-06-01T00:00:00Z"),
            ),
        ];
        let packages = Packages::new(
            Game::new(GameLoader::NeoForge, "1.20.1"),
            connector(),
            loaders(&[
                ("jei-forge", GameLoader::Forge),
                ("jei-neoforge", GameLoader::NeoForge),
            ]),
        );

        assert_eq!(
            duplicates_to_disable(&linked, &packages),
            vec!["jei-forge".to_string()]
        );
    }

    #[test]
    fn the_disabled_set_is_unchanged_without_any_bridge_candidate() {
        let disabled: HashSet<String> = duplicates_to_disable(&resourcefullib(), &plain())
            .into_iter()
            .collect();
        assert_eq!(disabled, HashSet::from(["rl-fabric".to_string()]));
    }
}
