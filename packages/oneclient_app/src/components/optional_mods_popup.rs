use std::collections::{HashMap, HashSet};

use freya::prelude::*;
use oneclient_content::packages::{CachedPackageMeta, ProviderId};
use oneclient_db::models::SeenStatus;

use crate::components::{
    Button, CARD_GRID_H, GRID_GAP, GRID_MIN_W, Icon, IconType, OverlayPopup, PackageEntry,
    ScrollArea, grid_card, package_icon,
};
use crate::hooks::{
    package_meta_batch, use_cached_image, use_dispatch, use_notifications_snapshot,
    use_package_meta_batch,
};
use crate::i18n::{t, tf};
use crate::notifications::{
    ClusterUpdateItem, OptionalModRef, OptionalModsGroup, OptionalModsOutcome,
};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

const DIALOG_W: f32 = 720.;
const DIALOG_PAD: f32 = 22.;
const LIST_MAX_H: f32 = 306.;
const ICON_SIZE: f32 = 40.;

type MetaMap = HashMap<(ProviderId, String), CachedPackageMeta>;

type Picked = HashSet<(i64, String)>;

#[derive(PartialEq)]
pub struct OptionalModsPopup;

impl Component for OptionalModsPopup {
    fn render(&self) -> impl IntoElement {
        let snapshot = use_notifications_snapshot();
        let dispatch = use_dispatch();
        let mut picked = use_state(Picked::new);

        let groups = snapshot.optional_mods.clone();

        let mut meta = MetaMap::new();
        for provider in ProviderId::REMOTE_PROVIDERS
            .iter()
            .copied()
            .chain([ProviderId::Local])
        {
            let ids: Vec<String> = groups
                .iter()
                .flatten()
                .flat_map(|group| &group.mods)
                .filter(|item| item.provider == provider)
                .filter_map(|item| item.project_id.clone())
                .collect();
            let query = use_package_meta_batch(provider, ids);
            for (project_id, cached) in package_meta_batch(&query) {
                meta.insert((provider, project_id), cached);
            }
        }

        let Some(groups) = groups.filter(|groups| !groups.is_empty()) else {
            return rect().into_element();
        };

        let close = dispatch.clone();

        OverlayPopup::new()
            .on_close(move |_| {
                picked.set(Picked::new());
                close.close_optional_mods(OptionalModsOutcome::Cancel);
            })
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .child(dialog(&groups, &meta, picked, dispatch)),
            )
            .into_element()
    }
}

fn package_key(item: &ClusterUpdateItem) -> String {
    item.offer
        .as_ref()
        .map(|(_, package_id)| package_id.clone())
        .unwrap_or_else(|| item.fallback.clone())
}

fn entry_from_item(
    item: &ClusterUpdateItem,
    meta: &MetaMap,
    package_id: String,
    selected: bool,
) -> PackageEntry {
    let cached = item
        .project_id
        .as_ref()
        .and_then(|project_id| meta.get(&(item.provider, project_id.clone())));

    PackageEntry {
        essential: crate::essential::lookup(item.provider, &package_id),
        package_id,
        bundle_name: item.offer.as_ref().map(|(bundle, _)| bundle.clone()),
        provider: item.provider,
        github_hosted: item.github_hosted,
        github_url: None,
        name: cached
            .map(|cached| cached.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| item.fallback.clone()),
        file_name: item.fallback.clone(),
        cluster_file_name: item.fallback.clone(),
        author: cached
            .map(|cached| cached.author.clone())
            .unwrap_or_default(),
        version: None,
        version_id: None,
        bundle_version_id: None,
        description: cached
            .map(|cached| cached.summary.clone())
            .unwrap_or_default(),
        icon_url: cached.and_then(|cached| cached.icon_url.clone()),
        size: 0,
        categories: Vec::new(),
        enabled: selected,
        installed: false,
        hash: None,
        manifest_default: false,
        hidden: false,
        opted_in: true,
        copy_status: None,
        copies: Vec::new(),
        advanced: false,
        deleted: false,
        update_available: false,
        // Offered, not installed, so there is no recency badge to show
        seen_status: SeenStatus::default(),
        bisect_role: None,
        locked: false,
        modpack: None,
        added_at: None,
        published_at: None,
    }
}

