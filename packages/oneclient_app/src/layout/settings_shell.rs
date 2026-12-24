use std::borrow::Cow;
use std::sync::OnceLock;

use freya::prelude::*;
use freya::router::*;
use freya::text_edit::Clipboard;
use oneclient_common::search::{MatchScore, SearchQuery};
use sysinfo::CpuRefreshKind;
use sysinfo::MemoryRefreshKind;
use sysinfo::RefreshKind;
use sysinfo::System;

use crate::components::{Button, Icon, IconType, ScrollArea, TextInput, TooltipPlacement};
use crate::hooks::{latest_changelog_version, use_changelog, use_settings_snapshot};
use crate::i18n::{t, tf};
use crate::routes::Route;
use crate::theme::{colors, glass, rounded, text_size};
use crate::ui::divider;

use super::workspace_dialog::{
    CONTENT_TOP, PAGE_BACK_HEIGHT, WorkspaceLayout, WorkspaceProgress, close_button,
    popup_chrome_opacity,
};
use super::workspace_rail;
use crate::use_dispatch;

const SEARCH_RESULTS_MAX: usize = 12;
const FULL_PAGE_SCROLL_INSET: f32 = 8.;
const PAGE_TOP: f32 = 8.;
const TITLE_GAP: f32 = 18.;

// Both presentations share the same rail and rows. Every dimension follows the
// presentation amount, so nothing in the shell changes mode partway through.
fn settings_layout(width: f32, height: f32, amount: f32) -> WorkspaceLayout {
    let popup = WorkspaceLayout::for_size(width, height, false);
    let page = WorkspaceLayout::for_size(width, height, true);
    let mix = |a: f32, b: f32| a + (b - a) * amount;
    WorkspaceLayout {
        fullscreen: amount >= 0.5,
        presentation: amount,
        width: mix(popup.width, page.width),
        height: mix(popup.height, page.height),
        top: mix(popup.top, page.top),
        left: mix(popup.left, page.left),
        padding: mix(popup.padding, page.padding),
        rail_width: mix(popup.rail_width, page.rail_width),
        row_height: mix(popup.row_height, page.row_height),
        row_gap: mix(popup.row_gap, page.row_gap),
        // The popup divider takes the last pixel above the rail.
        header_height: mix(
            popup.header_height,
            PAGE_BACK_HEIGHT + 2. * PAGE_TOP + SEARCH_HEIGHT - 1.,
        ),
    }
}

/// The settings pane's content width in each presentation. Content that lays
/// out the same way in both stays still while the window morphs between them.
#[derive(Clone, Copy)]
pub(crate) struct SettingsPaneWidths {
    pub popup: f32,
    pub page: f32,
}

