use freya::prelude::*;

use freya::router::RouterContext;

use crate::components::{Button, Icon, IconType, ScrollArea, centered_spinner};
use crate::hooks::{query_error, try_global_analytics, use_global_analytics};
use crate::i18n::t;
use crate::routes::Route;
use crate::theme::{colors, text_size};
use crate::view::app::settings::retry_button;
use crate::view::app::{analytics_body, analytics_empty};

#[derive(PartialEq)]
pub struct Stats;

impl Component for Stats {
    fn render(&self) -> impl IntoElement {
        let fullscreen = crate::hooks::use_fullscreen_workspaces();
        let query = use_global_analytics();
        let analytics = try_global_analytics(&query);
        // A failed query settles with no value; without this it would spin forever
        let failed = analytics.is_none() && query_error(&query).is_some();

        // Loading, failure and the empty state fill the page; only a real dashboard scrolls
        let analytics = match &analytics {
            None if failed => {
                return page(
                    error_state((move |()| query.invalidate()).into()),
                    fullscreen,
                );
            }
            None => return page(loading_state(), fullscreen),
            Some(a) if a.playtime.session_count == 0 => return page(empty_state(), fullscreen),
            Some(a) => a,
        };

        page(
            ScrollArea::new()
                .width(Size::fill())
                .height(Size::fill())
                .scrollbar_gutter(true)
                .auto_hide_scrollbar()
                .child(analytics_body(analytics))
                .into_element(),
            fullscreen,
        )
    }
}

fn page(body: Element, fullscreen: bool) -> Element {
    let width = Platform::get().current_window().root_size.read().width;
    let gutter = crate::layout::page_gutter(width);
    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::fill())
        .overflow(Overflow::Clip)
        .content(Content::Flex)
        .maybe(fullscreen, |el| {
            el.spacing(20.)
                .padding(Gaps::new(8., gutter, gutter, gutter))
                .child(
                    rect()
                        .vertical()
                        .spacing(4.)
                        .child(
                            label()
                                .text(t("oneclient.stats.title"))
                                .font_size(text_size(32.))
                                .font_weight(FontWeight::BOLD)
                                .color(colors::fg_primary()),
                        )
                        .child(
                            label()
                                .text(t("oneclient.stats.description"))
                                .font_size(text_size(13.))
                                .color(crate::view::app::settings::readable_secondary()),
                        ),
                )
        })
        .child(
            rect()
                .width(Size::fill())
                .height(Size::flex(1.))
                .child(body),
        )
        .into_element()
}

fn empty_state() -> Element {
    analytics_empty(
        t("oneclient.stats.empty.title"),
        t("oneclient.stats.empty.hint"),
        Button::new()
            .primary()
            .on_press(|_| {
                let _ = RouterContext::get().push(Route::Clusters {});
            })
            .child(Icon::new(IconType::Play).size(15.))
            .text(t("oneclient.stats.empty.action"))
            .into_element(),
    )
}

fn error_state(retry: EventHandler<()>) -> Element {
    super::analytics::analytics_message(
        IconType::AlertTriangle,
        colors::code_warn(),
        t("oneclient.stats.error.title"),
        t("oneclient.stats.error.hint"),
        retry_button(retry),
    )
}

fn loading_state() -> Element {
    centered_spinner(t("oneclient.stats.loading"))
}
