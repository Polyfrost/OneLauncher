use std::path::PathBuf;
use std::rc::Rc;

use freya::prelude::*;
use oneclient_core::ScreenshotInfo;
use oneclient_core::settings::ViewLayout;

use crate::components::{
    Button, ContextMenu, Icon, IconType, LocalImage, OverlayPopup, ScreenshotViewer, ScrollArea,
    copy_screenshot, screenshot_context_menu,
};
use crate::hooks::{
    ScreenshotAction, Selection, query_is_loading, try_cluster_screenshots,
    use_cluster_screenshots, use_dispatch, use_screenshot_action, use_screenshot_folder_watch,
    use_selection, use_view_state,
};
use crate::i18n::{t, tf};
use crate::layout::cluster_content;
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all_color, fmt_date, grid_columns_for_width};
use crate::utils::{format_res, format_size};

use super::cluster_not_found;
use super::folder_list::{CONTROL_H, folder_button, layout_toggle};
use crate::hooks::use_cluster;

const THUMB_EDGE: u32 = 480;
const MAX_COL_W: f32 = 400.;
const GRID_GAP: f32 = 16.;
const TILE_PREVIEW_H: f32 = 168.;
const PREVIEW_MARGIN: f32 = 1.;
const TILE_PAD: f32 = 12.;
const TILE_TEXT_GAP: f32 = 6.;
const TILE_NAME_SIZE: f32 = 16.;
const TILE_META_SIZE: f32 = 11.;
const LINE_HEIGHT: f32 = 1.5;
const LIST_THUMB_H: f32 = 40.;
const LIST_PAD_Y: f32 = 8.;
const LIST_ROW_H: f32 = LIST_THUMB_H + 2. * LIST_PAD_Y;
const LIST_GAP: f32 = 6.;

fn line_height(size: f32) -> f32 {
    (text_size(size) * LINE_HEIGHT).ceil()
}

fn tile_height() -> f32 {
    let preview = TILE_PREVIEW_H + 2. * PREVIEW_MARGIN;
    let text = line_height(TILE_NAME_SIZE) + TILE_TEXT_GAP + line_height(TILE_META_SIZE);
    preview + 2. * TILE_PAD + text
}

#[derive(PartialEq)]
pub struct ClusterScreenshots {
    pub cluster_id: i64,
}