pub(crate) fn settings_content_widths() -> SettingsPaneWidths {
    let size = *Platform::get().current_window().root_size.read();
    let pane = |full| WorkspaceLayout::for_size(size.width, size.height, full).pane_width();
    SettingsPaneWidths {
        popup: pane(false),
        // pane_width already subtracts both outer gutters.
        page: pane(true) - FULL_PAGE_SCROLL_INSET - crate::components::SCROLLBAR_GUTTER,
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct SearchItem {
    pub id: &'static str,
    pub icon: IconType,
    pub title: &'static str,
    pub description: &'static str,
    pub keywords: &'static [&'static str],
    pub route: Route,
}

inventory::collect!(SearchItem);

fn search_index() -> Vec<SearchItem> {
    let mut items: Vec<SearchItem> = inventory::iter::<SearchItem>
        .into_iter()
        .map(|item| SearchItem {
            title: t(item.title),
            description: t(item.description),
            ..item.clone()
        })
        .collect();
    items.sort_by_key(|item| item.id);
    items
}

#[derive(PartialEq, Clone, Copy)]
pub enum SettingsTab {
    MinecraftSettings,
    Accounts,
    LauncherSettings,
    Java,
    Storage,
    Appearance,
    Apis,
    Language,
    DeveloperOptions,
    Changelog,
}

impl SettingsTab {
    fn label(self) -> &'static str {
        match self {
            Self::MinecraftSettings => t("oneclient.layout.settings.tab.minecraft"),
            Self::Accounts => t("oneclient.layout.settings.tab.accounts"),
            Self::LauncherSettings => t("oneclient.layout.settings.tab.launcher"),
            Self::Java => "Java",
            Self::Storage => t("oneclient.layout.settings.tab.storage"),
            Self::Appearance => t("oneclient.layout.settings.tab.appearance"),
            Self::Apis => t("oneclient.layout.settings.tab.apis"),
            Self::Language => t("oneclient.layout.settings.tab.language"),
            Self::DeveloperOptions => t("oneclient.layout.settings.tab.developer"),
            Self::Changelog => t("oneclient.layout.settings.tab.changelog"),
        }
    }

    fn icon(self) -> IconType {
        match self {
            Self::MinecraftSettings => IconType::Sliders04,
            Self::Accounts => IconType::Users01,
            Self::LauncherSettings => IconType::Rocket02,
            Self::Java => IconType::CodeSnippet02,
            Self::Storage => IconType::Database01,
            Self::Appearance => IconType::Brush01,
            Self::Apis => IconType::Key01,
            Self::Language => IconType::Globe01,
            Self::DeveloperOptions => IconType::Terminal,
            Self::Changelog => IconType::RefreshCcw02,
        }
    }

    fn route(self) -> Route {
        match self {
            Self::MinecraftSettings => Route::SettingsMinecraft {},
            Self::Accounts => Route::SettingsAccounts {},
            Self::LauncherSettings => Route::SettingsLauncher {},
            Self::Java => Route::SettingsJava {},
            Self::Storage => Route::SettingsStorage {},
            Self::Appearance => Route::SettingsAppearance {},
            Self::Apis => Route::SettingsApis {},
            Self::Language => Route::SettingsLanguage {},
            Self::DeveloperOptions => Route::SettingsDeveloper {},
            Self::Changelog => Route::SettingsChangelog {},
        }
    }
}

struct SettingsGroup {
    label: &'static str,
    tabs: &'static [SettingsTab],
}

fn groups() -> [SettingsGroup; 3] {
    [
        SettingsGroup {
            label: t("oneclient.layout.settings.group.launcher"),
            tabs: &[
                SettingsTab::LauncherSettings,
                SettingsTab::Java,
                SettingsTab::Storage,
                SettingsTab::Appearance,
                SettingsTab::Apis,
                SettingsTab::Language,
            ],
        },
        SettingsGroup {
            label: t("oneclient.layout.settings.group.game"),
            tabs: &[SettingsTab::MinecraftSettings, SettingsTab::Accounts],
        },
        SettingsGroup {
            label: t("oneclient.layout.settings.group.about"),
            tabs: &[SettingsTab::DeveloperOptions, SettingsTab::Changelog],
        },
    ]
}

#[derive(PartialEq)]
pub struct SettingsShell;

pub(super) fn route_tab(route: &Route) -> Option<SettingsTab> {
    Some(match route {
        Route::SettingsAppearance {} | Route::SettingsThemeEditor { .. } => SettingsTab::Appearance,
        Route::SettingsMinecraft {} => SettingsTab::MinecraftSettings,
        Route::SettingsAccounts {} => SettingsTab::Accounts,
        Route::SettingsLauncher {} => SettingsTab::LauncherSettings,
        Route::SettingsJava {} => SettingsTab::Java,
        Route::SettingsStorage {} => SettingsTab::Storage,
        Route::SettingsApis {} => SettingsTab::Apis,
        Route::SettingsLanguage {} => SettingsTab::Language,
        Route::SettingsDeveloper {} => SettingsTab::DeveloperOptions,
        Route::SettingsChangelog {} => SettingsTab::Changelog,
        _ => return None,
    })
}

