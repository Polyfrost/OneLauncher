use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_common::domain::GameLoader;
use oneclient_common::parse_mc_version;
use oneclient_common::search::normalize_query;
use oneclient_content::packages::types::{ProjectSummary, SearchSide, SearchSort};
use oneclient_content::packages::{ContentType, ProviderId};
use oneclient_core::VersionMetadata;
use oneclient_core::clusters::Cluster;
use oneclient_core::settings::ViewLayout;

use crate::components::{
    Dropdown, Icon, IconType, Pagination, ScrollArea, Segment, SegmentedControl, TabBar, TabItem,
    TextInput,
};
use crate::hooks::{
    BROWSE_PAGE_SIZE, BrowserUiState, category_list, content_type_for_slug, pick_version_metadata,
    query_error, query_is_busy, search_items, search_pending, search_total, settled_or_loading,
    use_browser_compat, use_browser_state_store, use_browser_type, use_clusters, use_debounced,
    use_package_categories, use_package_search, use_versions, use_view_state, versions_metadata,
};
use crate::hooks::{SearchOverride, use_cluster};
use crate::i18n::{t, tf};
use crate::layout::{ClusterShell, replace_route};
use crate::routes::Route;
use crate::theme::{colors, text_size};
use crate::ui::{Edge, edge_line, grid_columns_for_width};
use crate::view::app::cluster::{state_panel, supports_datapacks};
use crate::view::app::clusters::ClusterPickerButton;

use super::install_target::BrowseInstallPicker;
use super::{
    EnableButton, EnableVariant, InstallSource, Installed, ListStatus, ModpackVersionPrompt,
    Thumbnail, WorldInstallPrompt, control_radius, install_pick, installed_map, load_failed,
    minecraft_choices, ownership_ready, preferred_version, settled_page, use_ownership_queries,
    uses_loader, versions_request,
};
use crate::utils::abbreviate_number;

mod cards;
mod instance;
mod override_modal;
mod sidebar;
mod toolbar;
use toolbar::{CONTROL_GAP, CONTROL_H, GROUP_GAP, TARGET_W, Toolbar, Trailing, track_width};
mod skeletons;
use cards::{grid_row, list_row, ownership_banner};
use override_modal::OverrideButton;
pub(super) use override_modal::summary as override_summary;
use sidebar::CategorySidebar;
use skeletons::{SkeletonListRow, skeleton_grid_row};

const SCROLLBAR_GUTTER: f32 = 18.;
const CATEGORY_SIDEBAR_W: f32 = 196.;
const CARD_H: f32 = 168.;
/// Padding inside a card, and the size of its icon
const CARD_PAD: f32 = 14.;
const CARD_ICON: f32 = 48.;
const MAX_CARD_W: f32 = 300.;
const LIST_ROW_H: f32 = 78.;
const GRID_SPACING: f32 = 12.;
const LIST_SPACING: f32 = 8.;
const SEARCH_DEBOUNCE_MS: u64 = 250;
/// Results column narrower than this drops secondary text and tightens the toolbar
const COMPACT_RESULTS_W: f32 = 620.;
/// Breathing room under the last row, the lists run to the window edge instead of stopping at a dead band
const SCROLL_END_INSET: f32 = 20.;
/// Below this the toolbar has no room for the result count beside three filters
const SUMMARY_RESULTS_W: f32 = 720.;
const PAGER_BOTTOM_INSET: f32 = 10.;

/// A picker trigger around its label: padding, the chevron and its gap, and a hair of slack
const PICKER_CHROME_W: f32 = 12. + 6. + 14. + 12. + 2.;
/// The sort trigger's leading icon and its gap
const SORT_ICON_W: f32 = 13. + 6.;

/// A picker as wide as its label once measured, `fallback` until then
fn picker_width(measured: f32, chrome: f32, fallback: f32) -> f32 {
    if measured > 0. {
        (measured + chrome).ceil()
    } else {
        fallback
    }
}

/// Measures the widest option at the trigger's own type size
fn label_probe(
    labels: impl IntoIterator<Item = &'static str>,
    mut widths: State<[f32; 3]>,
    slot: usize,
) -> Element {
    rect()
        .vertical()
        .position(Position::new_absolute().left(0.).top(0.))
        .opacity(0.)
        .interactive(false)
        .a11y_builder(|node| node.set_hidden())
        .on_sized(move |event: Event<SizedEventData>| {
            let w = event.data().area.width();
            if (w - widths.peek()[slot]).abs() > 0.5 {
                widths.write()[slot] = w;
            }
        })
        .children(
            labels
                .into_iter()
                .map(|text| label().text(text).max_lines(1).font_size(text_size(13.))),
        )
        .into_element()
}

/// Every input that changes which results come back, so a change scrolls the list to the top
/// even when the page number stays the same
fn scroll_key(search: &SearchKey, grid: bool) -> u64 {
    let mut hasher = DefaultHasher::new();
    (search, grid).hash(&mut hasher);
    hasher.finish()
}

