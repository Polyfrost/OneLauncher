use std::cmp::Ordering;
use std::collections::HashMap;

use chrono::DateTime;
use oneclient_db::dao::artifact as artifact_dao;
use oneclient_db::dao::cluster_bundle as bundle_dao;

use crate::bundles::compare_version_like;
use crate::ctx::ContentCtx;
use crate::error::ContentResult;
use crate::packages::bridge::{Bridges, Game, PackageKey, may_need_bridge};
use crate::packages::local_manifest::JarManifest;
use crate::packages::read_jar_manifest;
use crate::packages::store::{PackageStore, artifact_absolute_path};
use crate::packages::types::LinkedArtifactInfo;
use oneclient_common::domain::ContentType;

struct Copy {
    hash: String,
    name: String,
    version: Option<String>,
    published: Option<i64>,
    from_pack: bool,
    switchable: bool,
}

pub(super) struct DisabledCopy {
    pub hash: String,
    pub name: String,
    pub from_pack: bool,
}

fn newer(a: &Copy, b: &Copy) -> Option<Ordering> {
    if let (Some(left), Some(right)) = (&a.version, &b.version) {
        let by_version = compare_version_like(left, right);
        if by_version != Ordering::Equal {
            return Some(by_version);
        }
    }
    match (a.published, b.published) {
        (Some(left), Some(right)) => Some(left.cmp(&right)),
        _ if a.version.is_some() && b.version.is_some() => Some(Ordering::Equal),
        _ => None,
    }
}

fn keeper(copies: &[Copy]) -> Option<usize> {
    let locked = copies.iter().any(|copy| !copy.switchable);
    let mut candidates = (0..copies.len()).filter(|&index| !locked || !copies[index].switchable);
    let mut best = candidates.next()?;
    for index in candidates {
        match newer(&copies[index], &copies[best])? {
            Ordering::Greater => best = index,
            Ordering::Equal if copies[best].from_pack && !copies[index].from_pack => best = index,
            _ => {}
        }
    }
    Some(best)
}

#[tracing::instrument(level = "debug", skip(ctx))]
pub async fn recheck_duplicates(cluster_id: i64, bundle_name: &str, ctx: &ContentCtx) -> Vec<String> {
    match disable_older_duplicates(cluster_id, bundle_name, ctx).await {
        Ok(disabled) => disabled
            .into_iter()
            .filter(|copy| !copy.from_pack)
            .map(|copy| copy.hash)
            .collect(),
        Err(err) => {
            tracing::warn!(cluster_id, bundle_name, error = %err, "could not check for duplicate mods");
            Vec::new()
        }
    }
}

pub(super) async fn disable_older_duplicates(
    cluster_id: i64,
    bundle_name: &str,
    ctx: &ContentCtx,
) -> ContentResult<Vec<DisabledCopy>> {
    let owners: HashMap<String, Option<String>> =
        bundle_dao::list_bundle_tracked(&ctx.db, cluster_id)
            .await?
            .into_iter()
            .map(|row| (row.hash, row.bundle_name))
            .collect();

    let linked = PackageStore::list_linked_artifacts(cluster_id, ctx).await?;
    let mut found = Vec::new();
    for info in &linked {
        if !info.enabled || info.content_type != ContentType::Mod {
            continue;
        }
        let Some(row) = artifact_dao::get_artifact_by_hash(&ctx.db, &info.hash).await? else {
            continue;
        };
        let Ok(path) = artifact_absolute_path(&row.path) else {
            continue;
        };
        let manifest = read_jar_manifest(&path).await;
        if manifest.mod_id.is_some() {
            found.push((info, manifest));
        }
    }

    let cluster = PackageStore::get_cluster(cluster_id, ctx).await?;
    let game = Game::from(&cluster);
    let candidate = found
        .iter()
        .any(|(_, manifest)| may_need_bridge(ContentType::Mod, &manifest.loaders, game));
    let bridges = if candidate {
        mod_id_bridges(&linked, &found, ctx).await
    } else {
        Bridges::default()
    };

    let groups = group_by_package(found, &owners, bundle_name, game, bridges);

    let mut disabled = Vec::new();
    for (mod_id, copies) in groups.into_values() {
        if copies.len() < 2 || !copies.iter().any(|copy| copy.from_pack) {
            continue;
        }
        let Some(keep) = keeper(&copies) else {
            tracing::debug!(
                mod_id,
                "duplicate mod versions could not be compared, leaving them on"
            );
            continue;
        };
        for (index, copy) in copies.iter().enumerate() {
            if index == keep {
                continue;
            }
            if !copy.switchable {
                tracing::info!(mod_id, file = %copy.name, kept = %copies[keep].name, "older duplicate belongs to a bundle or another pack, leaving it on");
                continue;
            }
            if let Err(err) =
                PackageStore::set_artifact_enabled_to(cluster_id, &copy.hash, false, ctx).await
            {
                tracing::warn!(mod_id, file = %copy.name, error = %err, "could not turn off an older duplicate mod");
                continue;
            }
            tracing::info!(mod_id, file = %copy.name, kept = %copies[keep].name, "turned off an older duplicate mod");
            disabled.push(DisabledCopy {
                hash: copy.hash.clone(),
                name: copy.name.clone(),
                from_pack: copy.from_pack,
            });
        }
    }
    Ok(disabled)
}