impl Component for SettingsShell {
    fn render(&self) -> impl IntoElement {
        let route = use_route::<Route>();
        let active = route_tab(&route).unwrap_or(SettingsTab::Appearance);
        let amount = *consume_context::<WorkspaceProgress>().0.read();
        let window = *Platform::get().current_window().root_size.read();
        let layout = settings_layout(window.width, window.height, amount);
        let header_alpha = popup_chrome_opacity(amount);
        let rail_top = layout.header_height + 1. - PAGE_BACK_HEIGHT * amount;
        let page_inset = FULL_PAGE_SCROLL_INSET + crate::components::SCROLLBAR_GUTTER;
        // Reserve the gutter continuously, including the first layout pass
        // before the scroll area has measured its content.
        let scrollbar_inset = layout.padding * amount;
        let right = layout.padding + page_inset * amount - scrollbar_inset;
        // The rail already leaves PAGE_TOP below Search. Complete the title gap over the pane.
        let pane_inset = (TITLE_GAP - PAGE_TOP) * amount;

        let changelog_unread = has_unread_changelog();

        let mut search = use_state(String::new);
        let query = SearchQuery::new(&search.read());
        let searching = !query.is_empty();
        if searching {
            crate::view::app::settings::clear_pending_setting_focus();
        }
        let scroll = use_scroll_controller(ScrollConfig::default);
        crate::view::app::settings::provide_settings_scroll(scroll);

        let mut last_route = use_state(|| route.clone());
        if *last_route.peek() != route {
            last_route.set(route.clone());
            search.set_if_modified(String::new());
        }
        let children: Vec<Element> = if !searching {
            vec![Outlet::<Route>::new().into_element()]
        } else {
            search_results(&query, search)
        };

        let title = if searching {
            t("oneclient.layout.settings.search.results")
        } else if matches!(route, Route::SettingsThemeEditor { .. }) {
            t("oneclient.routes.settings_theme_editor")
        } else {
            active.label()
        };
        let pane_left = workspace_rail::pane_slide_space(layout);
        let rail = sidebar(
            &route,
            active,
            changelog_unread,
            WorkspaceLayout {
                padding: workspace_rail::rail_gap(layout),
                ..layout
            },
            search,
        )
        .into_element();
        let mut pane = ScrollArea::new();
        if !colors::active_theme().liquid_glass && amount < 1. {
            pane = pane
                .bottom_fade(colors::with_alpha(
                    super::workspace_dialog::solid_surface(amount),
                    (255. * (1. - amount)) as u8,
                ))
                .bottom_fade_height(crate::view::app::settings::SCROLL_FADE_HEIGHT);
        }
        if amount > 0. && amount < 1. {
            let popup = WorkspaceLayout::for_size(window.width, window.height, false);
            let page = WorkspaceLayout::for_size(window.width, window.height, true);
            pane = pane.viewport_transition(
                popup.height - popup.header_height - 1. - CONTENT_TOP - popup.padding,
                page.height - PAGE_TOP - SEARCH_HEIGHT - TITLE_GAP - page.padding - 8.,
                amount,
            );
        }
        let pane = pane
            .spacing(6.)
            .reset_key(u64::from(searching))
            .scroll_controller(scroll)
            .on_ctx(crate::view::app::settings::provide_settings_scroll_ctx)
            .children(children);

        let popup = 1. - amount;
        let title_left = layout.padding + layout.rail_width + layout.pane_gap();
        let title_right = layout.padding + 44. * popup;
        let popup_height =
            WorkspaceLayout::for_size(window.width, window.height, false).header_height;
        let title_top = (popup_height - SEARCH_HEIGHT) * 0.5 * popup + PAGE_TOP * amount;
        let header = rect()
            .position(Position::new_absolute().top(title_top))
            .width(Size::fill())
            .height(Size::px(SEARCH_HEIGHT))
            .child(
                rect()
                    .position(Position::new_absolute().left(title_left))
                    .width(Size::px((layout.width - title_left - title_right).max(0.)))
                    .height(Size::fill())
                    .main_align(Alignment::Center)
                    .child(
                        label()
                            .text(title)
                            .font_size(text_size(18. + 12. * amount))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::fill())
                            .color(colors::fg_primary()),
                    ),
            )
            .child(
                rect()
                    .position(Position::new_absolute().left(layout.padding))
                    .width(Size::px(layout.rail_width))
                    .child(search_box(search)),
            )
            .maybe_child((header_alpha > 0.).then(|| {
                rect()
                    .position(Position::new_absolute().right(layout.padding).top(1.))
                    .opacity(header_alpha)
                    .child(close_button())
            }));
        // Keep both scroll controllers and their measured viewports mounted.
        // Only the insets move, so there is no midpoint reset or scroll replay.
        rect()
            .width(Size::fill())
            .height(Size::fill())
            .overflow(Overflow::Clip)
            .child(header)
            .child(
                divider()
                    .position(Position::new_absolute().top(rail_top - 1.))
                    .opacity(header_alpha),
            )
            .child(
                rect()
                    .horizontal()
                    .content(Content::Flex)
                    .width(Size::fill())
                    .height(Size::fill())
                    .padding(Gaps::new(rail_top, 0., layout.padding, layout.padding))
                    .child(rail)
                    .child(
                        rect()
                            .width(Size::flex(1.))
                            .height(Size::fill())
                            .padding(Gaps::new(pane_inset, scrollbar_inset, 0., 0.))
                            .overflow(Overflow::Clip)
                            .child(SettingsTabPane {
                                route,
                                searching,
                                left: pane_left,
                                pane: pane
                                    .height(Size::fill())
                                    .padding(Gaps::new(CONTENT_TOP * popup, right, 8. * amount, 0.))
                                    .into_element(),
                            }),
                    ),
            )
    }
}

