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
use crate::utils::capitalize;

/// The instance shell's space between the header divider and every page
const CONTENT_TOP: f32 = 16.;
/// Toolbar controls, as on the content pages
pub(super) const CONTROL_H: f32 = 34.;
/// Between controls of one toolbar group
const CONTROL_GAP: f32 = 8.;
/// Between toolbar groups, and between the toolbar and the results
const GROUP_GAP: f32 = 12.;
const SEARCH_MIN_W: f32 = 160.;
const SEARCH_MAX_W: f32 = 280.;
const PICKER_W: f32 = 132.;
const PROVIDER_SEGMENT_W: f32 = 28.;
const PROVIDER_ICON_SIZE: f32 = 14.;
const PROVIDER_LABEL_GAP: f32 = 6.;
const PROVIDER_LABEL_PADDING: f32 = 20.;
const PROVIDER_TRACK_CHROME: f32 = 8.;
/// Breathing room kept on a single toolbar line, so measuring noise never makes it overlap
const ONE_LINE_SLACK: f32 = 8.;
/// A rail row's text inset
const RAIL_INSET: f32 = 10.;
/// Below this the rows drop their downloads count and the pager shows fewer pages
const COMPACT_W: f32 = 620.;
/// Room the result count needs beside the centered pager
const SUMMARY_W: f32 = 190.;

type InstalledMap = HashMap<(ProviderId, String), Installed>;

/// How the toolbar lays out at a measured width
#[derive(Clone, Copy, Debug, PartialEq)]
struct ToolbarFit {
    stacked: bool,
    search_w: f32,
    provider_labels: bool,
}

/// Reserve a slot for every picker, including Modrinth's side picker when CurseForge is active.
fn toolbar_fit(
    available: f32,
    has_override: bool,
    picker_count: usize,
    label_width: f32,
) -> ToolbarFit {
    let chips = if has_override { 108. + GROUP_GAP } else { 0. };
    let reserved = chips
        + picker_count as f32 * (PICKER_W + CONTROL_GAP)
        + PROVIDER_TRACK_CHROME
        + GROUP_GAP
        + ONE_LINE_SLACK;
    let labelled_segment_w = provider_label_segment_width(label_width);
    let provider_labels =
        label_width > 0. && available >= SEARCH_MIN_W + reserved + 2. * labelled_segment_w;
    let segment_w = if provider_labels {
        labelled_segment_w
    } else {
        PROVIDER_SEGMENT_W
    };
    let together = reserved + 2. * segment_w;
    let stacked = available < SEARCH_MIN_W + together;
    let search_w = if stacked {
        available - chips
    } else {
        available - together
    };
    ToolbarFit {
        stacked,
        search_w: search_w.clamp(0., SEARCH_MAX_W),
        provider_labels,
    }
}

fn provider_label_segment_width(label_width: f32) -> f32 {
    (label_width + PROVIDER_ICON_SIZE + PROVIDER_LABEL_GAP + PROVIDER_LABEL_PADDING).ceil()
}

/// Whether the result count fits beside a pager of `window` pages centered in `width`
fn summary_fits(width: f32, window: usize) -> bool {
    // first, previous, the window, both ends with their gaps, next and last
    let pager = (window + 6) as f32 * 32. + 40. + (window + 9) as f32 * 6.;
    (width - pager) / 2. >= SUMMARY_W
}