fn dialog(
    groups: &[OptionalModsGroup],
    meta: &MetaMap,
    picked: State<Picked>,
    dispatch: crate::Actions,
) -> impl IntoElement {
    rect()
        .vertical()
        .width(Size::px(DIALOG_W))
        .height(Size::Inner)
        .max_width(Size::window_percent(95.))
        .max_height(Size::window_percent(85.))
        .overflow(Overflow::Clip)
        .corner_radius(rounded(16.))
        .background(colors::card())
        .border(border_all_color(1., colors::component_border()))
        .shadow(Shadow::from((
            0.,
            18.,
            52.,
            0.,
            Color::from_argb(150, 0, 0, 0),
        )))
        .child(content(groups, meta, picked, dispatch))
}

fn content(
    groups: &[OptionalModsGroup],
    meta: &MetaMap,
    mut picked: State<Picked>,
    dispatch: crate::Actions,
) -> impl IntoElement {
    let total: usize = groups.iter().map(|group| group.mods.len()).sum();
    let offers: Vec<(i64, OptionalModRef)> =
        groups.iter().flat_map(|group| group.offers()).collect();

    let chosen = picked.read().clone();
    let selected =
        |cluster_id: i64, package_id: &str| chosen.contains(&(cluster_id, package_id.to_string()));
    let (enable, skip): (Vec<_>, Vec<_>) = offers
        .iter()
        .cloned()
        .partition(|(cluster_id, (_, package_id))| selected(*cluster_id, package_id));

    let skip_note = t("oneclient.components.optional_mods_popup.skip_note");
    let subtitle = match groups {
        [only] if total == 1 => tf(
            "oneclient.components.optional_mods_popup.single.one",
            &[&only.cluster_name, &skip_note],
        ),
        [only] => tf(
            "oneclient.components.optional_mods_popup.single.other",
            &[&only.cluster_name, &total, &skip_note],
        ),
        _ if total == 1 => tf(
            "oneclient.components.optional_mods_popup.multi.one",
            &[&groups.len(), &skip_note],
        ),
        _ => tf(
            "oneclient.components.optional_mods_popup.multi.other",
            &[&total, &groups.len(), &skip_note],
        ),
    };

    let cancel = dispatch.clone();

    let primary_text = if enable.is_empty() {
        t("oneclient.components.optional_mods_popup.launch").to_string()
    } else {
        tf(
            "oneclient.components.optional_mods_popup.install_and_launch",
            &[&enable.len()],
        )
    };

    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::Inner)
        .padding(Gaps::new_all(DIALOG_PAD))
        .spacing(14.)
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(3.)
                .child(
                    label()
                        .text(t("oneclient.components.optional_mods_popup.title"))
                        .font_size(text_size(17.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(subtitle)
                        .font_size(text_size(12.5))
                        .max_lines(4)
                        .color(colors::fg_secondary()),
                ),
        )
        .child(mod_list(groups, meta, picked))
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .cross_align(Alignment::Center)
                .main_align(Alignment::End)
                .spacing(8.)
                .child(
                    Button::new()
                        .ghost()
                        .on_press(move |_| {
                            picked.set(Picked::new());
                            cancel.close_optional_mods(OptionalModsOutcome::Cancel);
                        })
                        .text(t("oneclient.common.cancel")),
                )
                .child({
                    let apply = dispatch.clone();
                    let install = !enable.is_empty();
                    Button::new()
                        .primary()
                        .on_press(move |_| {
                            picked.set(Picked::new());
                            apply.record_skipped_optional_mods(skip.clone());
                            apply.enable_optional_mods(enable.clone());
                        })
                        .maybe_child(install.then(|| Icon::new(IconType::Check).size(15.)))
                        .text(primary_text)
                }),
        )
}

