use freya::animation::{
    AnimNum, Ease, Function, OnChange, OnCreation, use_animation_with_dependencies,
};
use freya::prelude::*;

use super::{retry_button, settings_page, status_card};
use crate::Route;
use crate::components::{Icon, IconType, Markdown, MarkdownStyle, Pressable};
use crate::hooks::{
    changelog_entries, changelog_error, changelog_is_loading, latest_changelog_version,
    use_changelog, use_dispatch, use_settings_snapshot,
};
use crate::i18n::{t, tf};
use crate::layout::SearchItem;
use crate::theme::{colors, rounded, text_size};

#[derive(PartialEq)]
pub struct SettingsChangelog;

impl Component for SettingsChangelog {
    fn render(&self) -> impl IntoElement {
        let query = use_changelog();
        let dispatch = use_dispatch();
        let settings = use_settings_snapshot().settings;
        let mut marked = use_state(|| None::<String>);
        let installed_version = env!("CARGO_PKG_VERSION").to_string();

        // Opening this page counts as reading it `marked` avoids re-sending while the settings snapshot catches up
        if let Some(latest) = latest_changelog_version(&query) {
            let already_marked = marked.peek().as_deref() == Some(latest.as_str());
            let already_seen = settings.seen_changelog_version.as_deref() == Some(latest.as_str());

            if !already_marked && !already_seen {
                marked.set(Some(latest.clone()));
                dispatch.set_seen_changelog_version(latest);
            }
        }

        if changelog_is_loading(&query) {
            return settings_page()
                .child(
                    label()
                        .text(t("oneclient.settings.changelog.loading"))
                        .font_size(text_size(14.))
                        .color(colors::fg_secondary()),
                )
                .into_element();
        }

        let entries = changelog_entries(&query);
        // A failure with nothing loaded before, or a release list with nothing in it
        let failed = entries.is_none() && changelog_error(&query).is_some();
        if let Some(error) = changelog_error(&query).filter(|_| failed) {
            tracing::warn!("changelog failed to load: {error}");
        }
        let entries = entries.unwrap_or_default();
        if failed || entries.is_empty() {
            let (icon, tint, title, hint) = if failed {
                (
                    IconType::AlertTriangle,
                    colors::code_warn(),
                    t("oneclient.settings.changelog.error.title"),
                    t("oneclient.settings.changelog.error.hint"),
                )
            } else {
                (
                    IconType::RefreshCcw02,
                    colors::brand(),
                    t("oneclient.settings.changelog.none.title"),
                    t("oneclient.settings.changelog.none.hint"),
                )
            };
            return settings_page()
                .child(rect().width(Size::fill()).center().child(status_card(
                    icon,
                    tint,
                    title,
                    hint,
                    retry_button((move |()| query.invalidate()).into()),
                )))
                .into_element();
        }

        settings_page()
            .children(entries.into_iter().enumerate().map(|(i, entry)| {
                let current = entry.version == installed_version;
                ReleaseCard {
                    version: entry.version,
                    current,
                    body: entry.body,
                    initially_open: i == 0,
                }
                .into_element()
            }))
            .into_element()
    }
}

/// `ChevronDown` swung a quarter turn anticlockwise points right
const CHEVRON_CLOSED_DEG: f32 = -90.;

#[derive(PartialEq)]
struct ReleaseCard {
    version: String,
    current: bool,
    body: String,
    initially_open: bool,
}

impl Component for ReleaseCard {
    fn render(&self) -> impl IntoElement {
        let mut open = use_state(|| self.initially_open);
        let is_open = *open.read();

        // One chevron that swings so the arrow tracks the section instead of cutting to a different glyph
        let swing = use_animation_with_dependencies(&is_open, |conf, open| {
            conf.on_creation(OnCreation::Run);
            conf.on_change(OnChange::Rerun);
            let (from, to) = if *open {
                (CHEVRON_CLOSED_DEG, 0.)
            } else {
                (0., CHEVRON_CLOSED_DEG)
            };
            AnimNum::new(from, to)
                .time(180)
                .ease(Ease::Out)
                .function(Function::Cubic)
        });
        let chevron_deg = swing.get().value();

        let title = if self.current {
            tf("oneclient.settings.changelog.current", &[&self.version])
        } else {
            self.version.clone()
        };

        rect()
            .vertical()
            .width(Size::fill())
            .spacing(8.)
            .padding(Gaps::new_symmetric(12., 16.))
            .corner_radius(rounded(12.))
            .background(colors::card())
            .child(Pressable::new(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .cross_align(Alignment::Center)
                    .main_align(Alignment::SpaceBetween)
                    .cursor(CursorIcon::Pointer)
                    .on_press(move |_| {
                        let next = !*open.peek();
                        *open.write() = next;
                    })
                    .child(
                        label()
                            .text(title)
                            .font_size(text_size(18.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        Icon::new(IconType::ChevronDown)
                            .size(18.)
                            .rotate(chevron_deg),
                    ),
            ))
            .maybe_child(is_open.then(|| {
                if self.body.trim().is_empty() {
                    label()
                        .text(t("oneclient.settings.changelog.empty"))
                        .font_size(text_size(12.))
                        .color(colors::fg_secondary())
                        .into_element()
                } else {
                    Markdown::new(self.body.clone())
                        .width(Size::fill())
                        .style(MarkdownStyle {
                            color: colors::fg_primary(),
                            color_link: colors::code_info(),
                            color_code: colors::fg_primary(),
                            background_code: colors::component_bg(),
                            background_blockquote: colors::component_bg(),
                            border_blockquote: colors::brand(),
                            background_divider: colors::component_border(),
                            headings: [18., 16., 14., 13., 12., 12.],
                            paragraph_size: 12.,
                            code_font_size: 11.,
                            ..MarkdownStyle::default()
                        })
                        .into_element()
                }
            }))
            .into_element()
    }
}

inventory::submit! {
    SearchItem {
        id: "nav.changelog",
        icon: IconType::RefreshCcw02,
        title: "oneclient.layout.settings.tab.changelog",
        description: "oneclient.layout.search.nav.changelog.description",
        keywords: &["changelog", "release notes", "updates"],
        route: Route::SettingsChangelog {},
    }
}
