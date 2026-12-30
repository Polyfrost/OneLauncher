use super::*;

use std::collections::HashMap;

use freya::router::RouterContext;
use oneclient_content::packages::types::ProjectSummary;
use oneclient_content::packages::{ContentType, ProviderId};
use oneclient_core::clusters::ModpackSource;

use crate::components::{Button, Icon, IconType};
use crate::hooks::{
    ClusterAction, SearchOverride, content_type_for_slug, query_is_loading, settled_or_loading,
    use_cluster, use_dispatch, use_installs_snapshot, use_package_versions_when,
};
use crate::i18n::{t, tf};
use crate::routes::Route;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::app::browser::{cluster_version, use_version_filter};

type InstalledMap = HashMap<(ProviderId, String), Installed>;

/// Height of the install control, matched by the installed pill that replaces it
const INSTALL_BUTTON_H: f32 = 28.;

#[derive(Clone, PartialEq)]
struct CardInstalled {
    source: InstallSource,
    enable: Option<ClusterAction>,
}

fn installed_for(
    installed: &InstalledMap,
    item: &ProjectSummary,
    cluster_id: i64,
) -> Option<CardInstalled> {
    installed
        .get(&(item.provider, item.id.clone()))
        .map(|installed| CardInstalled {
            source: installed.source,
            enable: installed
                .disabled_bundled()
                .and_then(|version| version.enable_action(cluster_id)),
        })
}

pub(super) fn grid_row(
    row: Vec<ProjectSummary>,
    cluster_id: i64,
    package_type: &str,
    installed: &InstalledMap,
    cols: usize,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
) -> impl IntoElement {
    let package_type = package_type.to_string();
    let fill = cols.saturating_sub(row.len());
    let installed: Vec<Option<CardInstalled>> = row
        .iter()
        .map(|item| installed_for(installed, item, cluster_id))
        .collect();

    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(CARD_H))
        .spacing(GRID_SPACING)
        .content(Content::Flex)
        .children(
            row.into_iter()
                .zip(installed)
                .map(move |(item, installed)| {
                    let key = (item.provider, item.id.clone());
                    PackageCard::new(
                        item,
                        cluster_id,
                        package_type.clone(),
                        installed,
                        add_to_cluster,
                        search_override.clone(),
                    )
                    .key(key)
                    .into_element()
                }),
        )
        .maybe(fill > 0, move |mut el| {
            for _ in 0..fill {
                el = el.child(rect().width(Size::flex(1.0)));
            }
            el
        })
        .into_element()
}

fn open_package(
    cluster_id: i64,
    package_type: &str,
    provider: ProviderId,
    id: &str,
    add_to_cluster: bool,
) {
    let _ = RouterContext::get().push(Route::BrowserPackage {
        cluster_id,
        package_type: package_type.to_string(),
        package_id: encode_package_id(provider, id),
        add_to_cluster,
    });
}

#[derive(PartialEq)]
struct PackageCard {
    item: ProjectSummary,
    cluster_id: i64,
    package_type: String,
    installed: Option<CardInstalled>,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
    key: DiffKey,
}

impl PackageCard {
    fn new(
        item: ProjectSummary,
        cluster_id: i64,
        package_type: String,
        installed: Option<CardInstalled>,
        add_to_cluster: bool,
        search_override: Option<SearchOverride>,
    ) -> Self {
        Self {
            item,
            cluster_id,
            package_type,
            installed,
            add_to_cluster,
            search_override,
            key: DiffKey::None,
        }
    }
}

