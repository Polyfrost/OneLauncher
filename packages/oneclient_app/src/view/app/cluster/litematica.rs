use std::path::PathBuf;
use std::rc::Rc;

use freya::prelude::*;
use oneclient_core::{LinkedArtifactInfo, SchematicInfo};

use crate::Actions;
use crate::components::{Button, ContextMenu, Icon, IconType, ScrollArea, open_folder_button};
use crate::hooks::{
    ClusterSchematicsQuery, query_is_loading, spawn_world_task, try_cluster_schematics,
    use_cluster, use_cluster_schematics, use_dispatch, use_schematic_folder_watch,
};
use crate::i18n::t;
use crate::layout::{ClusterShell, cluster_content};
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all_color, fmt_date};
use crate::utils::format_size;

use super::cluster_not_found;

const SCHEMATIC_ROW_H: f32 = 56.;
const SCHEMATIC_ROW_SPACING: f32 = 6.;

pub fn is_litematica(mods: &[LinkedArtifactInfo]) -> bool {
    mods.iter().any(|m| {
        m.enabled
            && [Some(m.file_name.as_str()), m.display_name.as_deref()]
                .into_iter()
                .flatten()
                .any(|name| name.to_ascii_lowercase().contains("litematica"))
    })
}

fn pick_and_add(
    cluster: oneclient_core::Cluster,
    query: freya::query::UseQuery<ClusterSchematicsQuery>,
    dispatch: Actions,
) {
    spawn(async move {
        let Some(handles) = rfd::AsyncFileDialog::new()
            .set_title(t("oneclient.cluster.litematica.picker.title"))
            .add_filter(
                t("oneclient.cluster.litematica.picker.filter"),
                &["litematic", "schematic", "nbt"],
            )
            .pick_files()
            .await
        else {
            return;
        };
        let files: Vec<PathBuf> = handles.iter().map(|h| h.path().to_path_buf()).collect();
        spawn_world_task(
            dispatch,
            t("oneclient.cluster.litematica.add_failed"),
            async move {
                crate::launcher::off_ui_blocking(move || {
                    oneclient_core::add_schematics(&cluster, &files)
                })
                .await?;
                query.invalidate();
                Ok(())
            },
        );
    });
}

fn delete(path: PathBuf, query: freya::query::UseQuery<ClusterSchematicsQuery>, dispatch: Actions) {
    spawn_world_task(
        dispatch,
        t("oneclient.cluster.litematica.delete_failed"),
        async move {
            crate::launcher::off_ui_blocking(move || oneclient_core::delete_schematic(&path))
                .await?;
            query.invalidate();
            Ok(())
        },
    );
}

#[derive(PartialEq)]
pub struct ClusterLitematica {
    pub cluster_id: i64,
}

impl Component for ClusterLitematica {
    fn render(&self) -> impl IntoElement {
        let cluster = use_cluster(self.cluster_id);
        let folder = cluster
            .as_ref()
            .and_then(|c| oneclient_core::schematics_dir(c).ok());

        let query = use_cluster_schematics(self.cluster_id);
        use_schematic_folder_watch(folder.clone(), query);
        let dispatch = use_dispatch();
        let mut menu = use_state(|| None::<(f32, f32, PathBuf)>);

        let Some(cluster) = cluster else {
            return cluster_not_found();
        };

        let schematics = try_cluster_schematics(&query).unwrap_or_default();

        let content: Element = if schematics.is_empty() {
            rect()
                .width(Size::fill())
                .height(Size::flex(1.0))
                .center()
                .child(
                    label()
                        .text(if query_is_loading(&query) {
                            t("oneclient.cluster.litematica.loading")
                        } else {
                            t("oneclient.cluster.litematica.empty")
                        })
                        .font_size(text_size(13.))
                        .color(colors::fg_secondary()),
                )
                .into_element()
        } else {
            let row_dispatch = dispatch.clone();
            schematic_list(
                schematics.into(),
                (move |(x, y, path)| menu.set(Some((x, y, path)))).into(),
                (move |path| delete(path, query, row_dispatch.clone())).into(),
            )
            .initial_viewport(ClusterShell::workspace_pane_size())
            .into_element()
        };

        let menu_dispatch = dispatch.clone();
        let menu_overlay = menu.read().clone().map(|(x, y, path)| {
            let open_path = path.clone();
            ContextMenu::new(x, y)
                .action(
                    IconType::Folder,
                    t("oneclient.cluster.litematica.open_in_folder"),
                    move |()| crate::platform::reveal_file(open_path.clone()),
                )
                .separator()
                .danger_action(IconType::Trash01, t("oneclient.common.delete"), move |()| {
                    delete(path.clone(), query, menu_dispatch.clone())
                })
                .on_close(move |_| menu.set(None))
                .into_element()
        });

        cluster_content()
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .height(Size::fill())
                    .spacing(16.)
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::fill())
                            .content(Content::Flex)
                            .cross_align(Alignment::Center)
                            .child(
                                rect().width(Size::flex(1.0)).child(
                                    label()
                                        .text(t("oneclient.cluster.litematica.title"))
                                        .font_size(text_size(20.))
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .color(colors::fg_primary()),
                                ),
                            )
                            .child(
                                rect()
                                    .horizontal()
                                    .cross_align(Alignment::Center)
                                    .spacing(10.)
                                    .maybe_child(folder.map(open_folder_button))
                                    .child(
                                        Button::new()
                                            .secondary()
                                            .on_press(move |_| {
                                                pick_and_add(
                                                    cluster.clone(),
                                                    query,
                                                    dispatch.clone(),
                                                )
                                            })
                                            .child(Icon::new(IconType::FilePlus02).size(14.))
                                            .text(t(
                                                "oneclient.cluster.package_manager.add_from_file",
                                            )),
                                    ),
                            ),
                    )
                    .child(content),
            )
            .maybe_child(menu_overlay)
            .into_element()
    }
}

