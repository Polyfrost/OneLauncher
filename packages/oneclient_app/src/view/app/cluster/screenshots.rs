use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;

use accesskit::Toggled;
use freya::prelude::*;
use oneclient_core::ScreenshotInfo;
use oneclient_core::settings::ViewLayout;

use crate::components::{
    CARD_H as ROW_CARD_H, ConfirmScreenshotDelete, ContextMenu, GRID_GAP, Icon, IconType,
    LocalImage, OVERLAY_BASE_LEVEL, Pressable, ROW_GAP, ROW_ICON, ROW_RADIUS, ScreenshotViewer,
    copy_screenshot, joined_line, meta_size, reset_key_for, row_line, row_surface, row_title,
    screenshot_context_menu, selection_mark, unpicked_veil,
};
use crate::hooks::{
    Selection, query_is_loading, try_cluster_screenshots, use_cluster_screenshots, use_dispatch,
    use_screenshot_folder_watch, use_selection,
};
use crate::i18n::{t, tf};
use crate::layout::{ClusterShell, cluster_content};
use crate::theme::{colors, glass, rounded, text_size};
use crate::ui::{border_all_color, columns_for, fmt_date};
use crate::utils::{format_res, format_size};

use super::cluster_not_found;
use super::folder_list::{
    SELECTION_COUNT_W, content_area, content_empty, content_loading, content_scroll,
    content_toolbar, layout_toggle, matches_search, open_folder_action, selection_action,
    toolbar_secondary, use_content_view,
};
use crate::hooks::use_cluster;

const THUMB_EDGE: u32 = 480;
const TILE_FOOTER_PAD: f32 = 10.;
const TILE_FOOTER_GAP: f32 = 2.;
/// Narrowest screenshot tile; tiles grow to fill the row
const TILE_MIN_W: f32 = 240.;
const TILE_MAX_COLS: usize = 6;
/// List thumbnails keep the 16:9 shape of the tiles at the row's icon height
const LIST_THUMB_W: f32 = ROW_ICON * 16. / 9.;

