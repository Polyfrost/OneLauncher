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

/// Undo is offered only when the install added something that was not in the
/// instance before
///
/// A reinstall, or a new version that superseded an older one, changes content
/// the user already had, so it gets no Undo rather than one that cannot restore it
pub(super) fn plan_undo(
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