fn track_width(mut state: State<f32>) -> impl FnMut(Event<SizedEventData>) {
    move |event: Event<SizedEventData>| {
        let next = event.data().area.width();
        if (*state.peek() - next).abs() > 0.5 {
            state.set(next);
        }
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
        let toolbar_width = use_state(|| 0f32);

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

        let toolbar = toolbar(
            Toolbar {
                placeholder: tf(
                    "oneclient.browser.index.search_type",
                    &[&type_title(&self.package_type).to_lowercase()],
                ),
                override_button: self.override_button,
                provider: self.provider,
                curseforge_blocked: self.curseforge_blocked,
                query: self.query,
                sort: self.sort,
                loader: self.loader,
                side: self.side,
                side_slot: self.side_slot,
            },
            toolbar_width,
        );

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

struct Toolbar {
    placeholder: String,
    override_button: Option<OverrideButton>,
    provider: State<ProviderId>,
    curseforge_blocked: bool,
    query: State<String>,
    sort: State<SearchSort>,
    loader: Option<State<Option<GameLoader>>>,
    side: Option<State<Option<SearchSide>>>,
    side_slot: bool,
}

fn toolbar(parts: Toolbar, width: State<f32>) -> Element {
    let pickers = usize::from(parts.loader.is_some())
        + usize::from(parts.side.is_some() || parts.side_slot)
        + 1;
    let provider_label_width = use_state(|| 0.);
    let label_width = *provider_label_width.read();
    let fit = toolbar_fit(
        *width.read(),
        parts.override_button.is_some(),
        pickers,
        label_width,
    );

    let search = TextInput::new(parts.query)
        .search()
        .clearable()
        .placeholder(parts.placeholder)
        .width(Size::px(fit.search_w))
        .height(Size::px(CONTROL_H))
        .leading(
            Icon::new(IconType::SearchMd)
                .size(14.)
                .color(colors::fg_secondary())
                .into_element(),
        );
    let curseforge_blocked = parts.curseforge_blocked;
    let providers = SegmentedControl::new(parts.provider)
        .no_tint()
        .static_indicator()
        .height(28.)
        .icon_size(PROVIDER_ICON_SIZE)
        .equal_width(if fit.provider_labels {
            provider_label_segment_width(label_width)
        } else {
            PROVIDER_SEGMENT_W
        });
    let providers = providers.segments(ProviderId::REMOTE_PROVIDERS.iter().map(move |provider| {
        let mut segment = Segment::new(*provider)
            .icon(IconType::from(*provider))
            .tooltip(provider.to_string());
        if curseforge_blocked && *provider == ProviderId::CurseForge {
            segment = segment
                .disabled(true)
                .tooltip(t("oneclient.browser.index.curseforge_blocked"));
        }
        if fit.provider_labels {
            segment.label(provider.to_string())
        } else {
            segment
        }
    }));
    let controls = rect()
        .horizontal()
        .height(Size::px(CONTROL_H))
        .cross_align(Alignment::Center)
        .spacing(CONTROL_GAP)
        // The side picker leads the group, so on a provider without it the reserved room reads as
        // part of the gap before the controls instead of a hole between them
        .maybe_child(match parts.side {
            Some(side) => Some(
                SidePicker {
                    side,
                    width: PICKER_W,
                    height: CONTROL_H,
                }
                .into_element(),
            ),
            None => parts.side_slot.then(|| {
                rect()
                    .width(Size::px(PICKER_W))
                    .height(Size::px(CONTROL_H))
                    .into_element()
            }),
        })
        .child(providers)
        .maybe_child(parts.loader.map(|loader| LoaderPicker {
            loader,
            width: PICKER_W,
            height: CONTROL_H,
        }))
        .child(SortPicker {
            sort: parts.sort,
            width: PICKER_W,
            height: CONTROL_H,
        });

    let line = || {
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(CONTROL_H))
            .cross_align(Alignment::Center)
    };
    let find = rect()
        .horizontal()
        .height(Size::px(CONTROL_H))
        .cross_align(Alignment::Center)
        .spacing(GROUP_GAP)
        .child(search)
        .maybe_child(parts.override_button);
    let inner = if fit.stacked {
        rect()
            .vertical()
            .width(Size::fill())
            .spacing(CONTROL_GAP)
            .child(line().child(find))
            .child(line().main_align(Alignment::End).child(controls))
    } else {
        rect().width(Size::fill()).child(
            line()
                .main_align(Alignment::SpaceBetween)
                .child(find)
                .child(controls),
        )
    };

    rect()
        .vertical()
        .width(Size::fill())
        .on_sized(track_width(width))
        .child(
            rect()
                .vertical()
                .position(Position::new_absolute().left(0.).top(0.))
                .opacity(0.)
                .interactive(false)
                .a11y_builder(|node| node.set_hidden())
                .on_sized(track_width(provider_label_width))
                .children(ProviderId::REMOTE_PROVIDERS.iter().map(|provider| {
                    label()
                        .text(provider.to_string())
                        .font_size(text_size(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .max_lines(1)
                })),
        )
        .child(inner)
        .into_element()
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
        let mut selected = self.selected;
        let none_selected = selected.read().is_empty();
        let row_height = self.row_height;

        let all = RailCategory {
            name: t("oneclient.clusters.page.filter.all").to_string(),
            selected: none_selected,
            check: false,
            height: row_height,
            on_press: (move |()| selected.set(Vec::new())).into(),
            key: DiffKey::None,
        }
        .key("all")
        .into_element();
        let rows = self.categories.iter().map(move |category| {
            let is_selected = selected.read().contains(category);
            let toggled = category.clone();
            RailCategory {
                name: capitalize(category),
                selected: is_selected,
                check: true,
                height: row_height,
                on_press: (move |()| {
                    let mut current = selected.read().clone();
                    if let Some(i) = current.iter().position(|c| *c == toggled) {
                        current.remove(i);
                    } else {
                        current.push(toggled.clone());
                    }
                    selected.set(current);
                })
                .into(),
                key: DiffKey::None,
            }
            .key(category.clone())
            .into_element()
        });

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
            .child(all)
            .append_children(rows);

        rect()
            .vertical()
            .content(Content::Flex)
            .width(Size::px(self.width + self.gap))
            .height(Size::fill())
            .padding(Gaps::new(0., self.gap, 0., 0.))
            .spacing(CONTROL_GAP)
            .child(
                // As tall as the toolbar, so the heading sits on the search's centre line
                rect()
                    .width(Size::fill())
                    .height(Size::px(CONTROL_H))
                    .padding(Gaps::new(0., 0., 0., RAIL_INSET))
                    .main_align(Alignment::Center)
                    .child(
                        label()
                            .text(t("oneclient.browser.index.categories"))
                            .font_size(text_size(11.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .color(ClusterShell::workspace_rail_ink()),
                    ),
            )
            .child(scroll)
    }
}

#[derive(PartialEq)]
struct RailCategory {
    name: String,
    selected: bool,
    /// Categories combine, so each picked one shows a check; "All" doesn't need one
    check: bool,
    height: f32,
    on_press: EventHandler<()>,
    key: DiffKey,
}

impl KeyExt for RailCategory {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for RailCategory {
    fn render(&self) -> impl IntoElement {
        let mut hover = use_state(|| false);
        let id = use_a11y();
        let focus = use_focus(id);
        let keyboard = focus() == Focus::Keyboard;
        let selected = self.selected;
        let ink = if selected || hover() || keyboard {
            colors::fg_primary()
        } else {
            ClusterShell::workspace_rail_ink()
        };
        let on_press = self.on_press.clone();

        rect()
            .horizontal()
            .content(Content::Flex)
            .width(Size::fill())
            .height(Size::px(self.height))
            .padding(Gaps::new_symmetric(0., RAIL_INSET))
            .spacing(10.)
            .cross_align(Alignment::Center)
            .corner_radius(rounded(8.))
            .background(if selected {
                colors::brand().with_a(if colors::is_light() { 34 } else { 67 })
            } else if hover() {
                colors::ghost_overlay_hover()
            } else {
                Color::TRANSPARENT
            })
            .maybe(keyboard, |el| {
                el.border(border_all_color(1., colors::fg_primary()))
            })
            .a11y_id(id)
            .a11y_role(AccessibilityRole::Button)
            .a11y_focusable(true)
            .a11y_alt(self.name.clone())
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hover.set_if_modified(true))
            .on_pointer_leave(move |_| hover.set_if_modified(false))
            .on_press(move |_| on_press.call(()))
            .child(
                label()
                    .text(self.name.clone())
                    .width(Size::flex(1.))
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .font_size(text_size(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .color(ink),
            )
            .maybe_child(
                (selected && self.check).then(|| Icon::new(IconType::Check).size(14.).color(ink)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_toolbar_stacks_before_search_and_filters_overlap() {
        let compact = toolbar_fit(460., true, 2, 75.);
        assert!(compact.stacked && !compact.provider_labels);
        assert_eq!(compact.search_w, SEARCH_MAX_W);

        let medium = toolbar_fit(700., true, 2, 75.);
        assert!(!medium.stacked && !medium.provider_labels);

        let wide = toolbar_fit(1000., true, 2, 75.);
        assert!(!wide.stacked && wide.provider_labels);
        assert_eq!(wide.search_w, SEARCH_MAX_W);

        // Another picker needs room too, even on the provider that doesn't expose it.
        assert!(!toolbar_fit(900., true, 3, 75.).provider_labels);
    }

    #[test]
    fn the_result_count_only_shows_with_room_beside_the_pager() {
        assert!(!summary_fits(508., 3));
        assert!(summary_fits(1000., 5));
    }
}

#[cfg(test)]
mod toolbar_tests {
    use super::*;
    use freya_testing::TestingRunner;
    use std::time::Duration;

    /// The side picker only exists on Modrinth; it must not push the switch that toggles it
    #[test]
    fn switching_provider_leaves_the_switch_and_sort_in_place() {
        fn app() -> impl IntoElement {
            crate::hooks::use_provide_station(|| {
                let mut app = crate::state::AppState::default();
                app.settings.settings.animations_enabled = false;
                app
            });
            let provider = use_consume::<State<ProviderId>>();
            let side = use_state(|| None::<SearchSide>);
            let parts = Toolbar {
                placeholder: "Search mods".into(),
                override_button: None,
                provider,
                curseforge_blocked: false,
                query: use_state(String::new),
                sort: use_state(|| SearchSort::Relevance),
                loader: None,
                side: (provider() == ProviderId::Modrinth).then_some(side),
                side_slot: true,
            };
            toolbar(parts, use_state(|| 0.))
        }
        for (width, labelled) in [(1000., true), (580., false), (480., false)] {
            let (mut runner, provider) = TestingRunner::new(
                app,
                (width, 300.).into(),
                |runner| runner.provide_root_context(|| State::create(ProviderId::Modrinth)),
                1.,
            );
            let area = |runner: &TestingRunner, text: &str| {
                runner
                    .find(|node, element| {
                        let label_matches = Label::try_downcast(element)
                            .is_some_and(|label| label.text.as_ref() == text);
                        let mut access = element.accessibility().builder.clone();
                        element.finish_accessibility(&mut access);
                        (access.label() == Some(text)
                            || (label_matches
                                && (text != "CurseForge"
                                    || node.layout().area.min_x() > SEARCH_MIN_W)))
                            .then(|| node.layout().area)
                    })
                    .unwrap_or_else(|| panic!("no {text} at {width}"))
            };
            runner.poll_n(Duration::ZERO, 8);
            let names = ["CurseForge", "Relevance"];
            let before = names.map(|name| area(&runner, name));
            let side = area(&runner, "Any side");
            assert!(side.max_x() <= before[0].min_x());
            assert!(before[1].max_x() <= width);
            let visible_label = |runner: &TestingRunner| {
                runner
                    .find_many(|_, element| {
                        Label::try_downcast(element)
                            .filter(|label| label.text.as_ref() == "CurseForge")
                            .map(|_| ())
                    })
                    .len()
            };
            assert_eq!(visible_label(&runner), if labelled { 2 } else { 1 });
            let target = before[0].center();
            runner.click_cursor((f64::from(target.x), f64::from(target.y)));
            runner.poll_n(Duration::ZERO, 8);
            runner.run_in(|| assert_eq!(*provider.peek(), ProviderId::CurseForge));
            let after = names.map(|name| area(&runner, name));
            for (a, b) in before.iter().zip(&after) {
                // The label's weight changes when selected, so compare centres
                assert!((a.center().x - b.center().x).abs() < 3., "{a:?} {b:?}");
                assert_eq!(a.min_y(), b.min_y());
            }
        }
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