impl Component for ClusterScreenshots {
    fn render(&self) -> impl IntoElement {
        let cluster = use_cluster(self.cluster_id);
        let folder = cluster
            .as_ref()
            .and_then(|c| c.game_dir().ok())
            .map(|d| d.join("screenshots"));

        let query = use_cluster_screenshots(self.cluster_id);
        // Otherwise a screenshot taken in game only shows up on the next visit
        use_screenshot_folder_watch(folder.clone(), query);
        let action = use_screenshot_action();

        let shots = Rc::new(try_cluster_screenshots(&query).unwrap_or_default());

        let view_mode = use_view_state("cluster.screenshots").layout;
        let menu_dispatch = use_dispatch();

        let selection = use_selection::<PathBuf>();
        let viewing = use_state(|| None::<usize>);
        let mut confirm_delete = use_state(|| false);
        let mut menu = use_state(|| None::<(f32, f32, PathBuf)>);

        if cluster.is_none() {
            return cluster_not_found();
        }

        let order: Rc<[PathBuf]> = shots.iter().map(|s| s.path.clone()).collect();
        let selected = selection.selected_in(&order);
        let editing = selection.is_active();

        let toolbar = toolbar_row(
            &shots,
            folder,
            view_mode,
            editing,
            selection,
            selected.len(),
            confirm_delete,
        );

        let body: Element = if shots.is_empty() {
            ScrollArea::new()
                .width(Size::fill())
                .height(Size::flex(1.0))
                .scrollbar_gutter(true)
                .child(empty_state(query_is_loading(&query)))
                .into_element()
        } else {
            ScreenshotList {
                shots: shots.clone(),
                order: order.clone(),
                layout: *view_mode.read(),
                selection,
                viewing,
                menu,
            }
            .into_element()
        };

        let confirm_overlay = confirm_delete.read().then(|| {
            let paths = selected.clone();
            confirm_panel(paths.len(), confirm_delete, move || {
                for path in paths.iter().cloned() {
                    action.mutate(ScreenshotAction::Delete { path });
                }
                selection.exit();
                confirm_delete.clone().set(false);
            })
        });

        let menu_overlay = menu.read().clone().map(|(x, y, path)| {
            let menu_for = if !editing {
                let select_path = path.clone();
                screenshot_context_menu(
                    x,
                    y,
                    path,
                    action,
                    menu_dispatch.clone(),
                    |()| {},
                    Some((move |()| selection.toggle(select_path.clone())).into()),
                )
            } else {
                let all = order.clone();
                let every = !selected.is_empty() && selected.len() == order.len();
                let (icon, text) = if every {
                    (
                        IconType::XClose,
                        t("oneclient.cluster.package_manager.select.unselect_all"),
                    )
                } else {
                    (
                        IconType::Check,
                        t("oneclient.cluster.package_manager.select.select_all"),
                    )
                };
                let own = if selected.contains(&path) {
                    (
                        IconType::XClose,
                        t("oneclient.cluster.package_manager.select.unselect"),
                    )
                } else {
                    (
                        IconType::Check,
                        t("oneclient.cluster.package_manager.select.select"),
                    )
                };
                let mut multi = ContextMenu::new(x, y)
                    .title(tf(
                        "oneclient.cluster.package_manager.select.count",
                        &[&selected.len()],
                    ))
                    .action(own.0, own.1, move |()| selection.toggle(path.clone()))
                    .separator()
                    .action(icon, text, move |()| selection.toggle_all(&all));
                if !selected.is_empty() && !every {
                    multi = multi.action(
                        IconType::XClose,
                        t("oneclient.cluster.package_manager.select.clear"),
                        move |()| selection.clear(),
                    );
                }
                if !selected.is_empty() {
                    multi = multi.separator().danger_action(
                        IconType::Trash01,
                        tf(
                            "oneclient.cluster.package_manager.select.delete_count",
                            &[&selected.len()],
                        ),
                        move |()| confirm_delete.set(true),
                    );
                }
                multi
            };
            menu_for.on_close(move |_| menu.set(None)).into_element()
        });

        cluster_content()
            .child(
                selection
                    .track_modifiers(rect())
                    .vertical()
                    .width(Size::fill())
                    .height(Size::fill())
                    .spacing(16.)
                    .child(toolbar)
                    .child(body),
            )
            .maybe_child((*viewing.read()).map(|start| {
                ScreenshotViewer::new(shots.to_vec(), start, move |_| viewing.clone().set(None))
                    .into_element()
            }))
            .maybe_child(confirm_overlay)
            .maybe_child(menu_overlay)
            .into_element()
    }
}

#[derive(PartialEq)]
struct ScreenshotList {
    shots: Rc<Vec<ScreenshotInfo>>,
    order: Rc<[PathBuf]>,
    layout: ViewLayout,
    selection: Selection<PathBuf>,
    viewing: State<Option<usize>>,
    menu: State<Option<(f32, f32, PathBuf)>>,
}

impl Component for ScreenshotList {
    fn render(&self) -> impl IntoElement {
        let shots = self.shots.clone();
        let order = self.order.clone();
        let layout = self.layout;
        let selection = self.selection;
        let viewing = self.viewing;
        let menu = self.menu;

        let count = shots.len();
        let editing = selection.is_active();
        let covered = viewing.read().is_some() || menu.read().is_some();

        let item = move |idx: usize| {
            let info = shots[idx].clone();
            let selected = selection.is_selected(&info.path);

            let activate_path = info.path.clone();
            let activate_order = order.clone();
            let on_activate = move |_| {
                if editing || selection.modifier_held() {
                    selection.click(activate_path.clone(), &activate_order);
                } else {
                    viewing.clone().set(Some(idx));
                }
            };

            let ctx_path = info.path.clone();
            let on_context: EventHandler<(f32, f32)> = (move |(x, y)| {
                menu.clone().set(Some((x, y, ctx_path.clone())));
            })
            .into();

            match layout {
                ViewLayout::Grid => ScreenshotTile {
                    info,
                    selected,
                    edit_mode: editing,
                    covered,
                    on_activate: on_activate.into(),
                    on_context,
                }
                .into_element(),

                ViewLayout::List => ScreenshotRow {
                    info,
                    selected,
                    edit_mode: editing,
                    on_activate: on_activate.into(),
                    on_context,
                }
                .into_element(),
            }
        };

        let area = ScrollArea::new()
            .width(Size::fill())
            .height(Size::flex(1.0))
            .scrollbar_gutter(true);

        match layout {
            ViewLayout::Grid => area.lazy_grid_with(
                count,
                tile_height(),
                GRID_GAP,
                |width| grid_columns_for_width(width, MAX_COL_W, GRID_GAP),
                item,
            ),
            ViewLayout::List => area.lazy(count, LIST_ROW_H, LIST_GAP, item),
        }
    }
}