/// Preview height of a 16:9 tile when `cols` tiles share `width`
fn tile_preview_height(width: f32, cols: usize, gap: f32) -> f32 {
    let cols = cols.max(1) as f32;
    let col_w = ((width - gap * (cols - 1.)) / cols).max(0.);
    col_w * 9. / 16.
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
            .and_then(super::available_game_dir)
            .map(|d| d.join("screenshots"));

        let query = use_cluster_screenshots(self.cluster_id);
        // Otherwise a screenshot taken in game only shows up on the next visit
        use_screenshot_folder_watch(folder.clone(), query);

        let all = try_cluster_screenshots(&query).unwrap_or_default();

        let view_mode = use_content_view().layout;
        let menu_dispatch = use_dispatch();
        let search = use_state(String::new);

        let selection = use_selection::<PathBuf>();
        let mut viewing = use_state(|| None::<PathBuf>);
        let mut confirm_delete = use_state(Vec::<PathBuf>::new);
        let mut grid_width = use_state(|| 0f32);
        let mut menu = use_state(|| None::<(f32, f32, PathBuf)>);

        if cluster.is_none() {
            return cluster_not_found();
        }

        let needle = search.read().trim().to_lowercase();
        // Shared with every row and handler rather than copied into each
        let shots: Rc<[ScreenshotInfo]> = all
            .iter()
            .filter(|shot| matches_search(&needle, &[&shot.name]))
            .cloned()
            .collect();
        let order: Rc<[PathBuf]> = shots.iter().map(|s| s.path.clone()).collect();
        let selected = selection.selected_in(&order);
        let selected_set: Rc<HashSet<PathBuf>> = Rc::new(selected.iter().cloned().collect());
        let editing = selection.is_active();
        // Nothing left to view, so a screenshot taken later doesn't reopen the viewer by itself
        if shots.is_empty() && viewing.peek().is_some() && !query_is_loading(&query) {
            viewing.set(None);
        }

        let mut actions = vec![layout_toggle(view_mode)];
        actions.extend(toolbar_actions(
            order.clone(),
            folder.clone(),
            selection,
            selected.clone(),
            confirm_delete,
        ));
        let toolbar = content_toolbar(Some(search), Vec::new(), actions);

        let content: Element = if shots.is_empty() {
            if query_is_loading(&query) {
                content_loading()
            } else if all.is_empty() {
                content_empty(
                    IconType::Eye,
                    t("oneclient.cluster.screenshots.no_images"),
                    Some(t("oneclient.cluster.screenshots.empty").to_string()),
                    Vec::new(),
                )
            } else {
                content_empty(
                    IconType::SearchMd,
                    tf(
                        "oneclient.cluster.package_manager.search_empty.title",
                        &[&t("oneclient.cluster.screenshots.title").to_lowercase()],
                    ),
                    Some(t("oneclient.cluster.package_manager.search_empty.hint").to_string()),
                    Vec::new(),
                )
            }
        } else {
            let grid = *view_mode.read() == ViewLayout::Grid;
            let pane = ClusterShell::workspace_pane_size();
            // The pane stands in for the first frame, so it doesn't mount a screenful of flat tiles
            let width = match *grid_width.read() {
                measured if measured > 0. => measured,
                _ => pane.0,
            };
            let covered = viewing.read().is_some() || menu.read().is_some();

            let shots = shots.clone();
            let order = order.clone();
            let selected = selected_set.clone();
            let any_selected = !selected.is_empty();
            // Only the rows on screen are built, so a handler exists only for those
            let handlers = move |path: PathBuf| {
                let order = order.clone();
                let activate_path = path.clone();
                let on_activate = EventHandler::new(move |()| {
                    if editing || selection.modifier_held() {
                        selection.click(activate_path.clone(), &order);
                    } else {
                        viewing.set(Some(activate_path.clone()));
                    }
                });
                let on_context = EventHandler::new(move |(x, y): (f32, f32)| {
                    menu.set(Some((x, y, path.clone())));
                });
                (on_activate, on_context)
            };
            let list = content_scroll()
                .reset_key(reset_key_for(&needle))
                .initial_viewport(pane);

            let list = if grid {
                let cols = columns_for(width, TILE_MIN_W, TILE_MAX_COLS, GRID_GAP);
                let preview_h = tile_preview_height(width, cols, GRID_GAP);
                let tile_h = preview_h + tile_footer_height();
                list.lazy(shots.len().div_ceil(cols), tile_h, GRID_GAP, move |row| {
                    let start = row * cols;
                    rect()
                        .horizontal()
                        .width(Size::fill())
                        .height(Size::px(tile_h))
                        .spacing(GRID_GAP)
                        .content(Content::Flex)
                        .children((start..start + cols).map(|idx| {
                            let Some(info) = shots.get(idx) else {
                                return rect().width(Size::flex(1.0)).into_element();
                            };
                            let (on_activate, on_context) = handlers(info.path.clone());
                            ScreenshotTile {
                                selected: selected.contains(&info.path),
                                selecting: editing,
                                any_selected,
                                info: info.clone(),
                                preview_h,
                                covered,
                                on_activate,
                                on_context,
                            }
                            .into_element()
                        }))
                        .into_element()
                })
            } else {
                list.lazy(shots.len(), ROW_CARD_H, ROW_GAP, move |idx| {
                    let info = &shots[idx];
                    let (on_activate, on_context) = handlers(info.path.clone());
                    ScreenshotRow {
                        selected: selected.contains(&info.path),
                        selecting: editing,
                        any_selected,
                        info: info.clone(),
                        on_activate,
                        on_context,
                    }
                    .into_element()
                })
            };
            list.into_element()
        };

        let doomed = confirm_delete.read().clone();
        let confirm_overlay = (!doomed.is_empty()).then(|| {
            ConfirmScreenshotDelete {
                paths: doomed,
                level: OVERLAY_BASE_LEVEL,
                on_cancel: (move |()| confirm_delete.set(Vec::new())).into(),
                on_deleted: (move |()| {
                    selection.exit();
                    confirm_delete.set(Vec::new());
                })
                .into(),
            }
            .into_element()
        });

        let menu_overlay = menu.read().clone().map(|(x, y, path)| {
            let menu_for = if !editing {
                let select_path = path.clone();
                let doomed = path.clone();
                screenshot_context_menu(
                    x,
                    y,
                    path,
                    menu_dispatch.clone(),
                    move |()| confirm_delete.set(vec![doomed.clone()]),
                    Some((move |()| selection.toggle(select_path.clone())).into()),
                )
            } else {
                let all = order.clone();
                let every = !selected.is_empty() && selected.len() == order.len();
                let is_selected = selected_set.contains(&path);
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
                let own = if is_selected {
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
                    let doomed = selected.clone();
                    multi = multi.separator().danger_action(
                        IconType::Trash01,
                        tf(
                            "oneclient.cluster.package_manager.select.delete_count",
                            &[&selected.len()],
                        ),
                        move |()| confirm_delete.set(doomed.clone()),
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
                    .child(toolbar)
                    .child(
                        content_area(Vec::new())
                            .on_sized(move |event: Event<SizedEventData>| {
                                let w = event.data().area.width();
                                if (w - *grid_width.peek()).abs() > 0.5 {
                                    grid_width.set(w);
                                }
                            })
                            .child(content),
                    ),
            )
            .maybe_child(viewing.read().clone().map(|start| {
                ScreenshotViewer::new(shots.clone(), start, move |_| viewing.clone().set(None))
                    .into_element()
            }))
            .maybe_child(confirm_overlay)
            .maybe_child(menu_overlay)
            .into_element()
    }
}

fn toolbar_actions(
    all_paths: Rc<[PathBuf]>,
    folder: Option<PathBuf>,
    selection: Selection<PathBuf>,
    selected: Vec<PathBuf>,
    mut confirm_delete: State<Vec<PathBuf>>,
) -> Vec<Element> {
    let count = selected.len();
    if !selection.is_active() {
        let mut actions = vec![open_folder_action(
            folder,
            t("oneclient.layout.cluster.screenshots_folder").to_string(),
        )];
        if !all_paths.is_empty() {
            actions.push(
                toolbar_secondary(
                    IconType::Pencil01,
                    t("oneclient.cluster.package_manager.select.select"),
                )
                .on_press(move |_| selection.enter())
                .into_element(),
            );
        }
        return actions;
    }

    let every = count > 0 && count == all_paths.len();
    vec![
        label()
            .text(tf(
                "oneclient.cluster.package_manager.select.count",
                &[&count],
            ))
            .width(Size::px(SELECTION_COUNT_W))
            .font_size(text_size(12.))
            .max_lines(1)
            .text_overflow(TextOverflow::Ellipsis)
            .color(colors::fg_secondary())
            .into_element(),
        selection_action(
            IconType::Check,
            t("oneclient.cluster.package_manager.select.select_all").to_string(),
            None,
        )
        .enabled(!every && !all_paths.is_empty())
        .on_press(move |_| selection.toggle_all(&all_paths))
        .into_element(),
        selection_action(
            IconType::Minus,
            t("oneclient.cluster.package_manager.select.unselect_all").to_string(),
            None,
        )
        .ghost()
        .enabled(count > 0)
        .on_press(move |_| selection.clear())
        .into_element(),
        selection_action(
            IconType::Trash01,
            tf("oneclient.cluster.package_manager.select.delete", &[&count]),
            Some(114.),
        )
        .danger()
        .enabled(count > 0)
        .on_press(move |_| confirm_delete.set(selected.clone()))
        .into_element(),
        selection_action(
            IconType::XClose,
            t("oneclient.common.cancel").to_string(),
            None,
        )
        .ghost()
        .on_press(move |_| selection.exit())
        .into_element(),
    ]
}

fn res_badge(res: Option<(u32, u32)>) -> Option<Element> {
    res.map(format_res).map(|text| {
        rect()
            .position(Position::new_absolute().bottom(7.).right(7.))
            .height(Size::px(CHIP_H))
            .padding(Gaps::new_symmetric(0., 8.))
            .main_align(Alignment::Center)
            .map(Some(()), |el, ()| chip_surface(el, false))
            .layer(Layer::Relative(3))
            .child(
                label()
                    .text(text)
                    .font_size(text_size(10.))
                    .color(Color::WHITE),
            )
            .into_element()
    })
}

/// The name and details under a tile's preview. Fixed so the virtual list knows every row's height
fn tile_footer_height() -> f32 {
    let line = |size| (text_size(size) * 1.4).ceil();
    TILE_FOOTER_PAD * 2. + line(14.) + TILE_FOOTER_GAP + line(12.)
}

fn thumbnail(info: &ScreenshotInfo) -> LocalImage {
    LocalImage::new(info.path.clone(), THUMB_EDGE, true)
        .revision(info.created.timestamp_millis() ^ info.size_bytes as i64)
        .skeleton(true)
        .retained(true)
}

const CHIP_H: f32 = 26.;

/// The backing of anything small lying on a preview
fn chip_surface(chip: Rect, hovered: bool) -> Rect {
    if colors::active_theme().liquid_glass {
        glass::on_media(chip, CHIP_H / 2.).maybe(hovered, |el| {
            el.border(border_all_color(1., Color::WHITE).alignment(BorderAlignment::Inner))
        })
    } else {
        chip.corner_radius(rounded(6.)).background(Color::from_argb(
            if hovered { 220 } else { 170 },
            0,
            0,
            0,
        ))
    }
}

/// The preview's actions in its bottom-left corner, across from the resolution badge.
fn action_chips(chips: Vec<Element>) -> Element {
    rect()
        .position(Position::new_absolute().bottom(7.).left(7.))
        .layer(Layer::Relative(3))
        .horizontal()
        .spacing(4.)
        .children(chips)
        .into_element()
}

fn action_chip(
    icon: IconType,
    alt: &'static str,
    mut hovered: State<bool>,
    mut on_press: impl FnMut() + 'static,
) -> Element {
    let chip = rect()
        .width(Size::px(CHIP_H))
        .height(Size::px(CHIP_H))
        .center()
        .map(Some(()), |el, ()| chip_surface(el, *hovered.read()))
        .cursor(CursorIcon::Pointer)
        .a11y_alt(alt)
        .on_pointer_enter(move |_| hovered.set(true))
        .on_pointer_leave(move |_| hovered.set(false))
        // The tile behind opens the screenshot on press
        .on_press(move |e: Event<PressEventData>| {
            e.stop_propagation();
            on_press();
        })
        .child(Icon::new(icon).size(14.).color(Color::WHITE));
    Pressable::new(chip).outline(Color::WHITE).into_element()
}

#[derive(PartialEq)]
struct ScreenshotTile {
    info: ScreenshotInfo,
    selected: bool,
    selecting: bool,
    any_selected: bool,
    preview_h: f32,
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
        let can_copy = !self.selecting;
        let copy_path = info.path.clone();

        let on_activate = self.on_activate.clone();
        let on_context = self.on_context.clone();

        let border_color = if *hovered.read() {
            colors::component_border_hover()
        } else {
            colors::component_border()
        };

        let selected = self.selected;
        let tile = rect()
            .vertical()
            .width(Size::flex(1.0))
            .a11y_alt(info.name.clone())
            .maybe(self.selecting, |el| {
                el.a11y_builder(move |node| node.set_toggled(Toggled::from(selected)))
            })
            .corner_radius(rounded(ROW_RADIUS))
            .background(colors::card())
            .overflow(Overflow::Clip)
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
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .child(
                        rect()
                            .width(Size::fill())
                            .height(Size::px(self.preview_h))
                            .overflow(Overflow::Clip)
                            .background(colors::component_bg())
                            .child(thumbnail(&info))
                            .maybe_child(res_badge(info.resolution))
                            .maybe_child((can_copy && show_copy).then(|| {
                                action_chips(vec![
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
                                ])
                            })),
                    )
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .height(Size::px(tile_footer_height()))
                            .main_align(Alignment::Center)
                            .padding(Gaps::new_symmetric(TILE_FOOTER_PAD, 12.))
                            .spacing(TILE_FOOTER_GAP)
                            .child(row_title(info.name.clone(), colors::fg_primary()))
                            .child(row_line(
                                joined_line([
                                    format_size(info.size_bytes).as_str(),
                                    fmt_date(info.created).as_str(),
                                ]),
                                colors::fg_secondary(),
                            )),
                    ),
            )
            // Over the preview, which would hide the tile's own edge
            .child(
                rect()
                    .position(Position::new_absolute().top(0.).left(0.))
                    .width(Size::percent(100.))
                    .height(Size::percent(100.))
                    .layer(Layer::Relative(4))
                    .interactive(false)
                    .corner_radius(rounded(ROW_RADIUS))
                    .border(border_all_color(1., border_color).alignment(BorderAlignment::Inner)),
            )
            .maybe_child(unpicked_veil(
                self.selected,
                self.any_selected,
                ROW_RADIUS,
                0.,
            ))
            .maybe_child(self.selecting.then(|| selection_mark(self.selected)));
        Pressable::new(tile).over_content(ROW_RADIUS)
    }
}

