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

use super::workspace_dialog::{CONTENT_TOP, WorkspaceLayout, close_button, header_divider};
use super::workspace_rail;
use crate::use_dispatch;

const SEARCH_RESULTS_MAX: usize = 12;
const FULL_PAGE_SCROLL_INSET: f32 = 8.;

pub(crate) fn settings_content_width() -> f32 {
    let layout = WorkspaceLayout::current();
    if layout.fullscreen {
        layout.pane_width()
            - layout.padding
            - FULL_PAGE_SCROLL_INSET
            - crate::components::SCROLLBAR_GUTTER
    } else {
        layout.pane_width()
    }
}

#[derive(Clone)]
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

    fn route(self) -> Option<Route> {
        match self {
            Self::MinecraftSettings => Some(Route::SettingsMinecraft {}),
            Self::Accounts => Some(Route::SettingsAccounts {}),
            Self::LauncherSettings => Some(Route::SettingsLauncher {}),
            Self::Java => Some(Route::SettingsJava {}),
            Self::Storage => Some(Route::SettingsStorage {}),
            Self::Appearance => Some(Route::SettingsAppearance {}),
            Self::Apis => Some(Route::SettingsApis {}),
            Self::Language => Some(Route::SettingsLanguage {}),
            Self::DeveloperOptions => Some(Route::SettingsDeveloper {}),
            Self::Changelog => Some(Route::SettingsChangelog {}),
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

fn route_tab(route: &Route) -> SettingsTab {
    match route {
        Route::SettingsMinecraft {} => SettingsTab::MinecraftSettings,
        Route::SettingsAccounts {} => SettingsTab::Accounts,
        Route::SettingsLauncher {} => SettingsTab::LauncherSettings,
        Route::SettingsJava {} => SettingsTab::Java,
        Route::SettingsStorage {} => SettingsTab::Storage,
        Route::SettingsApis {} => SettingsTab::Apis,
        Route::SettingsLanguage {} => SettingsTab::Language,
        Route::SettingsDeveloper {} => SettingsTab::DeveloperOptions,
        Route::SettingsChangelog {} => SettingsTab::Changelog,
        _ => SettingsTab::Appearance,
    }
}

impl Component for SettingsShell {
    fn render(&self) -> impl IntoElement {
        let route = use_route::<Route>();
        let active = route_tab(&route);
        let layout = WorkspaceLayout::current();

        let changelog_unread = has_unread_changelog();

        let mut search = use_state(String::new);
        let query = SearchQuery::new(&search.read());
        let searching = !query.is_empty();
        if searching {
            crate::view::app::settings::clear_pending_setting_focus();
        }
        let scroll = use_scroll_controller(ScrollConfig::default);
        use_hook(move || {
            crate::view::app::settings::restore_settings_scroll_for_presentation(scroll)
        });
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
        let pane = if layout.fullscreen {
            ScrollArea::new()
        } else {
            crate::view::app::settings::settings_pane()
        }
        .spacing(6.)
        .reset_key(u64::from(searching))
        .scroll_controller(scroll)
        .on_ctx(crate::view::app::settings::provide_settings_scroll_ctx)
        .children(children);

        if layout.fullscreen {
            let search_width = (layout.pane_width() * 0.40).clamp(130., 256.);
            return rect()
                .horizontal()
                .content(Content::Flex)
                .width(Size::fill())
                .height(Size::fill())
                .padding(Gaps::new(
                    8.,
                    layout.padding,
                    layout.padding,
                    layout.padding,
                ))
                .overflow(Overflow::Clip)
                .child(rail)
                .child(
                    rect()
                        .vertical()
                        .content(Content::Flex)
                        .width(Size::flex(1.))
                        .height(Size::fill())
                        .spacing(18.)
                        .child(
                            rect()
                                .horizontal()
                                .content(Content::Flex)
                                .cross_align(Alignment::Center)
                                .width(Size::fill())
                                .padding(Gaps::new(0., 0., 0., pane_left))
                                .spacing(12.)
                                .child(
                                    label()
                                        .text(title)
                                        .width(Size::flex(1.))
                                        .font_size(text_size(30.))
                                        .font_weight(FontWeight::SEMI_BOLD)
                                        .max_lines(1)
                                        .text_overflow(TextOverflow::Ellipsis)
                                        .color(colors::fg_primary()),
                                )
                                .child(
                                    rect()
                                        .width(Size::px(search_width))
                                        .child(search_box(search)),
                                ),
                        )
                        .child(
                            rect()
                                .width(Size::fill())
                                .height(Size::flex(1.))
                                .overflow(Overflow::Clip)
                                .child(SettingsTabPane {
                                    route,
                                    searching,
                                    left: pane_left,
                                    pane: pane
                                        .height(Size::fill())
                                        .scrollbar_gutter(true)
                                        .padding(Gaps::new(0., FULL_PAGE_SCROLL_INSET, 8., 0.))
                                        .into_element(),
                                }),
                        ),
                );
        }

        rect()
            .vertical()
            .content(Content::Flex)
            .width(Size::fill())
            .height(Size::fill())
            .overflow(Overflow::Clip)
            .child(
                layout
                    .header()
                    .spacing(workspace_rail::rail_gap(layout) + pane_left)
                    .child(
                        rect()
                            .width(Size::px(layout.rail_width))
                            .child(search_box(search)),
                    )
                    .child(
                        label()
                            .text(title)
                            .font_size(text_size(18.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::flex(1.))
                            .color(colors::fg_primary()),
                    )
                    .child(close_button()),
            )
            .child(header_divider())
            .child(
                rect()
                    .horizontal()
                    .content(Content::Flex)
                    .width(Size::fill())
                    .height(Size::flex(1.))
                    .padding(Gaps::new(0., 0., layout.padding, layout.padding))
                    .child(rail)
                    .child(
                        rect()
                            .width(Size::flex(1.))
                            .height(Size::fill())
                            .padding(Gaps::new(0., 0., layout.padding, 0.))
                            .overflow(Overflow::Clip)
                            .child(SettingsTabPane {
                                route,
                                searching,
                                left: pane_left,
                                pane: pane
                                    .height(Size::fill())
                                    .padding(Gaps::new(CONTENT_TOP, layout.padding, 0., 0.))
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
    query.score(item.description).map(|score| (0, score))
}

fn search_results(query: &SearchQuery, mut search: State<String>) -> Vec<Element> {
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

    let mut out = Vec::with_capacity(matches.len());

    for item in matches {
        let route = item.route.clone();
        let focus = item.clone();
        let title = item.title;
        let desc = item.description;
        out.push(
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
                .cursor(CursorIcon::Pointer)
                .on_press(move |_| {
                    crate::view::app::settings::set_pending_setting_focus(
                        focus.id,
                        focus.title,
                        focus.description,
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
                .into_element(),
        );
    }
    out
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
    let selected = tabs.iter().position(|tab| *tab == active);
    let mut available = use_state(|| 0f32);
    let sections: Vec<_> = groups.iter().map(|group| group.tabs.len()).collect();
    let measured = *available.read();
    let shown = (measured > 0.).then(|| {
        workspace_rail::viewport_height(measured, &sections, layout.row_height, layout.row_gap)
    });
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
            let rows = group.tabs.iter().filter_map(|tab| {
                let route = tab.route()?;
                let tab_row = workspace_rail::Tab {
                    label: tab.label(),
                    icon: tab.icon(),
                    route,
                    active: *tab == active,
                    has_dot: *tab == SettingsTab::Changelog && changelog_unread,
                    height: layout.row_height,
                    lens: lens.map(|track| (track, *index)),
                    search: Some(search),
                };
                *index += 1;
                Some(tab_row.into_element())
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
                if Some(index) != selected
                    && let Some(route) = tabs[index].route()
                {
                    workspace_rail::select(&route);
                }
            })
        })
        .child(
            rect()
                .width(Size::fill())
                .height(Size::flex(1.))
                .on_sized(move |event: Event<SizedEventData>| {
                    let height = event.area.height();
                    if (*available.peek() - height).abs() > 0.5 {
                        available.set(height);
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