fn toolbar_row(
    shots: &[ScreenshotInfo],
    folder: Option<PathBuf>,
    view_mode: State<ViewLayout>,
    editing: bool,
    selection: Selection<PathBuf>,
    count: usize,
    mut confirm_delete: State<bool>,
) -> impl IntoElement {
    let all_paths: Vec<PathBuf> = shots.iter().map(|s| s.path.clone()).collect();

    let mut right = rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(8.);

    if editing {
        let every = count > 0 && count == all_paths.len();
        right = right
            .child(
                label()
                    .text(tf(
                        "oneclient.cluster.package_manager.select.count",
                        &[&count],
                    ))
                    .font_size(text_size(12.))
                    .color(colors::fg_secondary()),
            )
            .child(
                Button::new()
                    .secondary()
                    .height(Size::px(CONTROL_H))
                    .on_press(move |_| selection.toggle_all(&all_paths))
                    .text(if every {
                        t("oneclient.cluster.package_manager.select.unselect_all")
                    } else {
                        t("oneclient.cluster.package_manager.select.select_all")
                    }),
            )
            .maybe_child((count > 0 && !every).then(|| {
                Button::new()
                    .ghost()
                    .height(Size::px(CONTROL_H))
                    .enabled(count > 0)
                    .on_press(move |_| selection.clear())
                    .text(t("oneclient.cluster.screenshots.deselect_all"))
                    .into_element()
            }))
            .child(
                Button::new()
                    .danger()
                    .height(Size::px(CONTROL_H))
                    .enabled(count > 0)
                    .on_press(move |_| confirm_delete.set(true))
                    .child(Icon::new(IconType::Trash01).size(14.))
                    .text(tf(
                        "oneclient.cluster.package_manager.select.delete",
                        &[&count],
                    )),
            )
            .child(
                Button::new()
                    .ghost()
                    .height(Size::px(CONTROL_H))
                    .on_press(move |_| selection.exit())
                    .text(t("oneclient.common.cancel")),
            );
    } else {
        right = right
            .child(layout_toggle(view_mode))
            .maybe_child(folder.map(folder_button))
            .child(
                Button::new()
                    .secondary()
                    .height(Size::px(CONTROL_H))
                    .enabled(!shots.is_empty())
                    .on_press(move |_| selection.enter())
                    .text(t("oneclient.cluster.package_manager.select.select")),
            );
    }

    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .child(
            rect().width(Size::flex(1.0)).child(
                label()
                    .text(t("oneclient.cluster.screenshots.title"))
                    .font_size(text_size(20.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .color(colors::fg_primary()),
            ),
        )
        .child(right)
        .into_element()
}

fn empty_state(loading: bool) -> impl IntoElement {
    rect()
        .width(Size::fill())
        .height(Size::flex(1.0))
        .center()
        .child(
            label()
                .text(if loading {
                    t("oneclient.cluster.screenshots.loading")
                } else {
                    t("oneclient.cluster.screenshots.empty")
                })
                .font_size(text_size(13.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}

fn confirm_panel(
    count: usize,
    confirm: State<bool>,
    mut on_confirm: impl FnMut() + 'static,
) -> impl IntoElement {
    let mut cancel = confirm;

    OverlayPopup::new()
        .on_close(move |_| confirm.clone().set(false))
        .child(
            rect()
                .width(Size::window_percent(100.))
                .height(Size::window_percent(100.))
                .center()
                .child(
                    rect()
                        .vertical()
                        .width(Size::px(400.))
                        .max_width(Size::window_percent(90.))
                        .spacing(14.)
                        .padding(Gaps::new_all(20.))
                        .corner_radius(rounded(14.))
                        .background(colors::card())
                        .border(border_all_color(1., colors::component_border()))
                        .child(
                            label()
                                .text(if count == 1 {
                                    tf("oneclient.cluster.screenshots.delete.title.one", &[&count])
                                } else {
                                    tf(
                                        "oneclient.cluster.screenshots.delete.title.other",
                                        &[&count],
                                    )
                                })
                                .font_size(text_size(16.))
                                .font_weight(FontWeight::SEMI_BOLD)
                                .color(colors::fg_primary()),
                        )
                        .child(
                            label()
                                .text(t("oneclient.cluster.screenshots.delete.body"))
                                .font_size(text_size(12.))
                                .color(colors::fg_secondary()),
                        )
                        .child(
                            rect()
                                .horizontal()
                                .width(Size::fill())
                                .main_align(Alignment::End)
                                .spacing(8.)
                                .child(
                                    Button::new()
                                        .secondary()
                                        .on_press(move |_| cancel.set(false))
                                        .text(t("oneclient.common.cancel")),
                                )
                                .child(
                                    Button::new()
                                        .danger()
                                        .on_press(move |_| on_confirm())
                                        .child(Icon::new(IconType::Trash01).size(14.))
                                        .text(t("oneclient.common.delete")),
                                ),
                        ),
                ),
        )
        .into_element()
}

fn res_badge(res: Option<(u32, u32)>) -> Option<Element> {
    res.map(format_res).map(|text| {
        rect()
            .position(Position::new_absolute().bottom(7.).right(7.))
            .height(Size::px(CHIP_H))
            .padding(Gaps::new_symmetric(0., 8.))
            .main_align(Alignment::Center)
            .corner_radius(rounded(6.))
            .background(Color::from_argb(170, 0, 0, 0))
            .layer(Layer::Relative(3))
            .child(
                label()
                    .text(text)
                    .font_size(text_size(11.))
                    .color(Color::WHITE),
            )
            .into_element()
    })
}

const CHIP_H: f32 = 26.;

/// The preview's actions in its bottom-left corner, across from the resolution badge.
fn action_chips(visible: bool, chips: Vec<Element>) -> Element {
    rect()
        .position(Position::new_absolute().bottom(7.).left(7.))
        .layer(Layer::Relative(3))
        .horizontal()
        .spacing(4.)
        .opacity(if visible { 1. } else { 0. })
        .children(chips)
        .into_element()
}

fn action_chip(
    icon: IconType,
    alt: &'static str,
    mut hovered: State<bool>,
    mut on_press: impl FnMut() + 'static,
) -> Element {
    rect()
        .width(Size::px(CHIP_H))
        .height(Size::px(CHIP_H))
        .center()
        .corner_radius(rounded(6.))
        .background(Color::from_argb(
            if *hovered.read() { 220 } else { 170 },
            0,
            0,
            0,
        ))
        .cursor(CursorIcon::Pointer)
        .a11y_role(AccessibilityRole::Button)
        .a11y_alt(alt)
        .on_pointer_enter(move |_| hovered.set(true))
        .on_pointer_leave(move |_| hovered.set(false))
        // The tile behind opens the screenshot on press
        .on_press(move |e: Event<PressEventData>| {
            e.stop_propagation();
            on_press();
        })
        .child(Icon::new(icon).size(14.).color(Color::WHITE))
        .into_element()
}

fn preview_box(
    path: PathBuf,
    height: f32,
    res: Option<(u32, u32)>,
    overlay: Option<Element>,
) -> impl IntoElement {
    rect()
        .width(Size::fill())
        .height(Size::px(height))
        .overflow(Overflow::Clip)
        .corner_radius(rounded(10.))
        .background(colors::component_bg())
        .child(
            LocalImage::new(path, THUMB_EDGE, true)
                .skeleton(true)
                .retained(true),
        )
        .maybe_child(res_badge(res))
        .maybe_child(overlay)
        .margin(PREVIEW_MARGIN)
        .into_element()
}

#[derive(PartialEq)]
struct ScreenshotTile {
    info: ScreenshotInfo,
    selected: bool,
    edit_mode: bool,
    /// The viewer or a menu is on top, so the pointer isn't really over the tile
    covered: bool,
    on_activate: EventHandler<()>,
    on_context: EventHandler<(f32, f32)>,
}

impl Component for ScreenshotTile {
    fn render(&self) -> impl IntoElement {
        let info = self.info.clone();
        let mut hovered = use_state(|| false);
        let dispatch = use_dispatch();
        // Tracked by position: enter and leave flicker as the copy button comes and goes
        let mut area = use_state(Area::default);
        let mut over = use_state(|| false);
        let show_copy = *over.read() && !self.covered;
        let copy_hover = use_state(|| false);
        let folder_hover = use_state(|| false);
        let folder_path = info.path.clone();
        let can_copy = !self.edit_mode;
        let copy_path = info.path.clone();

        let selected = self.selected;
        let on_activate = self.on_activate.clone();
        let on_context = self.on_context.clone();

        let border_color = if selected {
            colors::brand()
        } else if *hovered.read() {
            colors::component_border_hover()
        } else {
            colors::component_border()
        };

        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .max_width(Size::px(MAX_COL_W))
            .corner_radius(rounded(10.))
            .background(colors::card())
            .overflow(Overflow::Clip)
            .border(border_all_color(1., border_color).alignment(BorderAlignment::Inner))
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovered.set(true))
            .on_pointer_leave(move |_| hovered.set(false))
            .on_sized(move |e: Event<SizedEventData>| area.set_if_modified(e.area))
            .on_global_pointer_move(move |e: Event<PointerEventData>| {
                let at = e.global_location();
                let a = *area.peek();
                let inside = (a.min_x()..=a.max_x()).contains(&(at.x as f32))
                    && (a.min_y()..=a.max_y()).contains(&(at.y as f32));
                over.set_if_modified(inside);
            })
            .on_press(move |_| on_activate.call(()))
            .on_secondary_down(move |e: Event<PressEventData>| {
                if let PressEventData::Mouse(m) = e.data() {
                    on_context.call((m.global_location.x as f32, m.global_location.y as f32));
                }
            })
            .child(preview_box(
                info.path.clone(),
                TILE_PREVIEW_H,
                info.resolution,
                can_copy.then(|| {
                    action_chips(
                        show_copy,
                        vec![
                            action_chip(
                                IconType::Copy01,
                                t("oneclient.common.copy"),
                                copy_hover,
                                move || copy_screenshot(&dispatch, copy_path.clone()),
                            ),
                            action_chip(
                                IconType::Folder,
                                t("oneclient.components.screenshot_viewer.open_in_folder"),
                                folder_hover,
                                move || crate::platform::reveal_file(folder_path.clone()),
                            ),
                        ],
                    )
                }),
            ))
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .padding(Gaps::new_all(TILE_PAD))
                    .spacing(TILE_TEXT_GAP)
                    .child(
                        label()
                            .text(info.name.clone())
                            .height(Size::px(line_height(TILE_NAME_SIZE)))
                            .font_size(text_size(TILE_NAME_SIZE))
                            .font_weight(FontWeight::MEDIUM)
                            .max_lines(1)
                            .width(Size::fill())
                            .color(colors::fg_primary()),
                    )
                    .child(
                        label()
                            .text(format!(
                                "{} • {}",
                                format_size(info.size_bytes),
                                fmt_date(info.created)
                            ))
                            .height(Size::px(line_height(TILE_META_SIZE)))
                            .font_size(text_size(TILE_META_SIZE))
                            .color(colors::fg_secondary()),
                    ),
            )
    }
}

#[derive(PartialEq)]
struct ScreenshotRow {
    info: ScreenshotInfo,
    selected: bool,
    edit_mode: bool,
    on_activate: EventHandler<()>,
    on_context: EventHandler<(f32, f32)>,
}

impl Component for ScreenshotRow {
    fn render(&self) -> impl IntoElement {
        let info = self.info.clone();
        let mut hovered = use_state(|| false);

        let selected = self.selected;
        let on_activate = self.on_activate.clone();
        let on_context = self.on_context.clone();

        let thumb = rect()
            .width(Size::px(64.))
            .height(Size::px(LIST_THUMB_H))
            .corner_radius(rounded(6.))
            .overflow(Overflow::Clip)
            .background(colors::component_bg())
            .child(
                LocalImage::new(info.path.clone(), THUMB_EDGE, true)
                    .skeleton(true)
                    .retained(true),
            );

        rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_symmetric(LIST_PAD_Y, 10.))
            .corner_radius(rounded(10.))
            .background(if *hovered.read() {
                colors::component_bg_hover()
            } else {
                colors::card()
            })
            .border(border_all_color(
                if selected { 2. } else { 1. },
                if selected {
                    colors::brand()
                } else {
                    colors::component_border()
                },
            ))
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovered.set(true))
            .on_pointer_leave(move |_| hovered.set(false))
            .on_press(move |_| on_activate.call(()))
            .on_secondary_down(move |e: Event<PressEventData>| {
                if let PressEventData::Mouse(m) = e.data() {
                    on_context.call((m.global_location.x as f32, m.global_location.y as f32));
                }
            })
            .child(thumb)
            .child(
                rect().width(Size::flex(1.0)).child(
                    label()
                        .text(info.name.clone())
                        .font_size(text_size(13.))
                        .max_lines(1)
                        .width(Size::fill())
                        .color(colors::fg_primary()),
                ),
            )
            .maybe_child(info.resolution.map(|res| {
                label()
                    .text(format_res(res))
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary())
                    .into_element()
            }))
            .child(
                label()
                    .text(format_size(info.size_bytes))
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary()),
            )
            .child(
                label()
                    .text(fmt_date(info.created))
                    .font_size(text_size(11.))
                    .color(colors::fg_secondary()),
            )
    }
}

