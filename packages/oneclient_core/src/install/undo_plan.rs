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

    /// Whether it's being undone right now
    #[must_use]
    pub fn is_claimed(&self) -> bool {
        self.claimed.load(Ordering::Acquire)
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
