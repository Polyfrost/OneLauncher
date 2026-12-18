use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use oneclient_common::domain::GameLoader;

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

pub(super) fn can_offer_undo(loader: GameLoader, mc_version: &str) -> bool {
    loader != GameLoader::Forge
        || mc_version
            .split('.')
            .nth(1)
            .and_then(|minor| minor.parse::<u32>().ok())
            .is_some_and(|minor| minor >= 13)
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

    #[test]
    fn legacy_forge_gets_no_undo() {
        assert!(!can_offer_undo(GameLoader::Forge, "1.8.9"));
        assert!(!can_offer_undo(GameLoader::Forge, "1.12.2"));
        assert!(can_offer_undo(GameLoader::Forge, "1.20.1"));
        assert!(can_offer_undo(GameLoader::Fabric, "1.8.9"));
    }

    #[test]
    fn an_undo_failure_releases_the_action_for_retry() {
        let undo = InstallUndo::new(1, vec![package("sodium", "s1")]);
        assert!(undo.claim());
        undo.release();

        let retry = undo.clone();
        assert!(retry.claim());
        assert!(!undo.claim());
    }

    #[test]
    fn an_undo_can_only_be_claimed_once() {
        let undo = InstallUndo::new(1, vec![package("sodium", "s1")]);

        assert!(undo.claim());
        assert!(!undo.claim());
        assert!(!undo.clone().claim());
    }
}