#[cfg(test)]
mod tests {
    use freya_testing::prelude::*;
    use tokio::sync::mpsc;

    use super::*;
    use crate::hooks::{Actions, use_provide_station};
    use crate::state::AppState;

    const SHOTS: usize = 3000;

    fn shot(index: usize) -> ScreenshotInfo {
        let name = format!("shot {index}");
        ScreenshotInfo {
            path: PathBuf::from(&name),
            name,
            size_bytes: 1024,
            created: chrono::DateTime::UNIX_EPOCH,
            resolution: Some((1920, 1080)),
        }
    }

    fn list(layout: ViewLayout) -> Element {
        let station = use_provide_station(AppState::default);
        use_hook(move || {
            let (pump, _) = mpsc::unbounded_channel();
            let (events, _) = oneclient_events::EventBus::channel();
            GlobalContexts::get().insert_context(Actions::new(station, pump, events));
        });
        let shots = use_hook(|| Rc::new((0..SHOTS).map(shot).collect::<Vec<_>>()));
        let order = use_hook(|| shots.iter().map(|s| s.path.clone()).collect::<Rc<[_]>>());

        rect()
            .width(Size::px(1000.))
            .height(Size::px(600.))
            .content(Content::Flex)
            .child(ScreenshotList {
                shots,
                order,
                layout,
                selection: use_selection(),
                viewing: use_state(|| None),
                menu: use_state(|| None),
            })
            .into_element()
    }

    fn mounted(test: &TestingRunner) -> Vec<String> {
        test.find_many(|_, element| {
            Label::try_downcast(element)
                .map(|label| label.text.to_string())
                .filter(|text| text.starts_with("shot "))
        })
    }

    fn assert_windowed(app: fn() -> Element) {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        let _guard = runtime.enter();
        let mut test = launch_test(app);
        for _ in 0..4 {
            test.sync_and_update();
        }
        let top = mounted(&test);
        assert!(top.contains(&"shot 0".to_string()));
        assert!(top.len() < 100, "{} screenshots mounted", top.len());

        test.scroll((500., 300.), (0., -10_000_000.));
        for _ in 0..4 {
            test.sync_and_update();
        }
        let bottom = mounted(&test);
        assert!(bottom.contains(&format!("shot {}", SHOTS - 1)));
        assert!(!bottom.contains(&"shot 0".to_string()));
    }

    #[test]
    fn only_the_visible_tiles_are_mounted() {
        assert_windowed(|| list(ViewLayout::Grid));
    }

    #[test]
    fn only_the_visible_rows_are_mounted() {
        assert_windowed(|| list(ViewLayout::List));
    }
}
