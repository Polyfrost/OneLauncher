use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::LauncherState;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UndoPackage {
    pub provider: oneclient_content::packages::ProviderId,
    pub project_id: String,
    pub hash: String,
    pub name: String,
    pub content_type: oneclient_content::packages::ContentType,
    pub added_at: String,
}

/// The exact links one install added.
#[derive(Clone, Debug)]
pub struct InstallUndo {
    token: uuid::Uuid,
    pub cluster_id: i64,
    pub packages: Vec<UndoPackage>,
    claimed: Arc<AtomicBool>,
}

impl PartialEq for InstallUndo {
    fn eq(&self, other: &Self) -> bool {
        self.token == other.token
    }
}

impl Eq for InstallUndo {}

impl InstallUndo {
    pub fn claim(&self) -> bool {
        !self.claimed.swap(true, Ordering::AcqRel)
    }

    pub fn release(&self) {
        self.claimed.store(false, Ordering::Release);
    }

    #[must_use]
    pub fn new(cluster_id: i64, packages: Vec<UndoPackage>) -> Self {
        Self {
            token: uuid::Uuid::new_v4(),
            cluster_id,
            packages,
            claimed: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn target_name(&self) -> &str {
        self.packages
            .first()
            .map_or("", |package| package.name.as_str())
    }
}

/// Forge mods up to 1.12.2 declare dependencies in code, so nothing can tell whether another mod
/// needs this one and Undo would always refuse
pub(super) async fn can_verify(
    content_type: &oneclient_content::packages::ContentType,
    cluster_id: i64,
    state: &LauncherState,
) -> bool {
    if *content_type != oneclient_content::packages::ContentType::Mod {
        return true;
    }
    state
        .clusters
        .get(cluster_id)
        .await
        .is_ok_and(|cluster| !has_undeclared_dependencies(cluster.mc_loader, &cluster.mc_version))
}

fn has_undeclared_dependencies(
    loader: oneclient_content::packages::GameLoader,
    mc_version: &str,
) -> bool {
    matches!(loader, oneclient_content::packages::GameLoader::Forge)
        && oneclient_common::parse_mc_version(mc_version).is_some_and(|version| version.major <= 12)
}

/// What a cluster held before an install ran
pub(super) struct ClusterSnapshot {
    hashes: HashSet<String>,
    /// A project already present means the install replaced a version, which
    /// Undo could not put back
    projects: HashSet<(i64, String)>,
}

impl ClusterSnapshot {
    pub(super) async fn take(cluster_id: i64, state: &LauncherState) -> Option<Self> {
        let rows = oneclient_db::dao::artifact::list_cluster_artifacts_detailed(
            &state.services.db,
            cluster_id,
        )
        .await
        .inspect_err(|err| tracing::warn!(cluster_id, %err, "cannot offer Undo without a baseline"))
        .ok()?;

        let identities = oneclient_db::dao::artifact::list_cluster_release_identities(
            &state.services.db, cluster_id,
        )
        .await
        .inspect_err(|err| tracing::warn!(cluster_id, %err, "cannot offer Undo without all existing release identities"))
        .ok()?;

        Some(Self::from_links(
            rows.into_iter().map(|row| row.hash),
            identities,
        ))
    }

    fn from_links(
        hashes: impl IntoIterator<Item = String>,
        identities: Vec<oneclient_db::models::ClusterReleaseIdentityRow>,
    ) -> Self {
        Self {
            hashes: hashes.into_iter().collect(),
            projects: identities
                .into_iter()
                .map(|row| (row.provider, row.project_id))
                .collect(),
        }
    }

    fn is_new(&self, package: &UndoPackage) -> bool {
        !self.hashes.contains(&package.hash)
            && !self
                .projects
                .contains(&(package.provider as i64, package.project_id.clone()))
    }
}

/// A new link can still point to a pack another instance already uses.
pub(super) async fn plan_linked_undo(
    snapshot: Option<&ClusterSnapshot>,
    cluster_id: i64,
    target: UndoPackage,
    dependencies: Vec<UndoPackage>,
    ctx: &oneclient_content::ContentCtx,
) -> Option<InstallUndo> {
    let undo = plan_undo(snapshot, cluster_id, target, dependencies)?;
    let target = undo.packages.first()?;
    if target.content_type.is_global()
        && !oneclient_content::bundles::can_undo_artifact(
            cluster_id,
            &target.hash,
            &target.added_at,
            ctx,
        )
        .await
        .inspect_err(|err| tracing::warn!(%err, "cannot verify shared install ownership"))
        .unwrap_or(false)
    {
        return None;
    }
    Some(undo)
}

/// Undo is offered only when the install added something that was not in the
/// instance before
///
/// A reinstall, or a new version that superseded an older one, changes content
/// the user already had, so it gets no Undo rather than one that cannot restore it
fn plan_undo(
    snapshot: Option<&ClusterSnapshot>,
    cluster_id: i64,
    target: UndoPackage,
    dependencies: Vec<UndoPackage>,
) -> Option<InstallUndo> {
    let snapshot = snapshot?;
    if !snapshot.is_new(&target) {
        return None;
    }

    let mut packages = vec![target];
    packages.extend(
        dependencies
            .into_iter()
            .filter(|package| snapshot.is_new(package)),
    );

    Some(InstallUndo::new(cluster_id, packages))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneclient_content::packages::ProviderId;

    fn package(project: &str, hash: &str) -> UndoPackage {
        UndoPackage {
            provider: ProviderId::Modrinth,
            project_id: project.into(),
            hash: hash.into(),
            name: project.into(),
            content_type: oneclient_content::packages::ContentType::Mod,
            added_at: "original-link".to_string(),
        }
    }

    fn snapshot(installed: &[(&str, &str)]) -> ClusterSnapshot {
        ClusterSnapshot {
            hashes: installed.iter().map(|(_, hash)| hash.to_string()).collect(),
            projects: installed
                .iter()
                .map(|(project, _)| (ProviderId::Modrinth as i64, project.to_string()))
                .collect(),
        }
    }

    #[tokio::test]
    async fn only_the_first_owner_of_a_shared_pack_gets_an_undo_offer() {
        use oneclient_common::domain::{ContentType, GameLoader};
        use oneclient_content::ContentCtx;
        use oneclient_db::{
            dao::artifact,
            models::{ClusterKind, NewCluster},
        };
        let dir = polyio::tempdir().await.unwrap();
        let db = oneclient_db::connect(dir.dir_path().join("test.db"))
            .await
            .unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = ContentCtx::new(
            db,
            oneclient_net::RequestClient::new(oneclient_net::NetConfig::default()).unwrap(),
            oneclient_events::EventBus::new(tx),
            oneclient_content::packages::PackageProviderRegistry::new(),
            Default::default(),
        );
        let mut owners = Vec::new();
        for name in ["one", "two"] {
            let folder = dir.dir_path().join(name);
            let cluster = oneclient_db::dao::cluster::insert(
                &ctx.db,
                &NewCluster {
                    name,
                    folder_name: folder.to_str().unwrap(),
                    mc_version: "1.21.1",
                    mc_loader: GameLoader::Fabric as i64,
                    mc_loader_version: None,
                    setting_profile_name: None,
                    stage: 0,
                    kind: ClusterKind::OneClient as i64,
                    user_created: 1,
                    description: None,
                    tags: "[]",
                    cover_path: None,
                },
            )
            .await
            .unwrap();
            owners.push(cluster.id);
        }
        let mut target = package("pack", "same-hash");
        target.content_type = ContentType::ResourcePack;
        artifact::insert_artifact(
            &ctx.db,
            &target.hash,
            target.content_type as i64,
            "pack.zip",
            "pack.zip",
            None,
        )
        .await
        .unwrap();
        for (index, id) in owners.iter().copied().enumerate() {
            let (_, added) = artifact::link_cluster_artifact_recording_addition(
                &ctx.db,
                id,
                &target.hash,
                "pack.zip",
            )
            .await
            .unwrap();
            target.added_at = added.unwrap();
            let offer =
                plan_linked_undo(Some(&snapshot(&[])), id, target.clone(), vec![], &ctx).await;
            assert_eq!(offer.is_some(), index == 0);
        }
        assert_eq!(
            oneclient_content::bundles::sharing_clusters(owners[1], &target.hash, &ctx)
                .await
                .unwrap()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn a_new_package_and_its_new_dependencies_can_be_undone() {
        let before = snapshot(&[("fabric-api", "f1")]);

        let undo = plan_undo(
            Some(&before),
            7,
            package("sodium", "s1"),
            vec![package("indium", "i1")],
        )
        .expect("a package the instance never had is undoable");

        assert_eq!(undo.cluster_id, 7);
        let hashes: Vec<_> = undo.packages.iter().map(|p| p.hash.as_str()).collect();
        assert_eq!(hashes, ["s1", "i1"]);
    }

    #[test]
    fn a_dependency_the_instance_already_had_is_never_undone() {
        let before = snapshot(&[("fabric-api", "f1")]);

        let undo = plan_undo(
            Some(&before),
            1,
            package("sodium", "s1"),
            vec![package("fabric-api", "f1"), package("indium", "i1")],
        )
        .unwrap();

        let hashes: Vec<_> = undo.packages.iter().map(|p| p.hash.as_str()).collect();
        assert_eq!(hashes, ["s1", "i1"]);
    }

    #[test]
    fn an_update_or_reinstall_gets_no_undo() {
        let before = snapshot(&[("sodium", "s1")]);

        // Same file again
        assert!(plan_undo(Some(&before), 1, package("sodium", "s1"), vec![]).is_none());
        // A newer version replaced the old one, which Undo could not restore
        assert!(plan_undo(Some(&before), 1, package("sodium", "s2"), vec![]).is_none());
    }

    #[test]
    fn replacing_a_release_through_another_provider_alias_gets_no_undo() {
        use oneclient_db::models::ClusterReleaseIdentityRow;

        let identities = [
            (ProviderId::Modrinth, "modrinth-project"),
            (ProviderId::CurseForge, "curseforge-project"),
        ]
        .map(|(provider, project_id)| ClusterReleaseIdentityRow {
            hash: "original-file".into(),
            provider: provider as i64,
            project_id: project_id.into(),
            version_id: "original-release".into(),
        });
        let before = ClusterSnapshot::from_links(["original-file".into()], identities.into());
        let update = UndoPackage {
            provider: ProviderId::CurseForge,
            ..package("curseforge-project", "new-file")
        };

        assert!(plan_undo(Some(&before), 1, update, vec![]).is_none());
    }

    #[test]
    fn no_baseline_means_no_undo() {
        assert!(plan_undo(None, 1, package("sodium", "s1"), vec![]).is_none());
    }

    #[test]
    fn an_undo_failure_releases_the_action_for_retry() {
        let undo = plan_undo(Some(&snapshot(&[])), 1, package("sodium", "s1"), vec![]).unwrap();
        assert!(undo.claim());
        undo.release();

        let retry = undo.clone();
        assert!(retry.claim());
        assert!(!undo.claim());
    }

    #[test]
    fn an_undo_can_only_be_claimed_once() {
        let undo = plan_undo(Some(&snapshot(&[])), 1, package("sodium", "s1"), vec![]).unwrap();

        assert!(undo.claim());
        assert!(!undo.claim());
        assert!(!undo.clone().claim());
    }
}