#[derive(PartialEq)]
struct ScreenshotRow {
    info: ScreenshotInfo,
    selected: bool,
    selecting: bool,
    any_selected: bool,
    on_activate: EventHandler<()>,
    on_context: EventHandler<(f32, f32)>,
}

impl Component for ScreenshotRow {
    fn render(&self) -> impl IntoElement {
        let info = self.info.clone();
        let hovered = use_state(|| false);

        let on_activate = self.on_activate.clone();
        let on_context = self.on_context.clone();

        let thumb = rect()
            .width(Size::px(LIST_THUMB_W))
            .height(Size::px(ROW_ICON))
            .corner_radius(rounded(6.))
            .overflow(Overflow::Clip)
            .background(colors::component_bg())
            .child(thumbnail(&info));
        let resolution = info.resolution.map(format_res).unwrap_or_default();
        let selected = self.selected;

        rect()
            .width(Size::fill())
            .child(Pressable::new(
                row_surface(hovered)
                    .a11y_alt(info.name.clone())
                    .maybe(self.selecting, |el| {
                        el.a11y_builder(move |node| node.set_toggled(Toggled::from(selected)))
                    })
                    .cursor(CursorIcon::Pointer)
                    .on_press(move |_| on_activate.call(()))
                    .on_secondary_down(move |e: Event<PressEventData>| {
                        if let PressEventData::Mouse(m) = e.data() {
                            on_context
                                .call((m.global_location.x as f32, m.global_location.y as f32));
                        }
                    })
                    .child(thumb)
                    .child(
                        rect()
                            .vertical()
                            .width(Size::flex(1.0))
                            .spacing(4.)
                            .child(row_title(info.name.clone(), colors::fg_primary()))
                            .child(row_line(
                                joined_line([resolution.as_str(), fmt_date(info.created).as_str()]),
                                colors::fg_secondary(),
                            )),
                    )
                    .child(meta_size(info.size_bytes)),
            ))
            .maybe_child(unpicked_veil(
                self.selected,
                self.any_selected,
                ROW_RADIUS,
                0.,
            ))
            .maybe_child(self.selecting.then(|| selection_mark(self.selected)))
    }
}