#[derive(PartialEq)]
struct SettingsTabPane {
    route: Route,
    searching: bool,
    left: f32,
    pane: Element,
}

impl Component for SettingsTabPane {
    fn render(&self) -> impl IntoElement {
        let motion = crate::motion::use_sidebar_transition(&self.route, 340, |_| {
            if self.searching { 0. } else { -46. }
        });
        crate::ui::sidebar_motion_layer(motion, self.left, 0., self.pane.clone())
    }
}

/// The same height and text size as the inputs on the settings rows
const SEARCH_HEIGHT: f32 = 34.;

fn search_box(search: State<String>) -> impl IntoElement {
    TextInput::new(search)
        .search()
        .clearable()
        .placeholder(t("oneclient.layout.settings.search.placeholder"))
        .width(Size::fill())
        .height(Size::px(SEARCH_HEIGHT))
        .leading(
            Icon::new(IconType::SearchMd)
                .size(16.)
                .color(colors::fg_secondary())
                .into_element(),
        )
}

/// A title hit outranks a keyword or description hit however well those scored
fn settings_score(item: &SearchItem, query: &SearchQuery) -> Option<(u8, MatchScore)> {
    if let Some(score) = query.score(item.title) {
        return Some((2, score));
    }
    if let Some(score) = query.best_score(item.keywords.iter().copied()) {
        return Some((1, score));
    }
    // A loose subsequence across a whole sentence can match "theme" in "the game".
    let description = item.description.to_lowercase();
    if !query
        .as_str()
        .split_whitespace()
        .all(|term| description.contains(term))
    {
        return None;
    }
    query.score(item.description).map(|score| (0, score))
}

fn search_results(query: &SearchQuery, search: State<String>) -> Vec<Element> {
    let mut scored: Vec<(u8, MatchScore, SearchItem)> = search_index()
        .iter()
        .filter_map(|item| settings_score(item, query).map(|(f, s)| (f, s, item.clone())))
        .collect();

    // Shortest title last it is the entry closest to being just the query
    scored.sort_by_key(|(field, score, item)| {
        (
            std::cmp::Reverse(*field),
            std::cmp::Reverse(*score),
            item.title.len(),
        )
    });
    let mut matches: Vec<SearchItem> = scored.into_iter().map(|(_, _, item)| item).collect();
    matches.truncate(SEARCH_RESULTS_MAX);

    if matches.is_empty() {
        return vec![
            rect()
                .width(Size::fill())
                .padding(Gaps::new_symmetric(10., 14.))
                .corner_radius(rounded(12.))
                .background(colors::card())
                .child(
                    label()
                        .text(t("oneclient.layout.settings.search.empty"))
                        .font_size(text_size(12.))
                        .color(colors::fg_secondary()),
                )
                .into_element(),
        ];
    }

    matches
        .into_iter()
        .map(|item| SearchResult { item, search }.into_element())
        .collect()
}

#[derive(PartialEq)]
struct SearchResult {
    item: SearchItem,
    search: State<String>,
}

