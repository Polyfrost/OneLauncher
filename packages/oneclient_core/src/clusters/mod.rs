mod bundle_setup;
pub(crate) mod java_override;
mod last_account;
mod loader_update;
mod migrate;
pub(crate) mod modpack;
mod modpack_import;
mod modpack_update;
pub(crate) mod prepare;
mod provision;
mod release_migration;
mod reset;
mod share;
mod unlink_legacy;

pub use bundle_setup::{
    UNCREATED_CLUSTER, bundle_plan, bundle_taken, is_default_bundle, is_default_file, pkg_key,
    set_archive_selected, set_up_bundles,
};
pub use java_override::{JavaInUse, apply_bundle_java_override, java_runtime_in_use};
pub use last_account::{
    account_prompt_skipped, last_account, set_account_prompt_skipped, set_last_account,
};
pub(crate) use loader_update::loader_version_offered;
pub use loader_update::{
    LoaderCheck, LoaderUpdateText, answer_loader_update, apply_loader_update, auto_update_loader,
    available_loader_update, loader_update_check, loader_update_policy, loader_update_prompt,
    set_loader_update_policy, set_loader_version,
};
pub use migrate::apply_remote_migrations;
pub use modpack::{
    FlaggedModpack, ModpackCluster, ModpackSource, PackChoices, PreparedModpack,
    create_modpack_instance, install_modpack_instance, prepare_modpack, repair_modpack_cluster,
    update_modpack_cluster,
};
pub(crate) use modpack_import::flag_pack_mods;
pub use modpack_import::{
    ExistingPack, FlaggedPackMod, ImportedModpack, LoaderPlan, PreparedImport,
    has_imported_modpacks, import_modpack_into_cluster, list_imported_modpacks,
    modpack_file_sources, prepare_modpack_import, release_imported_modpacks,
    remove_imported_modpack,
};
pub use modpack_update::{
    ModpackUpdateOffer, ModpackUpdateText, offer_modpack_update, refresh_modpack_update,
};
pub(crate) use prepare::cluster_version_info;
pub use prepare::{
    estimate_cluster_download, prepare_cluster, prepare_cluster_locked, required_java_major,
};
pub use provision::{ensure_from_bundles, ensure_from_versions};
pub use release_migration::{
    MigrationOutcome, MigrationPartners, OfferLookup, ReleaseMigrationOffer, can_migrate_manually,
    copy_configs, manual_migration_partners, migrate_release_packages,
    migrate_release_packages_with, rank_migration_sources, rank_migration_targets,
    record_new_versions, release_migration_offer,
};
pub use reset::{ResetClaim, ResetReport, is_resetting, reset_cluster, reset_unfinished};
pub use share::{
    ExportMode, ExportOptions, SettingsChoice, SharedCluster, collect_chosen_settings,
    export_cluster, export_cluster_with, list_embedded_files, list_setting_files,
};
pub use unlink_legacy::{SweepReport, unlink_legacy_cluster_content};

pub use oneclient_cluster::{
    Cluster, ClusterError, ClusterKind, ClusterLinkTarget, ClusterManager, ClusterStage,
    ClusterUpdate, CreateClusterOptions, DirTarget,
};
