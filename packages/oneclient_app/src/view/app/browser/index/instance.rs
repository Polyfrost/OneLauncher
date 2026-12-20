//! Browse inside the instance pop-up. The categories read as the pop-up's rail and the toolbar and
//! results as its content pages, so adding content never looks like leaving the instance.

use std::collections::HashMap;
use std::rc::Rc;

use oneclient_content::packages::types::ProjectSummary;

use super::cards::instance_row;
use super::skeletons::InstanceSkeletonRow;
use super::*;
use crate::components::{CARD_H as ROW_H, ROW_GAP, ROW_RADIUS};
use crate::hooks::SearchOverride;
use crate::layout::ClusterShell;
use crate::theme::rounded;
use crate::ui::border_all_color;

/// The instance shell's space between the header divider and every page
const CONTENT_TOP: f32 = 16.;
/// Below this the rows drop their downloads count and the pager shows fewer pages
const COMPACT_W: f32 = 620.;
/// Room the result count needs beside the centered pager
const SUMMARY_W: f32 = 190.;

type InstalledMap = HashMap<(ProviderId, String), Installed>;

/// Whether the result count fits beside a pager of `window` pages centered in `width`
fn summary_fits(width: f32, window: usize) -> bool {
    // first, previous, the window, both ends with their gaps, next and last
    let pager = (window + 6) as f32 * 32. + 40. + (window + 9) as f32 * 6.;
    (width - pager) / 2. >= SUMMARY_W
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
    pub packages: Vec<ProjectSummary>,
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
        let current_page = *self.page.read();
        let cluster_id = self.cluster_id;
        let package_type = self.package_type.clone();
        let add_to_cluster = self.add_to_cluster;
        let search_override = self.search_override.clone();
        let installed = self.installed;
        let ownership_ready = self.ownership_ready;
        let packages = self.packages;

        let list = ScrollArea::new()
            .width(Size::fill())
            .height(Size::fill())
            .auto_hide_scrollbar()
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
            result_surface(super::load_failed(
                t("oneclient.browser.index.load_failed"),
                move |()| on_retry.call(()),
            ))
        } else {
            empty_panel()
        };

        let window = if compact { 3 } else { 5 };
        let summary = self
            .pages
            .filter(|_| !self.pending && summary_fits(width, window))
            .map(|pages| {
                tf(
                    "oneclient.browser.index.summary",
                    &[
                        &abbreviate_number(self.total as u64),
                        &(current_page + 1),
                        &pages,
                    ],
                )
            });
        let pager = self.pages.map(|pages| {
            rect()
                .width(Size::fill())
                .height(Size::px(32.))
                .child(
                    Pagination::new(self.page, pages)
                        .window(window)
                        .enabled(!self.pending),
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
        });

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

fn empty_panel() -> Element {
    result_surface(
        rect()
            .vertical()
            .width(Size::fill())
            .cross_align(Alignment::Center)
            .spacing(8.)
            .child(
                Icon::new(IconType::SearchMd)
                    .size(28.)
                    .color(colors::fg_secondary()),
            )
            .child(
                label()
                    .text(t("oneclient.browser.index.no_results"))
                    .text_align(TextAlign::Center)
                    .font_size(text_size(14.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .color(colors::fg_primary()),
            )
            .into_element(),
    )
}

/// The content pages' empty surface with `message` about 30% down
fn result_surface(message: Element) -> Element {
    rect()
        .vertical()
        .content(Content::Flex)
        .width(Size::fill())
        .height(Size::fill())
        .padding(Gaps::new_all(32.))
        .corner_radius(rounded(ROW_RADIUS))
        .background(colors::card())
        .border(border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner))
        .child(rect().width(Size::fill()).height(Size::flex(3.)))
        .child(message)
        .child(rect().width(Size::fill()).height(Size::flex(7.)))
        .into_element()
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
}

impl Component for CategoryRail {
    fn render(&self) -> impl IntoElement {
        let scroll = ScrollArea::new()
            .width(Size::fill())
            .height(Size::flex(1.))
            .auto_hide_scrollbar()
            // Provider category counts differ. Reserve the same track even when the list fits.
            .padding(Gaps::new(
                0.,
                super::sidebar::CATEGORY_SCROLLBAR_GUTTER + 4.,
                4.,
                0.,
            ))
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
            .padding(Gaps::new(0., self.gap, 0., 0.))
            .spacing(CONTROL_GAP)
            .child(sidebar::category_heading())
            .child(scroll)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_result_count_only_shows_with_room_beside_the_pager() {
        assert!(!summary_fits(508., 3));
        assert!(summary_fits(1000., 5));
    }
}

#[cfg(test)]
mod category_tests {
    use super::*;
    use freya_testing::TestingRunner;
    use std::time::Duration;

    #[test]
    fn all_keeps_its_width_when_the_provider_adds_or_removes_a_scrollbar() {
        fn app() -> impl IntoElement {
            let count = use_consume::<State<usize>>();
            CategoryRail {
                categories: (0..count()).map(|i| format!("Category {i}")).collect(),
                selected: use_state(Vec::new),
                width: 196.,
                gap: 16.,
                row_height: 32.,
                row_gap: 2.,
            }
        }
        let (mut runner, mut count) = TestingRunner::new(
            app,
            (800., 240.).into(),
            |runner| runner.provide_root_context(|| State::create(2usize)),
            1.,
        );
        let all_width = |runner: &TestingRunner| {
            runner
                .find(|node, element| {
                    let mut access = element.accessibility().builder.clone();
                    element.finish_accessibility(&mut access);
                    (access.label() == Some("All")).then(|| node.layout().area.width())
                })
                .unwrap()
        };
        runner.poll_n(Duration::ZERO, 8);
        let before = all_width(&runner);
        runner.run_in(|| count.set(30));
        runner.poll_n(Duration::ZERO, 8);
        assert_eq!(all_width(&runner), before);
        runner.run_in(|| count.set(2));
        runner.poll_n(Duration::ZERO, 8);
        assert_eq!(all_width(&runner), before);
    }
}