/// Each provider names its categories differently, so a switch parks the picks under the provider
/// they belong to and brings back the new provider's own
fn swap_provider_categories(
    parked: &mut HashMap<ProviderId, Vec<String>>,
    from: ProviderId,
    to: ProviderId,
    current: Vec<String>,
) -> Vec<String> {
    parked.insert(from, current);
    parked.remove(&to).unwrap_or_default()
}

/// Only names the provider offers reach the search; until its list arrives the picks stand. If the
/// list never does, they don't, as nothing shows them
fn known_categories(selected: &[String], offered: &[String], loading: bool) -> Vec<String> {
    if loading && offered.is_empty() {
        return selected.to_vec();
    }
    selected
        .iter()
        .filter(|c| offered.contains(c))
        .cloned()
        .collect()
}

fn sorts() -> [(SearchSort, &'static str); 4] {
    [
        (
            SearchSort::Relevance,
            t("oneclient.browser.index.sort.relevance"),
        ),
        (
            SearchSort::Downloads,
            t("oneclient.browser.index.sort.downloads"),
        ),
        (SearchSort::Newest, t("oneclient.browser.index.sort.newest")),
        (
            SearchSort::Updated,
            t("oneclient.browser.index.sort.updated"),
        ),
    ]
}

fn loaders() -> [(Option<GameLoader>, &'static str); 4] {
    [
        (None, t("oneclient.browser.index.loader.any")),
        (Some(GameLoader::Fabric), "Fabric"),
        (Some(GameLoader::Forge), "Forge"),
        (Some(GameLoader::NeoForge), "NeoForge"),
    ]
}

fn sides() -> [(Option<SearchSide>, &'static str); 4] {
    [
        (None, t("oneclient.browser.index.side.any")),
        (
            Some(SearchSide::Client),
            t("oneclient.browser.index.side.client"),
        ),
        (
            Some(SearchSide::Server),
            t("oneclient.browser.index.side.server"),
        ),
        (
            Some(SearchSide::Both),
            t("oneclient.browser.index.side.both"),
        ),
    ]
}

fn browse_types() -> [(&'static str, &'static str); 5] {
    [
        ("mod", t("oneclient.browser.index.type.mods")),
        ("texture", t("oneclient.browser.index.type.textures")),
        ("shader", t("oneclient.browser.index.type.shaders")),
        ("datapack", t("oneclient.browser.index.type.datapacks")),
        ("modpack", t("oneclient.browser.index.type.modpacks")),
    ]
}

const DATAPACK_SLUG: &str = "datapack";
const TEXTURE_SLUG: &str = "texture";
const LOADER_SLUGS: [&str; 2] = ["mod", "shader"];

pub(crate) fn browsable_type(package_type: &str, cluster: &Cluster) -> String {
    if cluster.lacks_mod_loader() {
        let unsupported = LOADER_SLUGS.contains(&package_type)
            || (package_type == DATAPACK_SLUG && !supports_datapacks(&cluster.mc_version));
        return if unsupported {
            TEXTURE_SLUG
        } else {
            package_type
        }
        .to_string();
    }
    if package_type == DATAPACK_SLUG && !supports_datapacks(&cluster.mc_version) {
        browse_types()[0].0.to_string()
    } else {
        package_type.to_string()
    }
}

fn type_title(package_type: &str) -> &'static str {
    browse_types()
        .iter()
        .find(|(slug, _)| *slug == package_type)
        .map_or(t("oneclient.browser.index.type.mods"), |(_, title)| *title)
}

pub(super) fn state_key(cluster_id: i64, package_type: &str, pick_cluster: bool) -> String {
    if pick_cluster && content_type_for_slug(package_type) == ContentType::Modpack {
        package_type.to_string()
    } else {
        format!("{cluster_id}:{package_type}")
    }
}

pub(crate) fn encode_package_id(provider: ProviderId, id: &str) -> String {
    format!("{}:{}", provider as u8, id)
}

#[derive(PartialEq)]
pub struct Browser {
    pub cluster_id: i64,
    pub package_type: String,
    /// Entered from the navbar so the cluster to install into is picked here
    pub pick_cluster: bool,
    pub in_instance: bool,
}

impl Component for Browser {
    fn render(&self) -> impl IntoElement {
        let mut last_type = use_browser_type();
        let in_instance = self.in_instance;
        use_side_effect_with_deps(
            &(self.package_type.clone(), in_instance),
            move |(package_type, in_instance)| {
                if !in_instance {
                    last_type.set_if_modified(package_type.clone());
                }
            },
        );

        let redirect = use_cluster(self.cluster_id)
            .filter(Cluster::lacks_mod_loader)
            .map(|c| browsable_type(&self.package_type, &c))
            .filter(|package_type| *package_type != self.package_type)
            .map(|package_type| Route::Browser {
                cluster_id: self.cluster_id,
                package_type,
                pick_cluster: self.pick_cluster,
                in_instance,
            });
        use_side_effect_with_deps(&redirect, move |redirect: &Option<Route>| {
            if let Some(route) = redirect.clone() {
                replace_route(route);
            }
        });

        BrowserBody {
            cluster_id: self.cluster_id,
            package_type: self.package_type.clone(),
            pick_cluster: self.pick_cluster,
            in_instance,
            key: DiffKey::None,
        }
        .key((
            self.cluster_id,
            self.package_type.as_str(),
            self.pick_cluster,
            in_instance,
        ))
    }
}

#[derive(Clone, PartialEq, Hash)]
struct SearchKey {
    filters: String,
    text: String,
    page: usize,
}

impl SearchKey {
    fn keeps(&self, shown: &Self) -> bool {
        shown.filters == self.filters && (shown.text != self.text || shown.page == self.page)
    }
}

#[derive(PartialEq)]
struct BrowserBody {
    cluster_id: i64,
    package_type: String,
    pick_cluster: bool,
    in_instance: bool,
    key: DiffKey,
}

impl KeyExt for BrowserBody {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for BrowserBody {
    fn render(&self) -> impl IntoElement {
        let install_target = use_state(|| None::<BrowseInstallPicker>);
        use_provide_context(|| install_target);
        let cluster_id = self.cluster_id;
        let package_type = self.package_type.clone();
        let content_type = content_type_for_slug(&package_type);
        let cluster_modpacks = content_type == ContentType::Modpack && !self.pick_cluster;

        let store = use_browser_state_store();
        let state_key = state_key(cluster_id, &package_type, self.pick_cluster);
        let saved = store.peek().get(&state_key).cloned().unwrap_or_default();

        let query = use_state(|| saved.query.clone());
        let mut provider = use_state(|| saved.provider);
        let view_mode = use_view_state(&format!("browser.{package_type}")).layout;
        let compatible_only = use_browser_compat();
        let selected_categories = use_state(|| saved.categories.clone());
        let mut parked_categories = use_state(|| saved.parked_categories.clone());
        let mut categories_provider = use_state(|| saved.provider);
        let sort = use_state(|| saved.sort);
        let loader = use_state(|| saved.loader);
        let side = use_state(|| saved.side);
        let search_override = use_state(|| saved.search_override.clone());
        let page = use_state(|| saved.page);

        // Debounce the search query so typing doesn't fire a request per keystroke
        let debounced_query = use_debounced(
            query.read().clone(),
            Duration::from_millis(SEARCH_DEBOUNCE_MS),
        );

        let cluster = use_cluster(cluster_id);
        let compat = *compatible_only.read();

        let targets_cluster = content_type != ContentType::Modpack;
        let overridden = search_override.read().clone().filter(|_| !cluster_modpacks);
        let compat_cluster = cluster
            .as_ref()
            .filter(|_| compat && (targets_cluster || cluster_modpacks) && overridden.is_none());
        let game_versions = match &overridden {
            Some(o) => o.version.clone().into_iter().collect(),
            None => compat_cluster
                .map(|c| vec![c.mc_version.clone()])
                .unwrap_or_default(),
        };
        let loader_fixed = overridden.is_some()
            || compat_cluster.is_some_and(|c| {
                content_type == ContentType::Mod || (cluster_modpacks && c.mc_loader.is_modded())
            });
        let loader_filterable = uses_loader(content_type) && !loader_fixed;
        let picked_loader = (*loader.read()).filter(|_| loader_filterable);
        let loaders = match (&overridden, compat_cluster) {
            (Some(o), _) => o
                .loader
                .filter(|_| uses_loader(content_type))
                .into_iter()
                .collect(),
            (None, Some(c)) if loader_fixed => vec![c.mc_loader],
            _ => picked_loader.into_iter().collect(),
        };
        let curseforge_blocked = loader_fixed && loaders.contains(&GameLoader::Ornithe);
        if curseforge_blocked && *provider.peek() == ProviderId::CurseForge {
            provider.set(ProviderId::Modrinth);
        }
        let provider_id = *provider.read();
        let categories_from = *categories_provider.peek();
        if categories_from != provider_id {
            let mut selected = selected_categories;
            let current = selected.peek().clone();
            let restored = swap_provider_categories(
                &mut parked_categories.write(),
                categories_from,
                provider_id,
                current,
            );
            categories_provider.set(provider_id);
            selected.set(restored);
        }
        {
            let mut store = store;
            let key = state_key.clone();
            use_side_effect(move || {
                let snapshot = BrowserUiState {
                    query: query.read().clone(),
                    provider: *categories_provider.read(),
                    categories: selected_categories.read().clone(),
                    parked_categories: parked_categories.read().clone(),
                    sort: *sort.read(),
                    loader: *loader.read(),
                    side: *side.read(),
                    search_override: search_override.read().clone(),
                    page: *page.read(),
                };
                store.write().insert(key.clone(), snapshot);
            });
        }
        let categories_query = use_package_categories(provider_id, content_type);
        let all_categories = category_list(&categories_query);
        // Hold the column while the list loads, give its space to the results if it never arrives
        let categories_loading = query_is_busy(&categories_query);
        let category_column = !all_categories.is_empty() || categories_loading;
        let cats = known_categories(
            &selected_categories.read(),
            &all_categories,
            categories_loading,
        );
        let side_filterable =
            content_type == ContentType::Mod && provider_id == ProviderId::Modrinth;
        let picked_side = (*side.read()).filter(|_| side_filterable);

        let mut page_state = page;
        // Normalised like the search key so a query differing only by a space does not reset the page
        let sort_by = *sort.read();
        let text = normalize_query(&debounced_query.read()).to_lowercase();
        let filters = format!(
            "{provider_id:?}|{compat}|{}|{sort_by:?}|{picked_loader:?}|{picked_side:?}|{overridden:?}",
            cats.join(",")
        );
        let signature = format!("{text}|{filters}");
        let mut last_signature = use_state(|| signature.clone());
        if *last_signature.peek() != signature {
            last_signature.set(signature);
            if *page_state.peek() != 0 {
                page_state.set(0);
            }
        }

        let filters = format!("{filters}|{game_versions:?}|{loaders:?}");
        let search = use_package_search(
            provider_id,
            content_type,
            debounced_query.read().clone(),
            game_versions,
            loaders,
            cats.clone(),
            sort_by,
            picked_side,
            *page.read(),
        );

        let (
            Ownership {
                ready: ownership_ready,
                failed: ownership_failed,
                installed,
            },
            retry_ownership,
        ) = use_ownership(cluster_id, content_type);

        let mut packages = Rc::new(search_items(&search));
        let total = search_total(&search);
        let pending = search_pending(&search);
        let failed = query_error(&search).is_some();
        let status = ListStatus::of(!packages.is_empty(), pending, failed);
        let retry = move |()| search.invalidate();
        let settled = !query_is_busy(&search) && !failed && search.read().state().ok().is_some();
        let clamped = settled_page(*page_state.peek(), total, BROWSE_PAGE_SIZE, settled);
        if *page_state.peek() != clamped {
            page_state.set(clamped);
        }
        let current_page = *page.read();
        let mode = *view_mode.read();
        let mut search_key = SearchKey {
            filters,
            text,
            page: current_page,
        };
        let mut shown = use_state(|| None::<(SearchKey, Rc<Vec<ProjectSummary>>)>);
        if pending {
            if let Some((key, items)) = &*shown.peek()
                && search_key.keeps(key)
            {
                search_key = key.clone();
                packages = items.clone();
            }
        } else {
            shown.set((!packages.is_empty()).then(|| (search_key.clone(), packages.clone())));
        }
        let results_key = scroll_key(&search_key, mode == ViewLayout::Grid);

        // Run the reveal only when there are real rows. Keep loading placeholders and
        // the toolbar steady, and leave wheel scrolling to the virtual list.
        let results_slide =
            crate::motion::use_menu_slide(&(results_key, packages.is_empty()), |_, &(_, empty)| {
                if empty { 0. } else { 12. }
            });

        // A page switch reports no total until it settles holding the last count keeps the pager in place
        let live_pages = (total > 0).then(|| total.div_ceil(BROWSE_PAGE_SIZE).max(1));
        let mut settled_pages = use_state(|| live_pages);
        if !pending {
            settled_pages.set_if_modified(live_pages);
        }
        let pages = if pending {
            *settled_pages.read()
        } else {
            live_pages
        };

        let target = cluster
            .as_ref()
            .filter(|_| targets_cluster || cluster_modpacks)
            .map(|c| {
                let verb = if cluster_modpacks {
                    t("oneclient.browser.index.target.adding")
                } else {
                    t("oneclient.browser.index.target.installing")
                };
                (verb, c.name.clone())
            });
        let override_button = {
            (!cluster_modpacks).then(|| OverrideButton {
                content_type,
                search_override,
                picked_loader,
                cluster: cluster
                    .as_ref()
                    .filter(|_| targets_cluster)
                    .map(|c| (c.mc_loader, c.mc_version.clone())),
            })
        };

        // Inside the instance pop-up: the pop-up's rail, toolbar and rows, always as a list
        if self.in_instance {
            let view = instance::InstanceBrowse {
                cluster_id,
                package_type,
                override_button,
                provider,
                curseforge_blocked,
                query,
                categories: all_categories,
                selected_categories,
                sort,
                loader: loader_filterable.then_some(loader),
                side: side_filterable.then_some(side),
                side_slot: content_type == ContentType::Mod,
                packages,
                installed,
                ownership_ready,
                add_to_cluster: cluster_modpacks,
                search_override: overridden,
                pending,
                failed: status == ListStatus::Failed,
                on_retry: retry.into(),
                scroll_key: results_key,
                results_slide,
                total,
                page,
                pages,
            }
            .render();
            let padding = ClusterShell::workspace_padding();
            return rect()
                .vertical()
                .content(Content::Flex)
                .width(Size::fill())
                .height(Size::fill())
                .maybe_child(ownership_failed.then(|| {
                    rect()
                        .width(Size::fill())
                        .padding(Gaps::new(padding, padding, 0., padding))
                        .child(ownership_banner(retry_ownership))
                }))
                .child(
                    rect()
                        .width(Size::fill())
                        .height(Size::flex(1.))
                        .child(view),
                )
                .into_element();
        }

        let mut grid_width = use_state(|| 0f32);

        let label_widths = use_state(|| [0f32; 3]);
        let cols = grid_columns_for_width(
            (*grid_width.read() - SCROLLBAR_GUTTER).max(0.),
            MAX_CARD_W,
            GRID_SPACING,
        );

        let results_width = *grid_width.read();
        let compact = results_width > 0. && results_width < COMPACT_RESULTS_W;
        let end_inset = if (packages.is_empty() && !pending) || pages.is_some() {
            0.
        } else {
            SCROLL_END_INSET
        };

        let fade_surface = colors::page();
        let sa = ScrollArea::new()
            .height(Size::fill())
            .bottom_fade(fade_surface)
            .primary_list(crate::components::PrimaryList::Browse)
            .reset_key(results_key)
            .padding(Gaps::new(0., SCROLLBAR_GUTTER, end_inset, 0.));

        let pkg = package_type.clone();
        let ovr = overridden.clone().or_else(|| {
            picked_loader
                .filter(|_| content_type == ContentType::Modpack)
                .map(|loader| SearchOverride {
                    loader: Some(loader),
                    version: None,
                })
        });
        let results = if !packages.is_empty() {
            match mode {
                ViewLayout::Grid => {
                    let rows = packages.len().div_ceil(cols);

                    sa.lazy(rows, CARD_H, GRID_SPACING, move |i| {
                        grid_row(
                            packages[i * cols..((i + 1) * cols).min(packages.len())].to_vec(),
                            cluster_id,
                            &pkg,
                            &installed,
                            ownership_ready,
                            cols,
                            cluster_modpacks,
                            ovr.clone(),
                        )
                        .into_element()
                    })
                }
                ViewLayout::List => sa.lazy(packages.len(), LIST_ROW_H, LIST_SPACING, move |i| {
                    list_row(
                        packages[i].clone(),
                        cluster_id,
                        &pkg,
                        &installed,
                        ownership_ready,
                        cluster_modpacks,
                        ovr.clone(),
                        compact,
                    )
                    .into_element()
                }),
            }
            .into_element()
        } else if pending {
            match mode {
                ViewLayout::Grid => {
                    let rows = BROWSE_PAGE_SIZE.div_ceil(cols);
                    sa.lazy(rows, CARD_H, GRID_SPACING, move |_| {
                        skeleton_grid_row(cols).into_element()
                    })
                }
                ViewLayout::List => sa.lazy(BROWSE_PAGE_SIZE, LIST_ROW_H, LIST_SPACING, |_| {
                    SkeletonListRow.into_element()
                }),
            }
            .into_element()
        } else {
            let message = if status == ListStatus::Failed {
                state_panel(
                    rect().child(load_failed(t("oneclient.browser.index.load_failed"), retry)),
                )
            } else {
                instance::empty_panel()
            };
            rect()
                .width(Size::fill())
                .height(Size::fill())
                .padding(Gaps::new(0., SCROLLBAR_GUTTER, SCROLL_END_INSET, 0.))
                .child(message)
                .into_element()
        };

        let gutter = crate::layout::use_page_gutter();
        // The filters take the whole row on a narrow window, so the count joins the page buttons
        let summary_in_toolbar = results_width <= 0. || results_width >= SUMMARY_RESULTS_W;
        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .overflow(Overflow::Clip)
            .padding(Gaps::new(crate::layout::PAGE_TOP_GAP, gutter, 0., gutter))
            // A small window needs the height for results
            .spacing(if summary_in_toolbar { 18. } else { 11. })
            .child(header(
                &package_type,
                Toolbar {
                    placeholder: t("oneclient.browser.index.search").to_string(),
                    override_button,
                    provider,
                    curseforge_blocked,
                    query,
                    trailing: Trailing::Target(if self.pick_cluster {
                        Some(
                            ClusterPicker {
                                cluster_id,
                                package_type: package_type.clone(),
                                disabled: !targets_cluster,
                            }
                            .into_element(),
                        )
                    } else {
                        target.map(|(verb, name)| target_pill(verb, &name).into_element())
                    }),
                },
            ))
            .child(TypePicker {
                cluster_id,
                package_type: package_type.clone(),
                pick_cluster: self.pick_cluster,
            })
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .spacing(12.)
                    .maybe_child(category_column.then(|| {
                        rect()
                            .vertical()
                            .width(Size::px(CATEGORY_SIDEBAR_W))
                            .height(Size::fill())
                            .child(CategorySidebar {
                                categories: all_categories,
                                selected: selected_categories,
                                fade_surface,
                            })
                    }))
                    .child(
                        rect()
                            .vertical()
                            .content(Content::Flex)
                            .width(Size::flex(1.0))
                            .height(Size::fill())
                            .spacing(12.)
                            .child(results_toolbar(
                                sort,
                                loader_filterable.then_some(loader),
                                side_filterable.then_some(side),
                                view_mode,
                                results_width,
                                label_widths,
                                pages
                                    .filter(|_| !pending && summary_in_toolbar)
                                    .map(|pages| {
                                        instance::result_summary(total, current_page, pages)
                                    }),
                            ))
                            .maybe_child(ownership_failed.then(|| {
                                rect()
                                    .width(Size::fill())
                                    .padding(Gaps::new(0., SCROLLBAR_GUTTER, 0., 0.))
                                    .child(ownership_banner(retry_ownership))
                            }))
                            .child(
                                rect()
                                    .width(Size::fill())
                                    .height(Size::flex(1.0))
                                    .cross_align(Alignment::Center)
                                    .overflow(Overflow::Clip)
                                    .child(crate::ui::entrance_motion_layer(
                                        0.,
                                        results_slide,
                                        1.,
                                        results,
                                    ))
                                    .on_sized(move |event: Event<SizedEventData>| {
                                        let w = event.data().area.width();
                                        if (w - *grid_width.peek()).abs() > 0.5 {
                                            *grid_width.write() = w;
                                        }
                                    }),
                            )
                            .maybe_child(pages.map(|pages| {
                                rect()
                                    .width(Size::fill())
                                    .padding(Gaps::new(
                                        0.,
                                        SCROLLBAR_GUTTER,
                                        PAGER_BOTTOM_INSET,
                                        0.,
                                    ))
                                    .child(instance::pager(
                                        page,
                                        pages,
                                        total,
                                        pending,
                                        results_width - SCROLLBAR_GUTTER,
                                        !summary_in_toolbar,
                                    ))
                            })),
                    ),
            )
            .maybe_child(install_target.read().clone())
            .into_element()
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

/// What the instance already has
#[derive(Clone, PartialEq)]
struct Ownership {
    ready: bool,
    failed: bool,
    installed: Rc<HashMap<(ProviderId, String), Installed>>,
}

/// Memoized so the installed map is rebuilt only when a query changes: the page renders on every
/// frame of the results slide. The handler refetches whichever of the queries failed
fn use_ownership(cluster_id: i64, content_type: ContentType) -> (Ownership, EventHandler<()>) {
    let queries = use_ownership_queries(cluster_id, content_type);

    let ownership = use_memo(move || {
        let tracked = !matches!(content_type, ContentType::DataPack | ContentType::Modpack);
        let required = tracked && cluster_id != 0;
        let failed = required && queries.error().is_some();
        let linked = settled_or_loading(&queries.content);
        let bundled = settled_or_loading(&queries.bundles);
        let overridden = settled_or_loading(&queries.overrides);
        // A retry in flight reports no error and holds nothing yet, so it must not read as ready
        let missing = linked.is_none() || bundled.is_none() || overridden.is_none();
        let installed = if tracked {
            installed_map(
                linked.unwrap_or_default(),
                &bundled.unwrap_or_default(),
                &overridden.unwrap_or_default(),
            )
        } else {
            HashMap::new()
        };
        Ownership {
            ready: ownership_ready(required, missing, failed),
            failed,
            installed: Rc::new(installed),
        }
    });

    let retry = EventHandler::new(move |()| queries.retry());

    let current = ownership.read().clone();
    (current, retry)
}

fn header(package_type: &str, toolbar: Toolbar) -> impl IntoElement {
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(GROUP_GAP)
        .child(
            label()
                .text(tf(
                    "oneclient.browser.index.title",
                    &[&type_title(package_type)],
                ))
                .width(Size::fill())
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .font_size(text_size(32.))
                .font_weight(FontWeight::BOLD)
                .color(colors::fg_primary()),
        )
        .child(toolbar.render_row())
}

/// Reads like the cluster dropdown next to it so a fixed target doesn't look like a missing control
fn target_pill(verb: &'static str, name: &str) -> impl IntoElement {
    rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .width(Size::px(TARGET_W))
        .content(Content::Flex)
        .height(Size::px(CONTROL_H))
        .spacing(6.)
        .padding(Gaps::new_symmetric(0., 10.))
        .corner_radius(control_radius(CONTROL_H, 6.))
        .background(colors::ghost_overlay())
        .child(
            label()
                .text(verb)
                .font_size(text_size(12.))
                .color(colors::fg_secondary()),
        )
        .child(
            label()
                .text(name.to_string())
                .width(Size::flex(1.))
                .text_overflow(TextOverflow::Ellipsis)
                .font_size(text_size(12.))
                .max_lines(1)
                .color(colors::fg_primary()),
        )
}

#[allow(clippy::too_many_arguments)]
fn results_toolbar(
    sort: State<SearchSort>,
    loader: Option<State<Option<GameLoader>>>,
    side: Option<State<Option<SearchSide>>>,
    view_mode: State<ViewLayout>,
    width: f32,
    label_widths: State<[f32; 3]>,
    summary: Option<String>,
) -> impl IntoElement {
    let compact = width > 0. && width < COMPACT_RESULTS_W;
    let filter_w = if compact { 108. } else { 132. };
    let [side_label_w, loader_label_w, sort_label_w] = *label_widths.read();
    let side_w = picker_width(side_label_w, PICKER_CHROME_W, filter_w);
    let loader_w = picker_width(loader_label_w, PICKER_CHROME_W, filter_w);
    let sort_w = picker_width(sort_label_w, PICKER_CHROME_W + SORT_ICON_W, 132.);

    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(CONTROL_H))
        // Ends where the cards do
        .padding(Gaps::new(0., SCROLLBAR_GUTTER, 0., 0.))
        .cross_align(Alignment::Center)
        .spacing(CONTROL_GAP)
        .content(Content::Flex)
        // Probed across the whole toolbar's width so a label is never measured squeezed
        .maybe_child(side.map(|_| label_probe(sides().map(|(_, text)| text), label_widths, 0)))
        .maybe_child(loader.map(|_| label_probe(loaders().map(|(_, text)| text), label_widths, 1)))
        .child(label_probe(sorts().map(|(_, text)| text), label_widths, 2))
        // What was found on the left, how it's shown on the right
        .child(
            rect()
                .width(Size::flex(1.))
                .overflow(Overflow::Clip)
                .maybe_child(summary.map(|summary| {
                    label()
                        .text(summary)
                        .width(Size::fill())
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis)
                        .font_size(text_size(12.))
                        .color(colors::fg_secondary())
                })),
        )
        .maybe_child(loader.map(|loader| LoaderPicker {
            loader,
            width: loader_w,
            height: CONTROL_H,
        }))
        .child(SortPicker {
            sort,
            width: sort_w,
            height: CONTROL_H,
        })
        .maybe_child(side.map(|side| SidePicker {
            side,
            width: side_w,
            height: CONTROL_H,
        }))
        .child(
            SegmentedControl::new(view_mode)
                .static_indicator()
                .height(CONTROL_H)
                .equal_width(30.)
                .icon_size(15.)
                .segment(
                    Segment::new(ViewLayout::List)
                        .icon(IconType::ParagraphWrap)
                        .tooltip(t("oneclient.clusters.page.layout.list")),
                )
                .segment(
                    Segment::new(ViewLayout::Grid)
                        .icon(IconType::DotsGrid)
                        .tooltip(t("oneclient.clusters.page.layout.grid")),
                ),
        )
}

fn side_label(current: Option<SearchSide>) -> &'static str {
    sides()
        .iter()
        .find(|(s, _)| *s == current)
        .map_or(t("oneclient.browser.index.side.any"), |(_, l)| *l)
}

fn loader_label(current: Option<GameLoader>) -> &'static str {
    loaders()
        .iter()
        .find(|(l, _)| *l == current)
        .map_or(t("oneclient.browser.index.loader.any"), |(_, l)| *l)
}