impl Component for SearchResult {
    fn render(&self) -> impl IntoElement {
        let item = &self.item;
        let id = use_a11y();
        let keyboard = use_focus(id)() == Focus::Keyboard;
        let mut hovered = use_state(|| false);
        let mut search = self.search;
        let route = item.route.clone();
        let setting_id = item.id;
        let title = item.title;
        let desc = item.description;
        rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .min_height(Size::px(64.))
            .padding(Gaps::new_symmetric(14., 16.))
            .corner_radius(rounded(12.))
            .background(colors::card())
            .a11y_id(id)
            .a11y_role(AccessibilityRole::Button)
            .a11y_focusable(true)
            .a11y_alt(title)
            .on_pointer_enter(move |_| hovered.set_if_modified(true))
            .on_pointer_leave(move |_| hovered.set_if_modified(false))
            .maybe(keyboard || hovered(), |row| {
                row.border(crate::ui::border_all_color(
                    1.,
                    if keyboard {
                        colors::fg_primary()
                    } else {
                        colors::component_border_hover()
                    },
                ))
            })
            .cursor(CursorIcon::Pointer)
            .on_press(move |_| {
                crate::view::app::settings::set_pending_setting_focus(
                    setting_id,
                    title,
                    desc,
                    route.clone(),
                );
                search.set(String::new());
                let _ = RouterContext::get().replace(route.clone());
            })
            .child(Icon::new(item.icon))
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(2.)
                    .child(
                        label()
                            .text(title)
                            .font_size(text_size(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        label()
                            .text(desc)
                            .font_size(text_size(11.))
                            .max_lines(2)
                            .color(colors::fg_secondary()),
                    ),
            )
            .child(
                Icon::new(IconType::ChevronRight)
                    .size(18.)
                    .color(colors::fg_secondary()),
            )
    }

    fn render_key(&self) -> DiffKey {
        DiffKey::from(&self.item.id)
    }
}

/// False while the changelog is loading or failed rather than guessing
fn has_unread_changelog() -> bool {
    let settings = use_settings_snapshot().settings;
    let query = use_changelog();

    match latest_changelog_version(&query) {
        Some(latest) => settings.seen_changelog_version.as_deref() != Some(latest.as_str()),
        None => false,
    }
}

/// The height a presentation leaves for the rail's rows, before its fixed parts take their share
fn rail_room(amount: f32, (width, height): (f32, f32)) -> f32 {
    let layout = settings_layout(width, height, amount);
    layout.height - layout.header_height + PAGE_BACK_HEIGHT * amount
        - layout.padding
        - layout.row_height
}

/// `viewport_height` hides a heading until its first row fits, which would pop a whole section in
/// partway through a presentation change. Blend the two resting heights instead.
fn rail_viewport(fixed: f32, sections: &[usize], amount: f32, window: (f32, f32)) -> f32 {
    let resting = |end| {
        let layout = settings_layout(window.0, window.1, end);
        workspace_rail::viewport_height(
            rail_room(end, window) - fixed,
            sections,
            layout.row_height,
            layout.row_gap,
        )
    };
    resting(0.) * (1. - amount) + resting(1.) * amount
}

fn sidebar(
    route: &Route,
    active: SettingsTab,
    changelog_unread: bool,
    layout: WorkspaceLayout,
    search: State<String>,
) -> impl IntoElement {
    let groups = groups();
    let tabs: Vec<_> = groups
        .iter()
        .flat_map(|group| group.tabs.iter().copied())
        .collect();
    let track = glass::use_vertical_pill_track(tabs.len());
    let lens = colors::active_theme().liquid_glass.then_some(track);
    // Search results come from every tab, so none of them is the open one
    let searching = !SearchQuery::new(&search.read()).is_empty();
    let selected = tabs
        .iter()
        .position(|tab| *tab == active)
        .filter(|_| !searching);
    // What the divider and insets around the rows take. It is the same in both presentations, so
    // unlike the measured height it is never a frame behind the motion.
    let mut fixed = use_state(|| None::<f32>);
    let sections: Vec<_> = groups.iter().map(|group| group.tabs.len()).collect();
    let window = *Platform::get().current_window().root_size.read();
    let window = (window.width, window.height);
    let amount = layout.presentation;
    let shown = (*fixed.read()).map(|fixed| rail_viewport(fixed, &sections, amount, window));
    let viewport = shown.map_or_else(Size::fill, Size::px);

    // Scroll the rail to the active row, which can start under the fade or below it
    let rail_scroll = workspace_rail::use_rail_scroll();
    let active_row = groups.iter().enumerate().find_map(|(group, entry)| {
        let index = entry.tabs.iter().position(|tab| *tab == active)?;
        let top = workspace_rail::headed_row_top(
            &sections,
            group,
            index,
            layout.row_height,
            layout.row_gap,
        );
        // The section starts at its heading, one heading above its first row
        let first =
            workspace_rail::headed_row_top(&sections, group, 0, layout.row_height, layout.row_gap);
        Some((first - workspace_rail::heading_height(), top))
    });
    workspace_rail::use_reveal_active(
        &rail_scroll,
        route,
        active_row.map(|(section, top)| (section, top, layout.row_height)),
        shown.unwrap_or(0.),
    );

    let nav = rect()
        .vertical()
        .width(Size::fill())
        .maybe_child(lens.map(|track| track.indicator(selected)))
        .children(groups.into_iter().scan(0, move |index, group| {
            let rows = group.tabs.iter().map(|tab| {
                let route = tab.route();
                let tab_row = workspace_rail::Tab {
                    label: tab.label(),
                    icon: tab.icon(),
                    route,
                    active: !searching && *tab == active,
                    has_dot: *tab == SettingsTab::Changelog && changelog_unread,
                    height: layout.row_height,
                    lens: lens.map(|track| (track, *index)),
                    search: Some(search),
                };
                *index += 1;
                tab_row.into_element()
            });
            Some(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .child(workspace_rail::heading(group.label))
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .spacing(layout.row_gap)
                            .children(rows),
                    )
                    .into_element(),
            )
        }));