impl KeyExt for PackageCard {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for PackageCard {
    fn render(&self) -> impl IntoElement {
        let id = self.item.id.clone();
        let provider = self.item.provider;
        let package_type = self.package_type.clone();
        let icon_url = self.item.icon_url.clone();
        let banner = match self.item.banner_url.clone() {
            Some(url) => PackageBanner::new(Some(url), BANNER_H).sharp(),
            None => PackageBanner::new(icon_url.clone(), BANNER_H),
        };
        let cluster_id = self.cluster_id;
        let add_to_cluster = self.add_to_cluster;

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let focused = focus().is_focused();

        rect()
            .vertical()
            .width(Size::flex(1.0))
            .height(Size::px(CARD_H))
            .corner_radius(rounded(8.))
            .background(colors::component_bg())
            .border(border_all_color(
                1.,
                if focused {
                    colors::brand()
                } else {
                    colors::component_border()
                },
            ))
            .overflow(Overflow::Clip)
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_press(move |_| {
                open_package(cluster_id, &package_type, provider, &id, add_to_cluster)
            })
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::px(BANNER_H))
                    .overflow(Overflow::Clip)
                    // No installed badge, the control at the foot of the card already states it
                    .child(banner.backdrop_only()),
            )
            .child(
                rect()
                    .position(
                        Position::new_absolute()
                            .top(BANNER_H - CARD_ICON + CARD_ICON_OVERHANG)
                            .left(14.),
                    )
                    .layer(Layer::Relative(7))
                    .child(Thumbnail::new(icon_url, CARD_ICON).radius(6.)),
            )
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .padding(Gaps::new(CARD_ICON_OVERHANG + 6., 14., 12., 14.))
                    .main_align(Alignment::SpaceBetween)
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .spacing(6.)
                            .child(
                                label()
                                    .text(self.item.name.clone())
                                    .font_size(text_size(14.))
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .max_lines(1)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .width(Size::fill())
                                    .color(colors::fg_primary()),
                            )
                            .child(
                                rect()
                                    .horizontal()
                                    .cross_align(Alignment::Center)
                                    .spacing(5.)
                                    .child(
                                        label()
                                            .text(tf(
                                                "oneclient.browser.index.card.author_downloads",
                                                &[
                                                    &self.item.author,
                                                    &abbreviate_number(self.item.downloads),
                                                ],
                                            ))
                                            .font_size(text_size(10.))
                                            .max_lines(1)
                                            .color(colors::fg_primary().with_a(140)),
                                    )
                                    .child(Icon::new(self.item.provider).size(11.)),
                            )
                            .child(
                                label()
                                    .text(self.item.summary.clone())
                                    .font_size(text_size(11.))
                                    .line_height(1.45)
                                    .max_lines(2)
                                    .width(Size::fill())
                                    .color(colors::fg_primary().with_a(184)),
                            ),
                    )
                    .child(InstallButton::new(
                        &self.item,
                        self.cluster_id,
                        &self.package_type,
                        self.installed.clone(),
                        self.add_to_cluster,
                        self.search_override.clone(),
                    )),
            )
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

pub(super) fn list_row(
    item: ProjectSummary,
    cluster_id: i64,
    package_type: &str,
    installed: &InstalledMap,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
) -> impl IntoElement {
    let key = (item.provider, item.id.clone());
    ListRow {
        installed: installed_for(installed, &item, cluster_id),
        item,
        cluster_id,
        package_type: package_type.to_string(),
        add_to_cluster,
        search_override,
        key: DiffKey::None,
    }
    .key(key)
}

#[derive(PartialEq)]
struct ListRow {
    item: ProjectSummary,
    cluster_id: i64,
    package_type: String,
    installed: Option<CardInstalled>,
    add_to_cluster: bool,
    search_override: Option<SearchOverride>,
    key: DiffKey,
}

impl KeyExt for ListRow {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for ListRow {
    fn render(&self) -> impl IntoElement {
        let item = self.item.clone();
        let cluster_id = self.cluster_id;
        let id = item.id.clone();
        let provider = item.provider;
        let package_type = self.package_type.clone();
        let add_to_cluster = self.add_to_cluster;

        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let focused = focus().is_focused();

        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(LIST_ROW_H))
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_all(16.))
            .corner_radius(rounded(8.))
            .background(colors::component_bg())
            .border(border_all_color(
                1.,
                if focused {
                    colors::brand()
                } else {
                    colors::component_border()
                },
            ))
            .overflow(Overflow::Clip)
            .content(Content::Flex)
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_press(move |_| {
                open_package(cluster_id, &package_type, provider, &id, add_to_cluster)
            })
            .child(Thumbnail::new(item.icon_url.clone(), 48.).radius(6.))
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(3.)
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::fill())
                            .cross_align(Alignment::Center)
                            .spacing(6.)
                            .child(
                                label()
                                    .text(item.name.clone())
                                    .font_size(text_size(15.))
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .max_lines(1)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .max_width(Size::percent(60.))
                                    .color(colors::fg_primary()),
                            )
                            .child(
                                label()
                                    .text(tf(
                                        "oneclient.browser.index.card.author",
                                        &[&item.author],
                                    ))
                                    .font_size(text_size(10.))
                                    .max_lines(1)
                                    .color(colors::fg_primary().with_a(140)),
                            )
                            .child(Icon::new(item.provider).size(12.)),
                    )
                    .child(
                        label()
                            .text(item.summary.clone())
                            .font_size(text_size(11.))
                            .max_lines(2)
                            .width(Size::fill())
                            .color(colors::fg_primary().with_a(184)),
                    ),
            )
            .child(downloads_row(item.downloads))
            .child(InstallButton::new(
                &self.item,
                self.cluster_id,
                &self.package_type,
                self.installed.clone(),
                self.add_to_cluster,
                self.search_override.clone(),
            ))
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