fn sort_label(current: SearchSort) -> &'static str {
    sorts()
        .iter()
        .find(|(s, _)| *s == current)
        .map_or(t("oneclient.browser.index.sort.relevance"), |(_, l)| *l)
}

#[derive(PartialEq)]
struct SortPicker {
    sort: State<SearchSort>,
    width: f32,
    height: f32,
}

impl Component for SortPicker {
    fn render(&self) -> impl IntoElement {
        let mut sort = self.sort;
        let current = *sort.read();

        let labels: Vec<String> = sorts().iter().map(|(_, l)| (*l).to_string()).collect();
        let selected = sort_label(current);

        Dropdown::new(selected, labels)
            .width(Size::px(self.width))
            .height(Size::px(self.height))
            .leading(
                Icon::new(IconType::Sliders04)
                    .size(13.)
                    .color(colors::fg_secondary()),
            )
            .on_select(move |idx: usize| {
                if let Some((picked, _)) = sorts().get(idx) {
                    sort.set(*picked);
                }
            })
    }
}

#[derive(PartialEq)]
struct LoaderPicker {
    loader: State<Option<GameLoader>>,
    width: f32,
    height: f32,
}

impl Component for LoaderPicker {
    fn render(&self) -> impl IntoElement {
        let mut loader = self.loader;
        let current = *loader.read();

        let labels: Vec<String> = loaders().iter().map(|(_, l)| (*l).to_string()).collect();
        let selected = loader_label(current);

        Dropdown::new(selected, labels)
            .width(Size::px(self.width))
            .height(Size::px(self.height))
            .on_select(move |idx: usize| {
                if let Some((picked, _)) = loaders().get(idx) {
                    loader.set(*picked);
                }
            })
    }
}