    workspace_rail::column(layout)
        // The footer's ghost button carries its own inset, so the rail ends half a gutter lower
        .padding(Gaps::new(0., 0., layout.padding / 2., 0.))
        .map(lens, |el, track| {
            track.events(el, move |index| {
                workspace_rail::clear_search(search);
                workspace_rail::select(&tabs[index].route());
            })
        })
        .child(
            rect()
                .width(Size::fill())
                .height(Size::flex(1.))
                .on_sized(move |event: Event<SizedEventData>| {
                    let taken = rail_room(amount, window) - event.area.height();
                    if fixed.peek().is_none_or(|old| (old - taken).abs() > 1.) {
                        fixed.set(Some(taken));
                    }
                })
                .child(
                    workspace_rail::scroll(lens)
                        .height(viewport)
                        .child(workspace_rail::navigation(layout, &rail_scroll).child(nav)),
                ),
        )
        .child(
            workspace_rail::footer(layout)
                .child(workspace_rail::divider())
                .child(SidebarInfo {
                    height: layout.row_height,
                }),
        )
}

#[derive(PartialEq)]
struct SidebarInfo {
    height: f32,
}

struct HardwareInfo {
    kernel_version: String,
    ram_mb: u64,
    cpu_kind: String,
}

impl HardwareInfo {
    fn detect() -> Self {
        let system = System::new_with_specifics(
            RefreshKind::nothing()
                .with_memory(MemoryRefreshKind::nothing().with_ram())
                .with_cpu(CpuRefreshKind::nothing()),
        );

        let kernel_version = System::kernel_long_version();
        let ram_mb = system.total_memory() / 1024 / 1024;
        let cpu_kind = system
            .cpus()
            .first()
            .map(|cpu| cpu.brand())
            .unwrap_or_default();

        Self {
            kernel_version,
            ram_mb,
            cpu_kind: cpu_kind.to_string(),
        }
    }
}