#[derive(PartialEq)]
struct InstallButton {
    provider: ProviderId,
    project_id: String,
    cluster_id: i64,
    content_type: ContentType,
    search_override: Option<SearchOverride>,
    /// Cluster already has this one, so the control becomes a static pill
    installed: Option<CardInstalled>,
    add_to_cluster: bool,
}

impl InstallButton {
    fn new(
        item: &ProjectSummary,
        cluster_id: i64,
        package_type: &str,
        installed: Option<CardInstalled>,
        add_to_cluster: bool,
        search_override: Option<SearchOverride>,
    ) -> Self {
        let content_type = content_type_for_slug(package_type);
        Self {
            provider: item.provider,
            project_id: item.id.clone(),
            cluster_id,
            content_type,
            search_override,
            installed,
            add_to_cluster: add_to_cluster && content_type == ContentType::Modpack,
        }
    }
}

impl Component for InstallButton {
    fn render(&self) -> impl IntoElement {
        let cluster_id = self.cluster_id;
        let provider = self.provider;
        let project_id = self.project_id.clone();

        let dispatch = use_dispatch();
        let cluster = use_cluster(cluster_id);

        // The same narrowing the package page does so both agree on what "latest" installs
        let is_modpack = self.content_type == ContentType::Modpack;
        let (game_version, loader, incompatible_mode) =
            use_version_filter(cluster_id, self.content_type, self.search_override.clone());

        let target_version = game_version.clone().filter(|_| is_modpack);
        let add_to_cluster = self.add_to_cluster;
        let (query_version, query_loader, query_limit) = versions_request(
            self.content_type,
            provider,
            game_version,
            loader,
            cluster
                .as_ref()
                .filter(|_| add_to_cluster)
                .map(|c| (c.mc_version.clone(), c.mc_loader)),
        );
        let versions_query = use_package_versions_when(
            self.installed.is_none() && (!add_to_cluster || cluster.is_some()),
            provider,
            project_id.clone(),
            query_version,
            query_loader,
            0,
            query_limit,
        );
        let versions_page = settled_or_loading(&versions_query);
        let loaded = versions_page.is_some();
        let versions = versions_page.map(|p| p.items).unwrap_or_default();
        let latest = if add_to_cluster {
            cluster.as_ref().and_then(|c| cluster_version(&versions, c))
        } else {
            preferred_version(&versions, self.content_type, None)
        }
        .map(|v| v.version_id.clone());
        let is_datapack = self.content_type == ContentType::DataPack;
        let mut world_prompt = use_state(|| None::<String>);
        let mut modpack_prompt = use_state(|| false);
        let mut choices = use_state(Vec::new);

        // Nothing to start twice while an install is running or before versions arrive
        let (installing, waiting) =
            use_installs_snapshot().package_busy(is_modpack, cluster_id, provider, &project_id);

        if let Some(installed) = &self.installed {
            if let Some(action) = installed.enable.clone() {
                return EnableButton {
                    action,
                    variant: EnableVariant::Card {
                        height: INSTALL_BUTTON_H,
                    },
                }
                .into_element();
            }
            let installed = installed.source;
            let color = installed.color();
            return rect()
                .horizontal()
                .cross_align(Alignment::Center)
                .height(Size::px(INSTALL_BUTTON_H))
                .spacing(6.)
                .padding(Gaps::new_symmetric(0., 10.))
                .corner_radius(rounded(6.))
                .background(colors::component_bg())
                .border(border_all_color(1., colors::component_border()))
                .child(Icon::new(IconType::CheckCircle).size(12.).color(color))
                .child(
                    label()
                        .text(installed.label())
                        .font_size(text_size(11.))
                        .font_weight(FontWeight::NORMAL)
                        .max_lines(1)
                        .color(colors::fg_secondary()),
                )
                .into_element();
        }

        let incompatible = (add_to_cluster || is_modpack) && latest.is_none() && loaded;
        let checking = add_to_cluster && (cluster.is_none() || query_is_loading(&versions_query));

        rect()
            // The card behind is one big press target stop here so the package page doesn't open on top of the install
            .on_press(|e: Event<PressEventData>| e.stop_propagation())
            .child(
                Button::new()
                    .primary()
                    .small()
                    .height(Size::px(INSTALL_BUTTON_H))
                    .padding(Gaps::new_symmetric(0., 11.))
                    .enabled(latest.is_some() && !installing && !waiting)
                    .on_press({
                        let project_id = project_id.clone();
                        move |_| {
                            let Some(version_id) = latest.clone() else {
                                return;
                            };
                            if add_to_cluster {
                                dispatch.import_modpack(
                                    cluster_id,
                                    ModpackSource::Provider {
                                        provider,
                                        project_id: project_id.clone(),
                                        version_id,
                                    },
                                );
                            } else if is_datapack {
                                world_prompt.set(Some(version_id));
                            } else if is_modpack {
                                let picks = minecraft_choices(&versions, target_version.as_deref());
                                if picks.len() > 1 {
                                    choices.set(picks);
                                    modpack_prompt.set(true);
                                } else {
                                    let version_id = install_pick(&picks, version_id);
                                    dispatch.install_modpack(ModpackSource::Provider {
                                        provider,
                                        project_id: project_id.clone(),
                                        version_id,
                                    });
                                }
                            } else {
                                dispatch.install_package(
                                    cluster_id,
                                    provider,
                                    project_id.clone(),
                                    version_id,
                                    None,
                                    incompatible_mode,
                                );
                            }
                        }
                    })
                    .child(
                        Icon::new(if installing {
                            IconType::Loading02
                        } else {
                            IconType::Plus
                        })
                        .size(12.)
                        .color(colors::fg_primary()),
                    )
                    .child(
                        label()
                            .text(match (installing, add_to_cluster) {
                                (true, true) => t("oneclient.browser.index.card.adding"),
                                (true, false) => t("oneclient.browser.index.card.installing"),
                                (false, true) if checking => {
                                    t("oneclient.browser.index.card.checking")
                                }
                                (false, _) if incompatible => {
                                    t("oneclient.browser.index.card.incompatible")
                                }
                                (false, true) => t("oneclient.common.add"),
                                (false, false) => t("oneclient.common.install"),
                            })
                            .font_size(text_size(11.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .max_lines(1)
                            .color(colors::fg_primary()),
                    ),
            )
            .maybe_child(world_prompt.read().is_some().then_some(WorldInstallPrompt {
                cluster_id,
                provider,
                project_id: project_id.clone(),
                pending: world_prompt,
                incompatible: incompatible_mode,
            }))
            .maybe_child(modpack_prompt.read().then(|| ModpackVersionPrompt {
                provider,
                project_id,
                choices: choices.read().clone(),
                open: modpack_prompt,
            }))
            .into_element()
    }
}

fn downloads_row(downloads: u64) -> impl IntoElement {
    rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(4.)
        .child(
            Icon::new(IconType::Download01)
                .size(12.)
                .color(colors::fg_primary().with_a(140)),
        )
        .child(
            label()
                .text(abbreviate_number(downloads))
                .font_size(text_size(11.))
                .color(colors::fg_primary().with_a(140)),
        )
}

pub(super) fn empty_state() -> impl IntoElement {
    rect()
        .width(Size::fill())
        .height(Size::fill())
        .center()
        .child(
            label()
                .text(t("oneclient.browser.index.no_results"))
                .font_size(text_size(14.))
                .color(colors::fg_secondary()),
        )
}