fn group_by_package(
    found: Vec<(&LinkedArtifactInfo, JarManifest)>,
    owners: &HashMap<String, Option<String>>,
    bundle_name: &str,
    game: Game<'_>,
    bridges: Bridges,
) -> HashMap<PackageKey, (String, Vec<Copy>)> {
    let mut groups: HashMap<PackageKey, (String, Vec<Copy>)> = HashMap::new();
    for (info, manifest) in found {
        let Some(mod_id) = manifest.mod_id else {
            continue;
        };
        let mod_id = mod_id.to_lowercase();
        let key = PackageKey::new(&*mod_id, ContentType::Mod, &manifest.loaders, game, bridges);

        let owner = owners.get(&info.hash).and_then(Option::as_deref);
        let from_pack = owner == Some(bundle_name);
        let switchable = from_pack || owner.is_none();
        let group = &mut groups.entry(key).or_insert_with(|| (mod_id, Vec::new())).1;
        group.push(Copy {
            name: info
                .display_name
                .clone()
                .unwrap_or_else(|| info.file_name.clone()),
            published: info
                .published_at
                .as_deref()
                .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                .map(|at| at.timestamp()),
            version: manifest.version,
            hash: info.hash.clone(),
            from_pack,
            switchable,
        });
    }
    groups
}

async fn mod_id_bridges(
    linked: &[LinkedArtifactInfo],
    found: &[(&LinkedArtifactInfo, JarManifest)],
    ctx: &ContentCtx,
) -> Bridges {
    let bridges = Bridges::from_linked(linked).with_mod_ids(
        found
            .iter()
            .filter_map(|(_, manifest)| manifest.mod_id.as_deref()),
    );
    if bridges.any() {
        return bridges;
    }
    Bridges::detect(linked, ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneclient_common::domain::GameLoader;

    fn copy(version: Option<&str>, published: Option<i64>, from_pack: bool) -> Copy {
        Copy {
            hash: String::new(),
            name: String::new(),
            version: version.map(str::to_string),
            published,
            from_pack,
            switchable: true,
        }
    }

    #[test]
    fn the_newest_version_is_kept() {
        let copies = [
            copy(Some("0.8.9+mc26.2"), None, true),
            copy(Some("0.9.4+mc26.2"), None, false),
        ];
        assert_eq!(keeper(&copies), Some(1));
    }

    #[test]
    fn a_tie_keeps_the_copy_already_there() {
        let copies = [
            copy(Some("1.0"), None, true),
            copy(Some("1.0"), None, false),
        ];
        assert_eq!(keeper(&copies), Some(1));
    }

    #[test]
    fn missing_versions_fall_back_to_the_publish_date() {
        let copies = [
            copy(None, Some(20), true),
            copy(Some("2.0"), Some(10), false),
        ];
        assert_eq!(keeper(&copies), Some(0));
    }

    #[test]
    fn a_copy_that_cannot_be_switched_off_is_the_one_kept() {
        let mut bundled = copy(Some("0.5"), None, false);
        bundled.switchable = false;
        let copies = [copy(Some("0.6"), None, true), bundled];
        assert_eq!(keeper(&copies), Some(1));
    }

    #[test]
    fn nothing_to_compare_changes_nothing() {
        let copies = [copy(None, None, true), copy(Some("2.0"), None, false)];
        assert_eq!(keeper(&copies), None);
    }
    fn linked(hash: &str, project_id: &str) -> LinkedArtifactInfo {
        LinkedArtifactInfo {
            hash: hash.into(),
            cluster_file_name: format!("{hash}.jar"),
            enabled: true,
            content_type: ContentType::Mod,
            file_name: format!("{hash}.jar"),
            size_bytes: None,
            project_id: Some(project_id.into()),
            version_id: Some(format!("v-{hash}")),
            display_name: None,
            display_version: None,
            provider: Some(oneclient_common::domain::ProviderId::Modrinth),
            published_at: None,
            added_at: None,
            seen_status: oneclient_db::models::SeenStatus::Seen,
        }
    }

    fn jar(id: &str, version: &str, loader: GameLoader) -> JarManifest {
        JarManifest {
            mod_id: Some(id.into()),
            version: Some(version.into()),
            loaders: vec![loader],
            ..JarManifest::default()
        }
    }

    fn groups_on_fabric(bridges: Bridges) -> Vec<usize> {
        let fabric = linked("rl-fabric", "resourcefullib");
        let neoforge = linked("rl-neoforge", "resourcefullib");
        let found = vec![
            (&fabric, jar("resourcefullib", "3.0.12", GameLoader::Fabric)),
            (
                &neoforge,
                jar("resourcefullib", "3.0.12", GameLoader::NeoForge),
            ),
        ];
        let owners = HashMap::from([("rl-fabric".to_string(), Some("pack".to_string()))]);
        let mut sizes: Vec<usize> = group_by_package(
            found,
            &owners,
            "pack",
            Game::new(GameLoader::Fabric, "1.21.1"),
            bridges,
        )
        .into_values()
        .map(|(_, copies)| copies.len())
        .collect();
        sizes.sort_unstable();
        sizes
    }

    #[test]
    fn with_kilt_a_packs_fabric_and_neoforge_copies_are_not_duplicates() {
        assert_eq!(
            groups_on_fabric(Bridges::default().with_mod_ids(["kilt"])),
            vec![1, 1]
        );
    }

    #[test]
    fn without_a_bridge_a_packs_fabric_and_neoforge_copies_are_duplicates() {
        assert_eq!(groups_on_fabric(Bridges::default()), vec![2]);
    }
}
