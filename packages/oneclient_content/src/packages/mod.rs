pub mod activity;
pub mod bad_modpacks;
pub mod bad_mods;
pub mod dependencies;
pub mod dependents;
pub mod error;
pub mod fabric_version;
pub mod local_manifest;
pub mod metadata_cache;
pub mod minecraft_fit;
pub mod mod_version;
pub mod provider;
pub mod release_migration;
pub mod store;
pub mod types;
pub mod updates;

mod file_identity;
pub mod markdown;

// Re-exported so `oneclient_core::packages::ContentType` keeps working
pub use activity::reconcile_duplicate_activity;
pub use bad_modpacks::{
    fetch_bad_modpacks, fetch_modpack_explanation, load_bad_modpacks, refresh_bad_modpacks,
};
pub use bad_mods::{
    BadMod, BadModAlternative, BadModList, ProjectIds, ResolvedAlternative, fetch_bad_mods,
    fetch_explanation, fetch_improvements, load_bad_mods, refresh_bad_mods, resolve_alternatives,
};
pub use dependencies::{
    DependencyResolution, ModInstallTarget, ModLookup, ResolvedDependency, artifact_mod_id,
    find_mod_for_cluster, pick_version, resolve_required, resolves_dependencies,
};
pub use error::{PackageError, PackageResult};
pub use file_identity::{FileIdentity, curseforge_fingerprint};
pub use local_manifest::{
    JarDependencies, JarManifest, read_jar_bundled_mod_ids, read_jar_dependencies, read_jar_icon,
    read_jar_loader, read_jar_manifest,
};
pub use metadata_cache::{
    CachedPackageMeta, cached_project_detail, fetch_package_meta, get_version_cached,
    read_cached_package_meta,
};
pub use dependents::{
    DependentPackage, DisableImpact, DisablePlan, DisableRoot, apply_disable, disable_impact,
    ensure_cluster_dependencies, plan_disable,
};
pub use oneclient_common::domain::{ContentType, GameLoader, HashAlgorithm, ProviderId};
pub use provider::{PackageProvider, PackageProviderRegistry};
pub use store::{LiveSync, LocalImportReport, PackageStore};
pub use types::*;
pub use updates::{
    BrowserPackageUpdate, BrowserUpdateCheck, apply_browser_package_update,
    cached_browser_package_updates, check_browser_package_updates, refresh_browser_package_updates,
    refresh_browser_package_updates_for, skip_browser_package_update,
};


// Dependency resolution and content writes from any launcher entry point can
// overlap. Undo needs both to settle before it checks and removes links.
static PACKAGE_MUTATIONS: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

pub async fn package_mutation_guard() -> tokio::sync::RwLockReadGuard<'static, ()> {
    PACKAGE_MUTATIONS.read().await
}

type InstanceLock = std::sync::Arc<tokio::sync::RwLock<()>>;
type WeakInstanceLock = std::sync::Weak<tokio::sync::RwLock<()>>;

static INSTANCES: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<i64, WeakInstanceLock>>,
> = std::sync::LazyLock::new(Default::default);

/// Long enough for another quick change to finish, short enough to answer a button press
const INSTANCE_IDLE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

fn instance_lock(cluster_id: i64) -> InstanceLock {
    let mut locks = INSTANCES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.retain(|_, lock| lock.strong_count() > 0);
    if let Some(lock) = locks.get(&cluster_id).and_then(std::sync::Weak::upgrade) {
        return lock;
    }
    let lock = InstanceLock::default();
    locks.insert(cluster_id, std::sync::Arc::downgrade(&lock));
    lock
}

/// Held by an install from resolving to linking. Installs may overlap, but nothing they were
/// planned around is taken out meanwhile.
/// Always taken before a package mutation guard, never while holding one.
pub async fn instance_install_guard(cluster_id: i64) -> tokio::sync::OwnedRwLockReadGuard<()> {
    instance_lock(cluster_id).read_owned().await
}

/// Keeps every other install and removal out of an instance. Same order as
/// [`instance_install_guard`].
pub async fn instance_package_guard(cluster_id: i64) -> tokio::sync::OwnedRwLockWriteGuard<()> {
    instance_lock(cluster_id).write_owned().await
}

/// [`instance_package_guard`] for something the user is waiting on: `None` once it is clear
/// that an install, possibly a long download, is using the instance.
pub async fn idle_instance_package_guard(
    cluster_id: i64,
) -> Option<tokio::sync::OwnedRwLockWriteGuard<()>> {
    tokio::time::timeout(INSTANCE_IDLE_WAIT, instance_package_guard(cluster_id))
        .await
        .ok()
}

pub async fn exclusive_package_mutation_guard() -> tokio::sync::RwLockWriteGuard<'static, ()> {
    PACKAGE_MUTATIONS.write().await
}

/// `None` while any content change runs. Queuing instead would also hold up every later
/// change in every instance until that one, possibly a long download, ends.
pub fn try_exclusive_package_mutation_guard() -> Option<tokio::sync::RwLockWriteGuard<'static, ()>>
{
    PACKAGE_MUTATIONS.try_write().ok()
}