fn schematic_list(
    schematics: Rc<[SchematicInfo]>,
    on_context: EventHandler<(f32, f32, PathBuf)>,
    on_delete: EventHandler<PathBuf>,
) -> ScrollArea {
    ScrollArea::new()
        .width(Size::fill())
        .height(Size::flex(1.0))
        .scrollbar_gutter(true)
        .lazy(
            schematics.len(),
            SCHEMATIC_ROW_H,
            SCHEMATIC_ROW_SPACING,
            move |index| {
                let info = schematics[index].clone();
                let context_path = info.path.clone();
                let delete_path = info.path.clone();
                let on_context = on_context.clone();
                let on_delete = on_delete.clone();
                SchematicRow {
                    info,
                    on_context: (move |(x, y)| on_context.call((x, y, context_path.clone())))
                        .into(),
                    on_delete: (move |()| on_delete.call(delete_path.clone())).into(),
                }
                .into_element()
            },
        )
}

#[derive(PartialEq)]
struct SchematicRow {
    info: SchematicInfo,
    on_context: EventHandler<(f32, f32)>,
    on_delete: EventHandler<()>,
}

impl Component for SchematicRow {
    fn render(&self) -> impl IntoElement {
        let info = self.info.clone();
        let mut hovered = use_state(|| false);
        let on_context = self.on_context.clone();
        let on_delete = self.on_delete.clone();
        let secondary = |text: String| {
            label()
                .text(text)
                .font_size(text_size(11.))
                .color(colors::fg_secondary())
        };

        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_symmetric(10., 12.))
            .corner_radius(rounded(10.))
            .background(if *hovered.read() {
                colors::component_bg_hover()
            } else {
                colors::card()
            })
            .border(border_all_color(1., colors::component_border()))
            .on_pointer_enter(move |_| hovered.set(true))
            .on_pointer_leave(move |_| hovered.set(false))
            .on_secondary_down(move |e: Event<PressEventData>| {
                if let PressEventData::Mouse(m) = e.data() {
                    on_context.call((m.global_location.x as f32, m.global_location.y as f32));
                }
            })
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(2.)
                    .child(
                        label()
                            .text(info.name)
                            .font_size(text_size(13.))
                            .max_lines(1)
                            .width(Size::fill())
                            .color(colors::fg_primary()),
                    )
                    .maybe_child(
                        (!info.folder.is_empty())
                            .then(|| secondary(info.folder).max_lines(1).into_element()),
                    ),
            )
            .child(secondary(format_size(info.size_bytes)))
            .child(secondary(fmt_date(info.modified)))
            .child(
                Button::new()
                    .ghost()
                    .small()
                    .icon()
                    .tooltip(t("oneclient.common.delete"))
                    .on_press(move |_| on_delete.call(()))
                    .child(Icon::new(IconType::Trash01).size(14.)),
            )
    }
}

#[cfg(test)]
mod tests {
    use freya_testing::prelude::*;

    use super::*;

    fn list() -> impl IntoElement {
        let schematics = (0..500)
            .map(|index| SchematicInfo {
                name: format!("schematic {index}"),
                folder: "builds".to_string(),
                size_bytes: 1024,
                modified: chrono::DateTime::UNIX_EPOCH,
                path: PathBuf::from(format!("{index}.litematic")),
            })
            .collect();

        schematic_list(schematics, (|_| {}).into(), (|_| {}).into()).height(Size::px(400.))
    }

    #[test]
    fn only_visible_schematics_are_mounted() {
        let mut test = launch_test(list);
        test.sync_and_update();

        let mounted = test.find_many(|_, element| {
            Label::try_downcast(element).filter(|label| label.text.starts_with("schematic "))
        });

        assert!((7..30).contains(&mounted.len()), "{}", mounted.len());
    }
}
