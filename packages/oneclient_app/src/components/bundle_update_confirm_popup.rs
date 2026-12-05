use std::collections::{HashMap, HashSet};

use freya::prelude::*;
use oneclient_content::packages::{CachedPackageMeta, ProviderId};

use crate::components::{
    Button, Icon, IconType, Markdown, MarkdownStyle, OverlayPopup, ScrollArea, Spinner,
    checkbox_labeled,
};
use crate::hooks::{
    package_meta_batch, use_dispatch, use_notifications_snapshot, use_package_meta_batch,
};
use crate::i18n::{t, tf};
use crate::notifications::{BundleChange, BundleChangeKind, BundleUpdateConfirm};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

const DIALOG_W: f32 = 520.;
const DIALOG_H: f32 = 460.;

type MetaMap = HashMap<(ProviderId, String), CachedPackageMeta>;

#[derive(PartialEq)]
pub struct BundleUpdateConfirmPopup;

impl Component for BundleUpdateConfirmPopup {
    fn render(&self) -> impl IntoElement {
        let snapshot = use_notifications_snapshot();
        let dispatch = use_dispatch();
        let mut expanded = use_state(HashSet::<usize>::new);
        let mut dont_ask_again = use_state(|| false);

        let confirm = snapshot.bundle_update_confirm.clone();

        let mut shown = use_state(Vec::<BundleChange>::new);
        let changes = confirm
            .as_ref()
            .map(|confirm| confirm.changes.clone())
            .unwrap_or_default();
        if *shown.peek() != changes {
            shown.set(changes);
            expanded.set_if_modified(HashSet::new());
            dont_ask_again.set_if_modified(false);
        }

        let mut meta = MetaMap::new();
        for provider in ProviderId::REMOTE_PROVIDERS
            .iter()
            .copied()
            .chain([ProviderId::Local])
        {
            let ids: Vec<String> = confirm
                .iter()
                .flat_map(|confirm| &confirm.changes)
                .filter(|change| change.item.provider == provider)
                .filter_map(|change| change.item.project_id.clone())
                .collect();
            let query = use_package_meta_batch(provider, ids);
            for (project_id, cached) in package_meta_batch(&query) {
                meta.insert((provider, project_id), cached);
            }
        }

        let Some(confirm) = confirm.filter(|confirm| !confirm.changes.is_empty()) else {
            return rect().into_element();
        };

        let close = dispatch.clone();

        OverlayPopup::new()
            .on_close(move |_| answer(&close, dont_ask_again, false))
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .child(dialog(&confirm, &meta, dispatch, expanded, dont_ask_again)),
            )
            .into_element()
    }
}

fn answer(dispatch: &crate::Actions, dont_ask_again: State<bool>, proceed: bool) {
    if *dont_ask_again.peek() {
        dispatch.edit_settings(|settings| settings.confirm_bundle_updates = false);
    }
    dispatch.close_bundle_update_confirm(proceed);
}

fn resolve_name(change: &BundleChange, meta: &MetaMap) -> String {
    change
        .item
        .project_id
        .as_ref()
        .and_then(|project_id| meta.get(&(change.item.provider, project_id.clone())))
        .map(|cached| cached.name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| change.item.fallback.clone())
}

fn dialog(
    confirm: &BundleUpdateConfirm,
    meta: &MetaMap,
    dispatch: crate::Actions,
    expanded: State<HashSet<usize>>,
    dont_ask_again: State<bool>,
) -> impl IntoElement {
    let total = confirm.changes.len();
    let subtitle = if total == 1 {
        tf(
            "oneclient.components.bundle_update_confirm.description.one",
            &[&confirm.cluster_name],
        )
    } else {
        tf(
            "oneclient.components.bundle_update_confirm.description.other",
            &[&total, &confirm.cluster_name],
        )
    };

    let mut list = ScrollArea::new()
        .width(Size::fill())
        .height(Size::flex(1.0))
        .spacing(4.);
    for (index, change) in confirm.changes.iter().enumerate() {
        list = list.child(change_row(index, change, confirm, meta, expanded));
    }

    let cancel = dispatch.clone();

    rect()
        .vertical()
        .width(Size::px(DIALOG_W))
        .height(Size::px(DIALOG_H))
        .max_width(Size::window_percent(95.))
        .max_height(Size::window_percent(90.))
        .overflow(Overflow::Clip)
        .content(Content::Flex)
        .padding(Gaps::new_all(22.))
        .spacing(14.)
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
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(3.)
                .child(
                    label()
                        .text(t("oneclient.components.bundle_update_confirm.title"))
                        .font_size(text_size(17.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(subtitle)
                        .font_size(text_size(12.5))
                        .max_lines(3)
                        .color(colors::fg_secondary()),
                ),
        )
        .child(list)
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .cross_align(Alignment::Center)
                .main_align(Alignment::SpaceBetween)
                .spacing(8.)
                .child(checkbox_labeled(
                    dont_ask_again,
                    t("oneclient.components.bundle_update_confirm.dont_ask_again"),
                ))
                .child(
                    rect()
                        .width(Size::fill())
                        .horizontal()
                        .cross_align(Alignment::Center)
                        .main_align(Alignment::End)
                        .spacing(8.)
                        .child(
                            Button::new()
                                .ghost()
                                .on_press(move |_| answer(&cancel, dont_ask_again, false))
                                .text(t("oneclient.components.bundle_update_confirm.later")),
                        )
                        .child(
                            Button::new()
                                .primary()
                                .on_press(move |_| answer(&dispatch, dont_ask_again, true))
                                .child(Icon::new(IconType::DownloadCloud02).size(15.))
                                .text(t("oneclient.components.bundle_update_confirm.update")),
                        ),
                ),
        )
}

