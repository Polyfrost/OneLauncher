use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_core::settings::{DEFAULT_LIVE_LOG_LINES, LauncherSettings};

use super::{first_section_header, settings_page};
use crate::Route;
use crate::components::{IconType, TextInput, link_button, toggle, validate_number};
use crate::hooks::{
    BROWSER_COMPAT_DEFAULT, use_browser_compat, use_dispatch, use_settings_snapshot,
};
use crate::i18n::t;
use crate::layout::SearchItem;
use crate::view::app::settings::{resettable, section_header, settings_row};
use crate::view::console::open_log_console;

#[derive(PartialEq)]
pub struct SettingsDeveloper;

impl Component for SettingsDeveloper {
    fn render(&self) -> impl IntoElement {
        super::use_reset_column();
        let settings = use_settings_snapshot().settings;
        let defaults = LauncherSettings::default();
        let dispatch = use_dispatch();
        let lines_dispatch = dispatch.clone();
        let nightly_dispatch = dispatch.clone();

        let log_debug = use_state({
            let v = settings.log_debug;
            move || v
        });

        let hide_title_bar_buttons = use_state({
            let v = settings.hide_title_bar_buttons;
            move || v
        });

        let mut first = use_state(|| true);
        use_side_effect(move || {
            let debug = *log_debug.read();
            let hide_buttons = *hide_title_bar_buttons.read();
            if *first.peek() {
                first.set(false);
                return;
            }
            dispatch.edit_settings(|settings| {
                settings.log_debug = debug;
                settings.hide_title_bar_buttons = hide_buttons;
            });
        });

        let log_lines = use_state({
            let v = settings.live_log_lines.to_string();
            move || v
        });
        let mut first_lines = use_state(|| true);
        use_side_effect(move || {
            let raw = log_lines.read().clone();
            if *first_lines.peek() {
                first_lines.set(false);
                return;
            }
            let Ok(lines) = raw.trim().parse::<u32>() else {
                return;
            };
            lines_dispatch.edit_settings(|settings| settings.live_log_lines = lines as usize);
        });

        let nightly_bundles = use_state({
            let v = settings.nightly_bundles;
            move || v
        });
        let mut first_nightly = use_state(|| true);
        use_side_effect(move || {
            let enabled = *nightly_bundles.read();
            if *first_nightly.peek() {
                first_nightly.set(false);
                return;
            }
            nightly_dispatch.set_nightly_bundles(enabled);
        });

        let browser_compat = use_browser_compat();

        settings_page()
            .child(first_section_header(t(
                "oneclient.settings.developer.section.browser",
            )))
            .child(settings_row(
                IconType::SearchMd,
                t("oneclient.settings.developer.compat_only.title"),
                t("oneclient.settings.developer.compat_only.description"),
                resettable(
                    toggle(browser_compat),
                    browser_compat,
                    BROWSER_COMPAT_DEFAULT,
                ),
            ))
            .child(section_header(t(
                "oneclient.settings.developer.section.dev_tools",
            )))
            .child(settings_row(
                IconType::File02,
                t("oneclient.settings.developer.log_debug.title"),
                t("oneclient.settings.developer.log_debug.description"),
                resettable(toggle(log_debug), log_debug, defaults.log_debug),
            ))
            .child(settings_row(
                IconType::Terminal,
                t("oneclient.settings.developer.live_log_lines.title"),
                t("oneclient.settings.developer.live_log_lines.description"),
                resettable(
                    TextInput::new(log_lines)
                        .placeholder(DEFAULT_LIVE_LOG_LINES.to_string())
                        .on_validate(validate_number)
                        .text_align(TextAlign::Center)
                        .width(Size::px(110.)),
                    log_lines,
                    defaults.live_log_lines.to_string(),
                ),
            ))
            .child(settings_row(
                IconType::Moon01,
                t("oneclient.settings.developer.nightly_bundles.title"),
                t("oneclient.settings.developer.nightly_bundles.description"),
                resettable(
                    toggle(nightly_bundles),
                    nightly_bundles,
                    defaults.nightly_bundles,
                ),
            ))
            .child(settings_row(
                IconType::X,
                t("oneclient.settings.developer.hide_title_bar_buttons.title"),
                t("oneclient.settings.developer.hide_title_bar_buttons.description"),
                resettable(
                    toggle(hide_title_bar_buttons),
                    hide_title_bar_buttons,
                    defaults.hide_title_bar_buttons,
                ),
            ))
            .child(settings_row(
                IconType::Terminal,
                t("oneclient.settings.developer.log_console.title"),
                t("oneclient.settings.developer.log_console.description"),
                link_button().on_press(move |_| open_log_console()),
            ))
            .child(settings_row(
                IconType::CodeSnippet02,
                t("oneclient.settings.developer.debug_page.title"),
                t("oneclient.settings.developer.debug_page.description"),
                link_button().on_press(move |_| {
                    let _ = RouterContext::get().push(Route::Debug {});
                }),
            ))
            .into_element()
    }
}

inventory::submit! {
    SearchItem {
        id: "developer.compat_only",
        icon: IconType::SearchMd,
        title: "oneclient.settings.developer.compat_only.title",
        description: "oneclient.layout.search.developer.compat_only.description",
        keywords: &["browser", "compat", "filter"],
        route: Route::SettingsDeveloper {},
    }
}

inventory::submit! {
    SearchItem {
        id: "developer.log_debug",
        icon: IconType::File02,
        title: "oneclient.settings.developer.log_debug.title",
        description: "oneclient.layout.search.developer.log_debug.description",
        keywords: &["debug", "logs", "logging"],
        route: Route::SettingsDeveloper {},
    }
}

inventory::submit! {
    SearchItem {
        id: "developer.live_log_lines",
        icon: IconType::Terminal,
        title: "oneclient.settings.developer.live_log_lines.title",
        description: "oneclient.settings.developer.live_log_lines.description",
        keywords: &["log", "memory", "lines", "ram", "game log"],
        route: Route::SettingsDeveloper {},
    }
}

inventory::submit! {
    SearchItem {
        id: "developer.nightly_bundles",
        icon: IconType::Moon01,
        title: "oneclient.settings.developer.nightly_bundles.title",
        description: "oneclient.layout.search.developer.nightly_bundles.description",
        keywords: &["nightly", "stable", "bundles", "channel", "datastorage"],
        route: Route::SettingsDeveloper {},
    }
}

inventory::submit! {
    SearchItem {
        id: "developer.hide_title_bar_buttons",
        icon: IconType::X,
        title: "oneclient.settings.developer.hide_title_bar_buttons.title",
        description: "oneclient.settings.developer.hide_title_bar_buttons.description",
        keywords: &["window", "buttons", "titlebar", "minimize", "close", "tiling"],
        route: Route::SettingsDeveloper {},
    }
}

inventory::submit! {
    SearchItem {
        id: "developer.debug_page",
        icon: IconType::CodeSnippet02,
        title: "oneclient.settings.developer.debug_page.title",
        description: "oneclient.layout.search.developer.debug_page.description",
        keywords: &["debug", "page", "devtools", "developer"],
        route: Route::SettingsDeveloper {},
    }
}

inventory::submit! {
    SearchItem {
        id: "developer.log_console",
        icon: IconType::Terminal,
        title: "oneclient.settings.developer.log_console.title",
        description: "oneclient.settings.developer.log_console.description",
        keywords: &["log", "console", "logs", "output"],
        route: Route::SettingsDeveloper {},
    }
}
