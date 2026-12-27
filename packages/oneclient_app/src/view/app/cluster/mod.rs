pub mod logs;
mod overview;
pub(crate) mod package_manager;

mod account_prompt_row;
mod bisect;
mod cluster_settings;
mod datapacks;
mod folder_list;
mod imported_modpacks;
mod litematica;
mod modpack_settings;
mod mods;
mod process_logs;
mod screenshots;
mod shaders;
mod textures;
mod worlds;

pub use litematica::{ClusterLitematica, is_litematica};
pub use logs::{ClusterLogs, OpenGameOutput};
pub use overview::ClusterOverview;

pub(crate) use bisect::{BisectBanner, BisectQuestion, FindProblemModRow};
pub use cluster_settings::{ClusterSettings, open_game_settings};
pub use datapacks::ClusterDataPacks;
pub(crate) use folder_list::{
    confirm_dialog, dialog, dialog_at, layout_toggle, state_panel, supports_datapacks,
};
pub use mods::ClusterMods;
pub use process_logs::ProcessLogs;
pub use screenshots::ClusterScreenshots;
pub use shaders::ClusterShaders;
pub use textures::ClusterTextures;
pub use worlds::ClusterWorlds;

use freya::prelude::*;
use oneclient_core::clusters::Cluster;

use crate::i18n::t;
use crate::theme::{colors, text_size};

/// A missing named group must remain missing so launch can offer recovery.
pub(crate) fn available_game_dir(cluster: &Cluster) -> Option<std::path::PathBuf> {
    if cluster.missing_shared_group().is_some() {
        return None;
    }
    cluster.game_dir().ok()
}

pub(crate) fn missing_group_panel(cluster_id: i64, group: &str) -> Element {
    use crate::components::IconType;
    folder_list::content_empty(
        IconType::Folder,
        t("oneclient.cluster.settings.dedicated_dir.missing_title"),
        Some(crate::i18n::tf(
            "oneclient.cluster.settings.dedicated_dir.missing_hint",
            &[&group],
        )),
        vec![
            folder_list::toolbar_action(
                IconType::Settings01,
                t("oneclient.routes.cluster_settings"),
            )
            .on_press(move |_| {
                crate::layout::replace_route(crate::routes::Route::ClusterSettings { cluster_id })
            })
            .into_element(),
        ],
    )
}

pub(crate) fn cluster_not_found() -> Element {
    rect()
        .width(Size::fill())
        .height(Size::fill())
        .center()
        .child(
            label()
                .text(t("oneclient.cluster.not_found"))
                .font_size(text_size(14.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}
