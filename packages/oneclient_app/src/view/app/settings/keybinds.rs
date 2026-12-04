use freya::prelude::*;

use super::{section_header, settings_page, settings_row};
use crate::Route;
use crate::components::IconType;
use crate::i18n::t;
use crate::keyboard_shortcuts::{AppShortcut, FixedKeys, keybind_text};
use crate::layout::SearchItem;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

#[derive(PartialEq)]
pub struct SettingsKeybinds;

impl Component for SettingsKeybinds {
    fn render(&self) -> impl IntoElement {
        settings_page()
            .child(section_header(t(
                "oneclient.settings.keybinds.section.keybinds",
            )))
            .children(AppShortcut::LISTED.map(|shortcut| {
                let (icon, title, description) = shortcut_text(shortcut);
                settings_row(
                    icon,
                    t(title),
                    t(description),
                    keycap(keybind_text(shortcut).unwrap_or_default()),
                )
                .into_element()
            }))
            .children(FixedKeys::ALL.map(|keys| {
                let (icon, title, description) = fixed_text(keys);
                settings_row(icon, t(title), t(description), keycap(keys.label())).into_element()
            }))
            .into_element()
    }
}

fn keycap(text: String) -> impl IntoElement {
    rect()
        .padding(Gaps::new_symmetric(6., 12.))
        .corner_radius(rounded(6.))
        .background(colors::component_bg())
        .border(border_all_color(1., colors::component_border()))
        .child(
            label()
                .text(text)
                .font_size(text_size(14.))
                .color(colors::fg_primary()),
        )
}

pub fn shortcut_text(shortcut: AppShortcut) -> (IconType, &'static str, &'static str) {
    match shortcut {
        AppShortcut::Back => (
            IconType::ArrowLeft,
            "oneclient.settings.keybinds.back.title",
            "oneclient.settings.keybinds.back.description",
        ),
        AppShortcut::Forward => (
            IconType::ArrowRight,
            "oneclient.settings.keybinds.forward.title",
            "oneclient.settings.keybinds.forward.description",
        ),
        AppShortcut::StartInstance => (
            IconType::Play,
            "oneclient.settings.keybinds.start.title",
            "oneclient.settings.keybinds.start.description",
        ),
        AppShortcut::StopInstance => (
            IconType::Square,
            "oneclient.settings.keybinds.stop.title",
            "oneclient.settings.keybinds.stop.description",
        ),
        AppShortcut::EditInstance => (
            IconType::Pencil01,
            "oneclient.settings.keybinds.edit.title",
            "oneclient.settings.keybinds.edit.description",
        ),
        _ => (
            IconType::Settings02,
            "oneclient.settings.keybinds.settings.title",
            "oneclient.settings.keybinds.settings.description",
        ),
    }
}

fn fixed_text(keys: FixedKeys) -> (IconType, &'static str, &'static str) {
    match keys {
        FixedKeys::Navbar => (
            IconType::LayoutTop,
            "oneclient.settings.keybinds.navbar.title",
            "oneclient.settings.keybinds.navbar.description",
        ),
        FixedKeys::InstanceTabs => (
            IconType::LayersThree01,
            "oneclient.settings.keybinds.instance_tabs.title",
            "oneclient.settings.keybinds.instance_tabs.description",
        ),
        FixedKeys::CycleTabs => (
            IconType::ChevronsRight,
            "oneclient.settings.keybinds.cycle_tabs.title",
            "oneclient.settings.keybinds.cycle_tabs.description",
        ),
    }
}

inventory::submit! {
    SearchItem {
        id: "keybinds.list",
        icon: IconType::Keyboard01,
        title: "oneclient.layout.settings.tab.keybinds",
        description: "oneclient.layout.search.keybinds.list.description",
        keywords: &["keybinds", "shortcuts", "hotkeys", "keyboard", "keys"],
        route: Route::SettingsKeybinds {},
    }
}