#[derive(PartialEq)]
struct SidePicker {
    side: State<Option<SearchSide>>,
    width: f32,
    height: f32,
}

impl Component for SidePicker {
    fn render(&self) -> impl IntoElement {
        let mut side = self.side;
        let current = *side.read();

        let labels: Vec<String> = sides().iter().map(|(_, l)| (*l).to_string()).collect();
        let selected = side_label(current);

        Dropdown::new(selected, labels)
            .width(Size::px(self.width))
            .height(Size::px(self.height))
            .tooltip(t("oneclient.browser.index.side.tooltip"))
            .on_select(move |idx: usize| {
                if let Some((picked, _)) = sides().get(idx) {
                    side.set(*picked);
                }
            })
    }
}

/// Falls back to the bare version while the manifest hasn't arrived or doesn't cover it
fn version_name(metadata: &[VersionMetadata], cluster: &Cluster) -> String {
    if cluster.user_created {
        return cluster.default_name();
    }
    parse_mc_version(&cluster.mc_version)
        .and_then(|parsed| {
            pick_version_metadata(
                metadata,
                parsed.major,
                parsed.key(),
                Some(cluster.mc_loader),
            )
        })
        .map(|m| m.name)
        .unwrap_or_else(|| cluster.mc_version.clone())
}