fn grid_columns() -> usize {
    let content_w = DIALOG_W - DIALOG_PAD * 2.;
    (((content_w + GRID_GAP) / (GRID_MIN_W + GRID_GAP)).floor() as usize).clamp(1, 3)
}

fn mod_list(
    groups: &[OptionalModsGroup],
    meta: &MetaMap,
    picked: State<Picked>,
) -> impl IntoElement {
    let show_headers = groups.len() > 1;
    let cols = grid_columns();

    let mut list = rect().vertical().width(Size::fill()).spacing(GRID_GAP);

    for (group_index, group) in groups.iter().enumerate() {
        if show_headers {
            list = list.child(cluster_header(&group.cluster_name, group_index == 0));
        }

        for (row_index, row_items) in group.mods.chunks(cols).enumerate() {
            list = list.child(grid_row(
                group.cluster_id,
                row_items,
                meta,
                picked,
                cols,
                format!("{group_index}-{row_index}"),
            ));
        }
    }

    ScrollArea::new()
        .width(Size::fill())
        .height(Size::Inner)
        .max_height(Size::px(LIST_MAX_H))
        .child(list)
}

fn grid_row(
    cluster_id: i64,
    items: &[ClusterUpdateItem],
    meta: &MetaMap,
    picked: State<Picked>,
    cols: usize,
    key: String,
) -> impl IntoElement {
    let mut row = rect()
        .key(key)
        .horizontal()
        .width(Size::fill())
        .height(Size::px(CARD_GRID_H))
        .spacing(GRID_GAP)
        .content(Content::Flex);

    for slot in 0..cols {
        let cell = rect().width(Size::flex(1.0)).height(Size::px(CARD_GRID_H));
        row = row.child(match items.get(slot) {
            Some(item) => {
                let package_id = package_key(item);
                cell.key(package_id.clone())
                    .child(mod_card(cluster_id, item, meta, picked, package_id))
            }
            None => cell,
        });
    }

    row
}

fn mod_card(
    cluster_id: i64,
    item: &ClusterUpdateItem,
    meta: &MetaMap,
    mut picked: State<Picked>,
    package_id: String,
) -> impl IntoElement {
    let key = (cluster_id, package_id.clone());
    let selected = picked.read().contains(&key);

    let on_toggle: EventHandler<()> = (move |()| {
        let mut next = picked.read().clone();
        if !next.remove(&key) {
            next.insert(key.clone());
        }
        picked.set(next);
    })
    .into();

    OptionalModCard {
        entry: entry_from_item(item, meta, package_id, selected),
        cluster_id,
        on_toggle,
    }
}

#[derive(PartialEq)]
pub(crate) struct OptionalModCard {
    pub(crate) entry: PackageEntry,
    pub(crate) cluster_id: i64,
    pub(crate) on_toggle: EventHandler<()>,
}

impl Component for OptionalModCard {
    fn render(&self) -> impl IntoElement {
        let icon_query = use_cached_image(self.entry.icon_url.clone(), 256);
        let icon = package_icon(&self.entry, &icon_query, ICON_SIZE);
        let hovered = use_state(|| false);

        grid_card(
            &self.entry,
            "mod",
            self.cluster_id,
            icon,
            self.on_toggle.clone(),
            false,
            None,
            None,
            hovered,
            None,
        )
    }
}

fn cluster_header(name: &str, first: bool) -> impl IntoElement {
    rect()
        .horizontal()
        .width(Size::fill())
        .cross_align(Alignment::Center)
        .padding(Gaps::new_symmetric(6., 8.))
        .margin(Gaps::new(if first { 0. } else { 8. }, 0., 3., 0.))
        .corner_radius(rounded(8.))
        .background(colors::component_bg())
        .child(
            label()
                .text(name.to_string())
                .font_size(text_size(12.))
                .font_weight(FontWeight::SEMI_BOLD)
                .max_lines(1)
                .width(Size::fill())
                .color(colors::fg_primary()),
        )
}
