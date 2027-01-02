//! Browse inside the instance pop-up. The categories read as the pop-up's rail and the toolbar and
//! results as its content pages, so adding content never looks like leaving the instance.

use std::collections::HashMap;
use std::rc::Rc;

use oneclient_content::packages::types::ProjectSummary;

use super::cards::instance_row;
use super::skeletons::InstanceSkeletonRow;
use super::*;
use crate::components::{CARD_H as ROW_H, ROW_GAP, pager_width};
use crate::hooks::SearchOverride;
use crate::layout::ClusterShell;

/// The instance shell's space between the header divider and every page
const CONTENT_TOP: f32 = 16.;
/// Below this the rows drop their downloads count and the pager shows fewer pages
const COMPACT_W: f32 = 620.;
/// Room the result count needs beside the centered pager
const SUMMARY_W: f32 = 190.;

type InstalledMap = HashMap<(ProviderId, String), Installed>;

/// Room the count alone needs, without the page number the buttons already show
const COUNT_W: f32 = 84.;

/// What fits beside the page buttons centered in `width`
fn pager_summary(
    width: f32,
    total: usize,
    page: usize,
    pages: usize,
    window: usize,
) -> Option<String> {
    let room = (width - pager_width(page, pages, window)) / 2.;
    if room >= SUMMARY_W {
        Some(result_summary(total, page, pages))
    } else if room >= COUNT_W {
        Some(tf(
            if total == 1 {
                "oneclient.browser.index.summary.count.one"
            } else {
                "oneclient.browser.index.summary.count"
            },
            &[&abbreviate_number(total as u64)],
        ))
    } else {
        None
    }
}

pub(super) struct InstanceBrowse {
    pub cluster_id: i64,
    pub package_type: String,
    pub override_button: Option<OverrideButton>,
    pub provider: State<ProviderId>,
    pub curseforge_blocked: bool,
    pub query: State<String>,
    pub categories: Vec<String>,
    pub selected_categories: State<Vec<String>>,
    pub sort: State<SearchSort>,
    pub loader: Option<State<Option<GameLoader>>>,
    pub side: Option<State<Option<SearchSide>>>,
    /// Mods can be filtered by side on some providers. The toolbar keeps the picker's room either
    /// way, so switching provider never slides the provider switch or the sort picker.
    pub side_slot: bool,
    pub packages: Rc<Vec<ProjectSummary>>,
    pub installed: Rc<InstalledMap>,
    pub ownership_ready: bool,
    pub add_to_cluster: bool,
    pub search_override: Option<SearchOverride>,
    pub pending: bool,
    /// The search failed and nothing is on screen: Retry, not "No results"
    pub failed: bool,
    pub on_retry: EventHandler<()>,
    /// Changes with every effective search, so any change scrolls back to the top
    pub scroll_key: u64,
    pub results_slide: f32,
    pub total: usize,
    pub page: State<usize>,
    pub pages: Option<usize>,
}

impl InstanceBrowse {
    /// Called from the browser's render, so these hooks always run in the same order
    pub(super) fn render(self) -> Element {
        let padding = ClusterShell::workspace_padding();
        let rail_width = ClusterShell::workspace_rail_width();
        let (row_height, row_gap) = ClusterShell::workspace_rail_rows();

        let pane_width = use_state(|| 0f32);

        let width = *pane_width.read();
        let compact = width > 0. && width < COMPACT_W;
        let cluster_id = self.cluster_id;
        let package_type = self.package_type.clone();
        let add_to_cluster = self.add_to_cluster;
        let search_override = self.search_override.clone();
        let installed = self.installed;
        let ownership_ready = self.ownership_ready;
        let packages = self.packages;

        let surface = if crate::hooks::use_fullscreen_workspaces() {
            colors::page()
        } else {
            colors::page_elevated()
        };
        let list = ScrollArea::new()
            .width(Size::fill())
            .height(Size::fill())
            .scrollbar_gutter(true)
            // Glass dialogs have no solid surface to fade into
            .maybe(!colors::active_theme().liquid_glass, |el| {
                el.bottom_fade(surface)
            })
            .reset_key(self.scroll_key);
        let results = if !packages.is_empty() {
            list.lazy(packages.len(), ROW_H, ROW_GAP, move |i| {
                instance_row(
                    packages[i].clone(),
                    cluster_id,
                    &package_type,
                    &installed,
                    ownership_ready,
                    add_to_cluster,
                    search_override.clone(),
                    compact,
                )
                .into_element()
            })
            .into_element()
        } else if self.pending {
            list.lazy(BROWSE_PAGE_SIZE, ROW_H, ROW_GAP, |_| {
                InstanceSkeletonRow.into_element()
            })
            .into_element()
        } else if self.failed {
            let on_retry = self.on_retry.clone();
            state_panel(rect().child(super::load_failed(
                t("oneclient.browser.index.load_failed"),
                move |()| on_retry.call(()),
            )))
        } else {
            empty_panel()
        };

        let pager = self
            .pages
            .map(|pages| pager(self.page, pages, self.total, self.pending, width, true));

        let toolbar = Toolbar {
            placeholder: tf(
                "oneclient.browser.index.search_type",
                &[&type_title(&self.package_type).to_lowercase()],
            ),
            override_button: self.override_button,
            provider: self.provider,
            curseforge_blocked: self.curseforge_blocked,
            query: self.query,
            trailing: Trailing::Filters {
                sort: self.sort,
                loader: self.loader,
                side: self.side,
                side_slot: self.side_slot,
            },
        }
        .render_row();

        rect()
            .horizontal()
            .content(Content::Flex)
            .width(Size::fill())
            .height(Size::fill())
            .padding(Gaps::new(CONTENT_TOP, padding, padding, padding))
            .child(CategoryRail {
                categories: self.categories,
                selected: self.selected_categories,
                width: rail_width,
                gap: ClusterShell::workspace_rail_gap(),
                row_height,
                row_gap,
                fade_surface: surface,
            })
            .child(
                rect()
                    .vertical()
                    .content(Content::Flex)
                    .width(Size::flex(1.))
                    .height(Size::fill())
                    .spacing(GROUP_GAP)
                    .on_sized(track_width(pane_width))
                    .child(toolbar)
                    .child(
                        rect()
                            .width(Size::fill())
                            .height(Size::flex(1.))
                            .overflow(Overflow::Clip)
                            .child(crate::ui::entrance_motion_layer(
                                0.,
                                self.results_slide,
                                1.,
                                results,
                            )),
                    )
                    .maybe_child(pager),
            )
            .into_element()
    }
}

