//! `cluster_artifacts` is unique on `(cluster_id, hash)` so duplicate versions
//! of one package are legal rows
//! the newest that runs on the cluster's Minecraft version stays enabled the rest
//! are switched off rather than unlinked

use std::collections::{HashMap, HashSet};

use oneclient_common::domain::{ContentType, ProviderId};

use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::dependencies::artifact_path;
use crate::packages::local_manifest::read_jar_mod_id;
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
    let unfit = unfit_duplicates(cluster_id, &linked, ctx).await?;
    let mut switched_off = Vec::new();

    for hash in duplicates_to_disable(&linked, &unfit) {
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

async fn unfit_duplicates(
    cluster_id: i64,
    linked: &[LinkedArtifactInfo],
    ctx: &ContentCtx,
) -> ContentResult<HashSet<String>> {
    let contested: HashSet<String> = live_duplicates(linked)
        .into_iter()
        .flatten()
        .map(|copy| copy.hash)
        .collect();
    let mut unfit = HashSet::new();
    if contested.is_empty() {
        return Ok(unfit);
    }

    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    for info in linked
        .iter()
        .filter(|info| info.content_type == ContentType::Mod && contested.contains(&info.hash))
    {
        if let Some(jar) = artifact_path(&info.hash, ctx).await
            && let Some(id) = read_jar_mod_id(&jar).await
            && !id.runs_on(&cluster.mc_version)
        {
            unfit.insert(info.hash.clone());
        }
    }

    Ok(unfit)
}

fn live_duplicates(linked: &[LinkedArtifactInfo]) -> Vec<Vec<Copy>> {
    group_duplicates(linked)
        .into_iter()
        .map(|(_, mut copies)| {
            copies.retain(|copy| copy.enabled);
            copies
        })
        .filter(|live| live.len() > 1)
        .collect()
}

fn duplicates_to_disable(linked: &[LinkedArtifactInfo], unfit: &HashSet<String>) -> Vec<String> {
    let mut out = Vec::new();

    for live in live_duplicates(linked) {
        let fitting = live.iter().filter(|copy| !unfit.contains(&copy.hash));
        let Some(winner) = newest(fitting).or_else(|| newest(&live)) else {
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
fn group_duplicates(linked: &[LinkedArtifactInfo]) -> Vec<((ProviderId, String), Vec<Copy>)> {
    let mut by_project: HashMap<(ProviderId, String), Vec<Copy>> = HashMap::new();

    for info in linked {
        let (Some(provider), Some(project_id)) = (info.provider, info.project_id.clone()) else {
            continue;
        };

        by_project
            .entry((provider, project_id))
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
    use super::*;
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
        let groups = group_duplicates(&[
            info(Some("sodium"), "s1", true, None),
            info(Some("sodium"), "s2", true, None),
            info(Some("lithium"), "l1", true, None),
        ]);

        assert_eq!(groups.len(), 1, "a single copy is nothing to resolve");
        assert_eq!(groups[0].0.1, "sodium");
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
            &HashSet::new(),
        );
        disable.sort();
        assert_eq!(disable, vec!["middle".to_string(), "old".to_string()]);
    }

    #[test]
    fn a_newer_copy_for_another_minecraft_version_loses_to_one_that_runs() {
        let copies = [
            info(
                Some("fabric-api"),
                "old",
                true,
                Some("2026-07-28T08:48:35Z"),
            ),
            info(
                Some("fabric-api"),
                "fits",
                true,
                Some("2026-12-04T14:35:28Z"),
            ),
            info(
                Some("fabric-api"),
                "other",
                true,
                Some("2026-12-13T11:56:02Z"),
            ),
        ];

        let mut disable = duplicates_to_disable(&copies, &HashSet::from(["other".into()]));
        disable.sort();
        assert_eq!(disable, vec!["old".to_string(), "other".to_string()]);

        let none_fit = copies.iter().map(|copy| copy.hash.clone()).collect();
        let mut disable = duplicates_to_disable(&copies, &none_fit);
        disable.sort();
        assert_eq!(disable, vec!["fits".to_string(), "old".to_string()]);
    }

    #[test]
    fn a_copy_that_is_already_off_is_not_counted_as_a_conflict() {
        let disable = duplicates_to_disable(
            &[
                info(Some("sodium"), "live", true, Some("2026-01-01T00:00:00Z")),
                info(Some("sodium"), "off", false, Some("2026-06-01T00:00:00Z")),
            ],
            &HashSet::new(),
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
            &HashSet::new(),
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
            &HashSet::new(),
        );

        assert!(disable.is_empty());
    }

    #[test]
    fn content_with_no_project_is_left_alone() {
        let groups = group_duplicates(&[
            info(None, "local-1", true, None),
            info(None, "local-2", true, None),
        ]);

        assert!(
            groups.is_empty(),
            "two local files are two packages, not two copies of one"
        );
    }
}
