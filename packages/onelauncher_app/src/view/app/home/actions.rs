use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_core::clusters::Cluster;

use super::index::InstanceIcon;
use crate::components::{IconType, ScrollArea, ToolButton};
use crate::hooks::{
    ClusterAction, modpack_job_running, mutation_is_running, use_cluster_mutation, use_dispatch,
    use_game_snapshot, use_launcher,
};
use crate::i18n::t;
use crate::routes::Route;
use crate::theme::{colors, text_size};
use crate::view::app::clusters::{EditInstanceModal, InstanceFacts};
use crate::view::app::{
    DeleteInstanceModal, ExportInstanceModal, launch_button_state, launch_syncing,
    use_shared_dir_taken,
};

const WIDTH_PX: f32 = 168.;
const ICON_PX: f32 = 72.;

#[derive(PartialEq)]
pub struct InstanceActions {
    pub cluster: Option<Cluster>,
}

impl Component for InstanceActions {
    fn render(&self) -> impl IntoElement {
        rect()
            .width(Size::px(WIDTH_PX))
            .height(Size::fill())
            .background(colors::page())
            .border(
                Border::new()
                    .fill(colors::component_border())
                    .width(BorderWidth {
                        top: 0.,
                        right: 0.,
                        bottom: 0.,
                        left: 1.,
                    }),
            )
            .maybe_child(self.cluster.clone().map(|cluster| {
                let id = cluster.id;
                ActionList {
                    cluster,
                    key: DiffKey::None,
                }
                .key(id)
            }))
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Dialog {
    Details,
    Export,
    Delete,
}

#[derive(PartialEq)]
struct ActionList {
    cluster: Cluster,
    key: DiffKey,
}

impl KeyExt for ActionList {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for ActionList {
    fn render(&self) -> impl IntoElement {
        let dispatch = use_dispatch();
        let game = use_game_snapshot();
        let launcher = use_launcher();
        let mutation = use_cluster_mutation();
        let mut dialog = use_state(|| None::<Dialog>);

        let cluster = &self.cluster;
        let cluster_id = cluster.id;
        let running = game.is_running(cluster_id);
        let syncing = launch_syncing(&launcher, cluster.uses_bundles());
        let (folder_taken, launch_tooltip) = use_shared_dir_taken(cluster_id);
        let (launch_text, can_launch) =
            launch_button_state(&game, cluster_id, syncing, folder_taken);
        let copying = mutation_is_running(&mutation);
        let can_delete = cluster.user_created && !running && !modpack_job_running(cluster_id);
        let folder = cluster.dir().ok();

        let launch_dispatch = dispatch.clone();
        let kill_dispatch = dispatch.clone();

        let popup = (*dialog.read()).map(|open| {
            let on_close = move |()| dialog.set(None);
            match open {
                Dialog::Details => {
                    EditInstanceModal::new(instance_facts(cluster), on_close).into_element()
                }
                Dialog::Export => {
                    ExportInstanceModal::new(cluster_id, cluster.name.clone(), on_close)
                        .into_element()
                }
                Dialog::Delete => {
                    DeleteInstanceModal::new(cluster_id, cluster.name.clone(), on_close)
                        .stay_on_page()
                        .into_element()
                }
            }
        });

        rect()
            .width(Size::fill())
            .height(Size::fill())
            .child(
                ScrollArea::new()
                    .width(Size::fill())
                    .height(Size::fill())
                    .padding(Gaps::new_all(6.))
                    .spacing(2.)
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .cross_align(Alignment::Center)
                            .padding(Gaps::new(8., 4., 6., 4.))
                            .spacing(8.)
                            .child(InstanceIcon {
                                cluster: cluster.clone(),
                                size: ICON_PX,
                            })
                            .child(
                                label()
                                    .text(cluster.name.clone())
                                    .width(Size::fill())
                                    .max_lines(3)
                                    .text_align(TextAlign::Center)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .font_size(text_size(13.))
                                    .color(colors::fg_primary()),
                            ),
                    )
                    .child(separator())
                    .child(
                        ToolButton::new(IconType::Play, launch_text)
                            .wide()
                            .enabled(can_launch)
                            .tooltip(launch_tooltip.filter(|_| !can_launch))
                            .on_press(move |_| launch_dispatch.launch_cluster(cluster_id)),
                    )
                    .child(
                        ToolButton::new(IconType::Square, t("oneclient.home.action.kill"))
                            .wide()
                            .enabled(running)
                            .on_press(move |_| kill_dispatch.kill_cluster(cluster_id)),
                    )
                    .child(separator())
                    .child(
                        ToolButton::new(IconType::Settings01, t("oneclient.home.action.edit"))
                            .wide()
                            .on_press(move |_| {
                                let _ = RouterContext::get()
                                    .push(Route::ClusterOverview { cluster_id });
                            }),
                    )
                    .child(
                        ToolButton::new(IconType::Pencil01, t("oneclient.home.action.details"))
                            .wide()
                            .on_press(move |_| dialog.set(Some(Dialog::Details))),
                    )
                    .child(
                        ToolButton::new(IconType::Folder, t("oneclient.home.action.folder"))
                            .wide()
                            .enabled(folder.is_some())
                            .on_press(move |_| {
                                if let Some(folder) = &folder {
                                    crate::platform::open_path(&folder.to_string_lossy());
                                }
                            }),
                    )
                    .child(
                        ToolButton::new(IconType::Share01, t("oneclient.home.action.share"))
                            .wide()
                            .on_press(move |_| dialog.set(Some(Dialog::Export))),
                    )
                    .child(
                        ToolButton::new(IconType::Copy01, t("oneclient.home.action.copy"))
                            .wide()
                            .enabled(!copying)
                            .on_press(move |_| {
                                mutation.mutate(ClusterAction::DuplicateInstance { cluster_id })
                            }),
                    )
                    .child(
                        ToolButton::new(IconType::Trash01, t("oneclient.common.delete"))
                            .wide()
                            .enabled(can_delete)
                            .on_press(move |_| dialog.set(Some(Dialog::Delete))),
                    )
                    .child(
                        ToolButton::new(IconType::Rocket02, t("oneclient.home.action.shortcut"))
                            .wide()
                            .on_press(move |_| dispatch.create_cluster_shortcut(cluster_id)),
                    ),
            )
            .maybe_child(popup)
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

fn separator() -> Rect {
    rect()
        .width(Size::fill())
        .height(Size::px(1.))
        .margin(Gaps::new_symmetric(4., 0.))
        .background(colors::component_border())
}

fn instance_facts(cluster: &Cluster) -> InstanceFacts {
    InstanceFacts {
        cluster_id: cluster.id,
        name: cluster.name.clone(),
        description: cluster.description.clone(),
        tags: cluster.tags.clone(),
        cover: cluster.cover_file(),
        mc_version: cluster.mc_version.clone(),
        mc_loader: cluster.mc_loader,
        kind: cluster.kind,
        modpack: cluster.linked_modpack_hash.is_some(),
    }
}
