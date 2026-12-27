use freya::prelude::*;

use super::{first_section_header, settings_control_width, settings_page};
use crate::Route;
use crate::components::{IconType, TextInput};
use crate::hooks::{use_dispatch, use_settings_snapshot};
use crate::i18n::t;
use crate::layout::SearchItem;
use crate::view::app::settings::{resettable, section_header, settings_row};

fn normalize(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[derive(PartialEq)]
pub struct SettingsApis;

impl Component for SettingsApis {
    fn render(&self) -> impl IntoElement {
        super::use_reset_column();
        let settings = use_settings_snapshot().settings;
        let dispatch = use_dispatch();

        let modrinth_key = use_state({
            let v = settings.modrinth_api_key.clone().unwrap_or_default();
            move || v
        });
        let curseforge_key = use_state({
            let v = settings.curseforge_api_key.clone().unwrap_or_default();
            move || v
        });
        let custom_api_endpoint = use_state({
            let v = settings.custom_api_endpoint.clone().unwrap_or_default();
            move || v
        });
        let custom_meta_url_base = use_state({
            let v = settings.custom_meta_url_base.clone().unwrap_or_default();
            move || v
        });
        let custom_plus_endpoint = use_state({
            let v = settings.custom_plus_endpoint.clone().unwrap_or_default();
            move || v
        });

        let mut first = use_state(|| true);
        use_side_effect(move || {
            let modrinth = modrinth_key.read().clone();
            let curseforge = curseforge_key.read().clone();
            let endpoint = custom_api_endpoint.read().clone();
            let meta_url_base = custom_meta_url_base.read().clone();
            let plus_endpoint = custom_plus_endpoint.read().clone();
            if *first.peek() {
                first.set(false);
                return;
            }
            dispatch.edit_settings(|settings| {
                settings.modrinth_api_key = normalize(&modrinth);
                settings.curseforge_api_key = normalize(&curseforge);
                settings.custom_api_endpoint = normalize(&endpoint);
                settings.custom_meta_url_base = normalize(&meta_url_base);
                settings.custom_plus_endpoint = normalize(&plus_endpoint);
            });
        });

        settings_page()
            .child(first_section_header(t(
                "oneclient.settings.apis.section.providers",
            )))
            .child(settings_row(
                IconType::Key01,
                "Modrinth",
                t("oneclient.settings.apis.modrinth_key.description"),
                resettable(
                    TextInput::new(modrinth_key)
                        .placeholder(t("oneclient.common.optional"))
                        .width(settings_control_width()),
                    modrinth_key,
                    String::new(),
                ),
            ))
            .child(settings_row(
                IconType::Key01,
                "CurseForge",
                t("oneclient.settings.apis.curseforge_key.description"),
                resettable(
                    TextInput::new(curseforge_key)
                        .placeholder(t("oneclient.common.optional"))
                        .width(settings_control_width()),
                    curseforge_key,
                    String::new(),
                ),
            ))
            .child(section_header(t(
                "oneclient.settings.apis.section.advanced",
            )))
            .child(settings_row(
                IconType::Globe01,
                t("oneclient.settings.apis.custom_endpoint.title"),
                t("oneclient.settings.apis.custom_endpoint.description"),
                resettable(
                    TextInput::new(custom_api_endpoint)
                        .placeholder(t("oneclient.common.default"))
                        .width(settings_control_width()),
                    custom_api_endpoint,
                    String::new(),
                ),
            ))
            .child(settings_row(
                IconType::Globe01,
                t("oneclient.settings.apis.meta_url_base.title"),
                t("oneclient.settings.apis.meta_url_base.description"),
                resettable(
                    TextInput::new(custom_meta_url_base)
                        .placeholder(t("oneclient.common.default"))
                        .width(settings_control_width()),
                    custom_meta_url_base,
                    String::new(),
                ),
            ))
            .child(settings_row(
                IconType::Globe01,
                t("oneclient.settings.apis.custom_plus_endpoint.title"),
                t("oneclient.settings.apis.custom_plus_endpoint.description"),
                resettable(
                    TextInput::new(custom_plus_endpoint)
                        .placeholder(t("oneclient.common.default"))
                        .width(settings_control_width()),
                    custom_plus_endpoint,
                    String::new(),
                ),
            ))
            .into_element()
    }
}

inventory::submit! {
    SearchItem {
        id: "apis.modrinth_key",
        icon: IconType::Key01,
        title: "oneclient.layout.search.apis.modrinth_key.title",
        description: "oneclient.settings.apis.modrinth_key.description",
        keywords: &["modrinth", "token", "api key", "pat"],
        route: Route::SettingsApis {},
    }
}

inventory::submit! {
    SearchItem {
        id: "apis.curseforge_key",
        icon: IconType::Key01,
        title: "oneclient.layout.search.apis.curseforge_key.title",
        description: "oneclient.settings.apis.curseforge_key.description",
        keywords: &["curseforge", "api key"],
        route: Route::SettingsApis {},
    }
}

inventory::submit! {
    SearchItem {
        id: "apis.custom_endpoint",
        icon: IconType::Globe01,
        title: "oneclient.settings.apis.custom_endpoint.title",
        description: "oneclient.settings.apis.custom_endpoint.description",
        keywords: &["endpoint", "api", "backend", "url"],
        route: Route::SettingsApis {},
    }
}

inventory::submit! {
    SearchItem {
        id: "apis.custom_plus_endpoint",
        icon: IconType::Globe01,
        title: "oneclient.settings.apis.custom_plus_endpoint.title",
        description: "oneclient.settings.apis.custom_plus_endpoint.description",
        keywords: &["endpoint", "poly+", "plus", "chat", "staging", "url"],
        route: Route::SettingsApis {},
    }
}

inventory::submit! {
    SearchItem {
        id: "apis.meta_url_base",
        icon: IconType::Globe01,
        title: "oneclient.settings.apis.meta_url_base.title",
        description: "oneclient.settings.apis.meta_url_base.description",
        keywords: &["meta", "metadata", "url", "mirror", "versions"],
        route: Route::SettingsApis {},
    }
}