#[derive(PartialEq)]
struct TypePicker {
    cluster_id: i64,
    package_type: String,
    pick_cluster: bool,
}

impl Component for TypePicker {
    fn render(&self) -> impl IntoElement {
        let cluster_id = self.cluster_id;
        let pick_cluster = self.pick_cluster;
        let current = self.package_type.as_str();
        let cluster = use_cluster(cluster_id);
        let datapacks = cluster
            .as_ref()
            .is_none_or(|c| supports_datapacks(&c.mc_version));
        let mod_loader = cluster.as_ref().is_none_or(|c| !c.lacks_mod_loader());

        let tabs = browse_types()
            .into_iter()
            .filter(|(slug, _)| datapacks || *slug != DATAPACK_SLUG)
            .filter(|(slug, _)| mod_loader || !LOADER_SLUGS.contains(slug))
            .map(|(slug, title)| {
                let active = slug == current;
                let tab = TabItem::new(title, active);
                if active {
                    return tab;
                }
                let route = Route::Browser {
                    cluster_id,
                    package_type: slug.to_string(),
                    pick_cluster,
                    in_instance: false,
                };
                tab.on_press(move |_| {
                    let _ = RouterContext::get().push(route.clone());
                })
            });

        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(38.))
            .cross_align(Alignment::Center)
            .child(edge_line(
                Edge::Bottom,
                colors::component_border(),
                Gaps::default(),
            ))
            .child(
                TabBar::new()
                    .width(Size::auto())
                    .height(Size::fill())
                    .spacing(22.)
                    .font_size(text_size(13.))
                    .tabs(tabs),
            )
    }
}