impl Component for SidebarInfo {
    fn render(&self) -> impl IntoElement {
        let dispatch = use_dispatch();
        let copy_label = t("oneclient.layout.settings.info.copy_tooltip");
        static HARDWARE: OnceLock<HardwareInfo> = OnceLock::new();
        let hardware = HARDWARE.get_or_init(HardwareInfo::detect);
        let items: [Cow<'static, str>; 4] = [
            Cow::Borrowed(oneclient_common::constants::LAUNCHER_LABEL),
            Cow::Borrowed(&hardware.kernel_version),
            Cow::Borrowed(&hardware.cpu_kind),
            Cow::Owned(tf(
                "oneclient.layout.settings.info.ram",
                &[&hardware.ram_mb],
            )),
        ];

        let text = items
            .iter()
            .map(|s| s.as_ref())
            .collect::<Vec<_>>()
            .join("\n");

        let copy_to_clipboard = move |_| {
            if let Err(err) = Clipboard::set(text.clone()) {
                tracing::warn!("clipboard copy failed: {err:?}");
                dispatch
                    .notify(t("oneclient.layout.settings.info.copy_failed.title"))
                    .body(t("oneclient.layout.settings.info.copy_failed.body"))
                    .error()
                    .toast_only()
                    .send();
            } else {
                dispatch
                    .notify(t("oneclient.layout.settings.info.copied.title"))
                    .body(t("oneclient.layout.settings.info.copied.body"))
                    .info()
                    .icon(IconType::ClipboardCheck)
                    .toast_only()
                    .send();
            }
        };

        Button::new()
            .small()
            .ghost()
            .height(Size::px(self.height))
            .width(Size::fill())
            .foreground(crate::view::app::settings::readable_secondary())
            .alt(copy_label)
            .tooltip(copy_label)
            .tooltip_placement(TooltipPlacement::Top)
            .child(
                label()
                    .text(oneclient_common::constants::LAUNCHER_LABEL)
                    .width(Size::flex(1.))
                    .font_size(text_size(11.))
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis),
            )
            .child(Icon::new(IconType::Copy01).size(13.))
            .on_press(copy_to_clipboard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rail_never_pops_a_section_in_while_the_window_morphs() {
        let sections = [6, 2, 2];
        // Every height, since a section only pops in the few pixels around its cutoff
        for h in 600..=1100 {
            let window = (1100., h as f32);
            let shown = |amount: f32| rail_viewport(23., &sections, amount, window);
            let mut previous = shown(0.);
            for tick in 1..=100 {
                let current = shown(tick as f32 / 100.);
                assert!((current - previous).abs() <= 4., "jumps at {tick} for {h}");
                previous = current;
            }
        }
    }

    #[test]
    fn changing_presentation_moves_every_dimension_without_a_handoff() {
        fn dimensions(layout: WorkspaceLayout) -> [f32; 9] {
            [
                layout.width,
                layout.height,
                layout.top,
                layout.padding,
                layout.header_height,
                layout.rail_width,
                layout.row_height,
                layout.pane_width(),
                layout.pane_height(),
            ]
        }
        for (w, h) in [(800., 600.), (1100., 700.), (1536., 816.), (2048., 1104.)] {
            let popup = settings_layout(w, h, 0.);
            let page = settings_layout(w, h, 1.);
            assert_eq!(
                popup.header_height,
                WorkspaceLayout::for_size(w, h, false).header_height
            );
            assert_eq!(
                page.header_height + 1. - PAGE_BACK_HEIGHT,
                PAGE_TOP + SEARCH_HEIGHT + PAGE_TOP
            );
            assert!((page.width - WorkspaceLayout::for_size(w, h, true).width).abs() < 0.01);
            let (start, end) = (dimensions(popup), dimensions(page));
            let mut previous = start;
            for tick in 1..=1000 {
                let current = dimensions(settings_layout(w, h, tick as f32 / 1000.));
                for field in 0..start.len() {
                    let (low, high) = (start[field].min(end[field]), start[field].max(end[field]));
                    assert!((low - 0.01..=high + 0.01).contains(&current[field]));
                    // A thousandth of the motion never moves anything by more than a few pixels
                    assert!(
                        (current[field] - previous[field]).abs() <= 2.,
                        "field {field} jumps at {tick} for {w}x{h}"
                    );
                }
                previous = current;
            }
        }
    }

    #[test]
    fn description_hits_require_literal_terms_but_titles_and_keywords_allow_typos() {
        let item = SearchItem {
            id: "minecraft.wrapper",
            icon: IconType::ParagraphWrap,
            title: "Wrapper command",
            description: "Command to run when launching the game.",
            keywords: &["gamescope"],
            route: Route::SettingsMinecraft {},
        };
        let score = |text| settings_score(&item, &SearchQuery::new(text)).map(|(field, _)| field);
        assert_eq!(score("theme"), None);
        assert_eq!(score("game launching"), Some(0));
        assert_eq!(score("wraper command"), Some(2));
        assert_eq!(score("gamescpe"), Some(1));
    }

    #[test]
    fn search_entries_have_unique_ids_and_known_keys() {
        let mut ids = std::collections::HashSet::new();
        for item in inventory::iter::<SearchItem> {
            assert!(ids.insert(item.id), "duplicate search id {}", item.id);
            for key in [item.title, item.description] {
                assert!(
                    crate::i18n::EN_US.contains_key(key),
                    "{} uses missing key {key}",
                    item.id
                );
            }
        }
        assert!(!ids.is_empty());
    }
}