/// The page buttons, with the result count on their left where it fits
pub(super) fn pager(
    page: State<usize>,
    pages: usize,
    total: usize,
    pending: bool,
    width: f32,
    with_summary: bool,
) -> Element {
    let window = if width > 0. && width < COMPACT_W {
        3
    } else {
        5
    };
    let summary = (with_summary && !pending)
        .then(|| pager_summary(width, total, *page.read(), pages, window))
        .flatten();
    rect()
        .width(Size::fill())
        .height(Size::px(32.))
        .child(
            Pagination::new(page, pages)
                .window(window)
                .enabled(!pending),
        )
        .maybe_child(summary.map(|summary| {
            rect()
                .position(Position::new_absolute().left(0.).top(0.))
                .height(Size::px(32.))
                .main_align(Alignment::Center)
                .child(
                    label()
                        .text(summary)
                        .max_lines(1)
                        .font_size(text_size(12.))
                        .color(colors::fg_secondary()),
                )
        }))
        .into_element()
}

/// "81K results, page 1 of 3,390"
pub(super) fn result_summary(total: usize, page: usize, pages: usize) -> String {
    tf(
        if total == 1 {
            "oneclient.browser.index.summary.one"
        } else {
            "oneclient.browser.index.summary"
        },
        &[&abbreviate_number(total as u64), &(page + 1), &pages],
    )
}

pub(super) fn empty_panel() -> Element {
    state_panel(
        rect()
            .child(
                Icon::new(IconType::SearchMd)
                    .size(28.)
                    .color(colors::fg_secondary()),
            )
            .child(
                label()
                    .text(t("oneclient.browser.index.no_results"))
                    .width(Size::fill())
                    .text_align(TextAlign::Center)
                    .font_size(text_size(14.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .color(colors::fg_primary()),
            ),
    )
}

/// The categories as a second rail: the rail's width, rows and heading, scrolling on its own with
/// its thumb in the gap beside it, like the rail's
#[derive(PartialEq)]
struct CategoryRail {
    categories: Vec<String>,
    selected: State<Vec<String>>,
    width: f32,
    /// The gap to the results, which holds the scrollbar
    gap: f32,
    row_height: f32,
    row_gap: f32,
    fade_surface: Color,
}

impl Component for CategoryRail {
    fn render(&self) -> impl IntoElement {
        let scroll = ScrollArea::new()
            .width(Size::fill())
            .height(Size::flex(1.))
            .auto_hide_scrollbar()
            // Glass dialogs have no solid surface to fade into
            .maybe(!colors::active_theme().liquid_glass, |el| {
                el.bottom_fade(self.fade_surface).top_fade()
            })
            // The thumb sits in the gap beside the rows, so they stay as wide as the rail's
            .padding(Gaps::new(0., self.gap, 4., 0.))
            .spacing(self.row_gap)
            .append_children(sidebar::category_rows(
                self.selected,
                &self.categories,
                self.row_height,
            ));

        rect()
            .vertical()
            .content(Content::Flex)
            .width(Size::px(self.width + self.gap))
            .height(Size::fill())
            .spacing(CONTROL_GAP)
            .child(sidebar::category_heading())
            .child(scroll)
    }
}