/// The choice lives in the route so back and forward keep the cluster being browsed
#[derive(PartialEq)]
struct ClusterPicker {
    cluster_id: i64,
    package_type: String,
    disabled: bool,
}

impl Component for ClusterPicker {
    fn render(&self) -> impl IntoElement {
        let clusters = settled_or_loading(&use_clusters()).unwrap_or_default();
        let metadata = versions_metadata(&use_versions()).unwrap_or_default();
        let selected = clusters
            .iter()
            .find(|c| c.id == self.cluster_id)
            .map(|c| format!("{} · {}", c.name, version_name(&metadata, c)))
            .unwrap_or_else(|| t("oneclient.browser.index.choose_instance").to_string());

        let package_type = self.package_type.clone();
        let from_key = state_key(self.cluster_id, &package_type, true);
        let mut store = use_browser_state_store();

        rect().child(ClusterPickerButton {
            label: selected,
            selected: (self.cluster_id > 0).then_some(self.cluster_id),
            only: None,
            width: Size::px(TARGET_W),
            height: CONTROL_H,
            disabled: self.disabled,
            on_pick: (move |cluster: Cluster| {
                let to_type = browsable_type(&package_type, &cluster);
                let carried = (to_type == package_type)
                    .then(|| store.peek().get(&from_key).cloned())
                    .flatten();
                if let Some(saved) = carried {
                    store.write().insert(
                        state_key(cluster.id, &to_type, true),
                        BrowserUiState { page: 0, ..saved },
                    );
                }
                replace_route(Route::Browser {
                    cluster_id: cluster.id,
                    package_type: to_type,
                    pick_cluster: true,
                    in_instance: false,
                });
            })
            .into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::SearchKey;

    fn key(filters: &str, text: &str, page: usize) -> SearchKey {
        SearchKey {
            filters: filters.into(),
            text: text.into(),
            page,
        }
    }

    #[test]
    fn only_a_text_edit_keeps_the_last_results() {
        let shown = key("modrinth", "sod", 2);

        assert!(key("modrinth", "sodium", 0).keeps(&shown));
        assert!(key("modrinth", "sodium", 2).keeps(&shown));
        assert!(key("modrinth", "sod", 2).keeps(&shown));

        assert!(!key("modrinth", "sod", 3).keeps(&shown));
        assert!(!key("curseforge", "sod", 2).keeps(&shown));
        assert!(!key("curseforge", "sodium", 0).keeps(&shown));
    }
}