fn kind_style(kind: BundleChangeKind) -> (IconType, Color) {
    match kind {
        BundleChangeKind::Update => (IconType::RefreshCw01, colors::brand()),
        BundleChangeKind::Add => (IconType::Plus, colors::success()),
        BundleChangeKind::Remove => (IconType::Trash01, colors::danger()),
    }
}

fn version_number(confirm: &BundleUpdateConfirm, id: Option<&String>) -> Option<String> {
    confirm
        .versions
        .get(id?)
        .map(|info| info.version_number.clone())
        .filter(|number| !number.is_empty())
}

fn versions_text(change: &BundleChange, confirm: &BundleUpdateConfirm) -> String {
    let from = version_number(confirm, change.from_version_id.as_ref());
    let to = version_number(confirm, change.to_version_id.as_ref());
    match (change.kind, from, to) {
        (BundleChangeKind::Remove, _, _) => {
            t("oneclient.components.bundle_update_confirm.removed").to_string()
        }
        (BundleChangeKind::Update, Some(from), Some(to)) => tf(
            "oneclient.components.bundle_update_confirm.version_change",
            &[&from, &to],
        ),
        (_, _, Some(to)) => tf(
            "oneclient.components.bundle_update_confirm.new_version",
            &[&to],
        ),
        (BundleChangeKind::Add, _, None) => {
            t("oneclient.components.bundle_update_confirm.added").to_string()
        }
        (BundleChangeKind::Update, _, None) => {
            t("oneclient.components.bundle_update_confirm.newer_available").to_string()
        }
    }
}

fn change_row(
    index: usize,
    change: &BundleChange,
    confirm: &BundleUpdateConfirm,
    meta: &MetaMap,
    mut expanded: State<HashSet<usize>>,
) -> impl IntoElement {
    let (icon, accent) = kind_style(change.kind);
    let changelog = change
        .to_version_id
        .as_ref()
        .and_then(|id| confirm.versions.get(id))
        .and_then(|info| info.changelog.clone());
    let open = changelog.is_some() && expanded.read().contains(&index);

    let changelog_control = if confirm.versions_loading && change.to_version_id.is_some() {
        Some(Spinner::new(15.).into_element())
    } else if changelog.is_some() {
        Some(
            Button::new()
                .ghost()
                .small()
                .on_press(move |_| {
                    let mut next = expanded.read().clone();
                    if !next.remove(&index) {
                        next.insert(index);
                    }
                    expanded.set(next);
                })
                .child(Icon::new(IconType::File02).size(14.))
                .text(if open {
                    t("oneclient.components.bundle_update_confirm.hide_changelog")
                } else {
                    t("oneclient.components.bundle_update_confirm.show_changelog")
                })
                .into_element(),
        )
    } else {
        None
    };

    rect()
        .key(index)
        .vertical()
        .width(Size::fill())
        .padding(Gaps::new_symmetric(8., 10.))
        .spacing(8.)
        .corner_radius(rounded(8.))
        .background(colors::component_bg())
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .cross_align(Alignment::Center)
                .spacing(10.)
                .content(Content::Flex)
                .child(Icon::new(icon).size(14.).color(accent))
                .child(
                    rect()
                        .vertical()
                        .width(Size::flex(1.0))
                        .spacing(2.)
                        .child(
                            label()
                                .text(resolve_name(change, meta))
                                .font_size(text_size(12.5))
                                .font_weight(FontWeight::MEDIUM)
                                .max_lines(1)
                                .width(Size::fill())
                                .color(colors::fg_primary()),
                        )
                        .child(
                            label()
                                .text(versions_text(change, confirm))
                                .font_size(text_size(11.))
                                .max_lines(1)
                                .width(Size::fill())
                                .color(colors::fg_secondary()),
                        ),
                )
                .maybe_child(changelog_control),
        )
        .maybe_child(changelog.filter(|_| open).map(|body| {
            rect()
                .width(Size::fill())
                .padding(Gaps::new_all(10.))
                .corner_radius(rounded(6.))
                .background(colors::card())
                .border(border_all_color(1., colors::component_border()))
                .child(
                    Markdown::new(body)
                        .width(Size::fill())
                        .style(MarkdownStyle {
                            color: colors::fg_primary(),
                            color_link: colors::code_info(),
                            color_code: colors::fg_primary(),
                            background_code: colors::component_bg(),
                            background_blockquote: colors::component_bg(),
                            border_blockquote: colors::component_border(),
                            background_divider: colors::component_border(),
                            headings: [15., 14., 13., 12., 12., 12.],
                            paragraph_size: 12.,
                            code_font_size: 11.,
                            ..MarkdownStyle::default()
                        }),
                )
        }))
}
