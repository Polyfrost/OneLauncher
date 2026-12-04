use freya::prelude::*;

use oneclient_core::settings::{Keybind, LauncherSettings};

use super::{resettable, section_header, settings_page, settings_row};
use crate::Route;
use crate::components::{Button, IconType, toggle};
use crate::hooks::{use_dispatch, use_overlay_claim_when, use_settings_snapshot};
use crate::i18n::{t, tf};
use crate::keyboard_shortcuts::{
    AppShortcut, FixedKeys, is_usable, keybind_label, pressed_keybind, set_recording,
};
use crate::layout::SearchItem;
use crate::theme::{colors, text_size};

#[derive(PartialEq)]
pub struct SettingsKeybinds;

impl Component for SettingsKeybinds {
    fn render(&self) -> impl IntoElement {
        let settings = use_settings_snapshot().settings;
        let dispatch = use_dispatch();
        let hints = use_state({
            let v = settings.keybind_hints;
            move || v
        });
        let mut first = use_state(|| true);
        use_side_effect(move || {
            let hints = *hints.read();
            if *first.peek() {
                first.set(false);
                return;
            }
            dispatch.edit_settings(|next| next.keybind_hints = hints);
        });

        settings_page()
            .child(section_header(t(
                "oneclient.settings.keybinds.section.general",
            )))
            .child(settings_row(
                IconType::InfoCircle,
                t("oneclient.settings.keybinds.hints.title"),
                t("oneclient.settings.keybinds.hints.description"),
                resettable(
                    toggle(hints),
                    hints,
                    LauncherSettings::default().keybind_hints,
                ),
            ))
            .child(section_header(t(
                "oneclient.settings.keybinds.section.keybinds",
            )))
            .children(AppShortcut::LISTED.map(|shortcut| KeybindRow { shortcut }.into_element()))
            .children(FixedKeys::ALL.map(|keys| FixedRow { keys }.into_element()))
            .into_element()
    }
}

/// Turns one keybind off or back on, keeping its keys.
#[derive(PartialEq)]
struct EnabledSwitch {
    id: &'static str,
}

impl Component for EnabledSwitch {
    fn render(&self) -> impl IntoElement {
        let id = self.id;
        let settings = use_settings_snapshot().settings;
        let dispatch = use_dispatch();
        let on = use_state({
            let v = !settings.keybinds_off.contains(id);
            move || v
        });
        let mut first = use_state(|| true);
        use_side_effect(move || {
            let on = *on.read();
            if *first.peek() {
                first.set(false);
                return;
            }
            dispatch.edit_settings(|next| {
                if on {
                    next.keybinds_off.remove(id);
                } else {
                    next.keybinds_off.insert(id.to_string());
                }
            });
        });
        toggle(on)
    }
}

#[derive(PartialEq)]
struct KeybindRow {
    shortcut: AppShortcut,
}

impl Component for KeybindRow {
    fn render(&self) -> impl IntoElement {
        let shortcut = self.shortcut;
        let settings = use_settings_snapshot().settings;
        let dispatch = use_dispatch();

        let custom = use_state({
            let v = settings.keybinds.get(shortcut.id()).cloned();
            move || v
        });
        let mut first = use_state(|| true);
        use_side_effect(move || {
            let value = custom.read().clone();
            if *first.peek() {
                first.set(false);
                return;
            }
            dispatch.edit_settings(|next| match value {
                Some(keybind) => {
                    next.keybinds.insert(shortcut.id().to_string(), keybind);
                }
                None => {
                    next.keybinds.remove(shortcut.id());
                }
            });
        });

        let mut recording = use_state(|| false);
        let mut problem = use_state(|| None::<String>);
        let mut area = use_state(Area::default);
        let is_recording = *recording.read();
        // Escape and every shortcut belong to the recorder until it is done
        use_overlay_claim_when(is_recording);
        let was_recording = use_hook(|| std::rc::Rc::new(std::cell::Cell::new(false)));
        if was_recording.replace(is_recording) != is_recording {
            set_recording(is_recording);
        }
        use_drop(move || {
            if *recording.peek() {
                set_recording(false);
            }
        });

        let others = settings.keybinds.clone();
        let mut custom_on_key = custom;
        let on_key = move |e: Event<KeyboardEventData>| {
            if !*recording.peek() {
                return;
            }
            e.prevent_default();
            if e.key == Key::Named(NamedKey::Escape) && e.modifiers.is_empty() {
                problem.set(None);
                recording.set(false);
                return;
            }
            let Some(pressed) = pressed_keybind(&e.key, e.code, e.modifiers) else {
                return;
            };
            if !is_usable(&pressed) {
                problem.set(Some(
                    t("oneclient.settings.keybinds.needs_modifier").to_string(),
                ));
                return;
            }
            let taken = AppShortcut::LISTED
                .into_iter()
                .find(|other| {
                    *other != shortcut && other.keybind(&others).as_ref() == Some(&pressed)
                })
                .map(|other| shortcut_text(other).1)
                .or_else(|| FixedKeys::owning(&pressed).map(|keys| fixed_text(keys).1));
            if let Some(title) = taken {
                problem.set(Some(tf("oneclient.settings.keybinds.taken", &[&t(title)])));
                return;
            }
            problem.set(None);
            recording.set(false);
            custom_on_key
                .set((Some(&pressed) != shortcut.default_keybind().as_ref()).then_some(pressed));
        };

        let current: Keybind = custom
            .read()
            .clone()
            .or_else(|| shortcut.default_keybind())
            .unwrap_or_default();
        let keycap = Button::new()
            .secondary()
            .small()
            .width(Size::px(104.))
            .tooltip(t("oneclient.settings.keybinds.change"))
            .on_press(move |_| {
                problem.set(None);
                let next = !*recording.peek();
                recording.set(next);
            })
            .text(if is_recording {
                t("oneclient.settings.keybinds.recording").to_string()
            } else {
                keybind_label(&current)
            });

        let trailing = rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(10.)
            .on_global_key_down(on_key)
            .on_sized(move |e: Event<SizedEventData>| area.set_if_modified(e.area))
            // A click anywhere else stops recording, as Esc does
            .on_global_pointer_down(move |e: Event<PointerEventData>| {
                let at = e.data().global_location();
                let (x, y) = (at.x as f32, at.y as f32);
                let inside = area.peek().min_x() <= x
                    && x <= area.peek().max_x()
                    && area.peek().min_y() <= y
                    && y <= area.peek().max_y();
                if *recording.peek() && !inside {
                    problem.set(None);
                    recording.set(false);
                }
            })
            .maybe_child(problem.read().clone().map(|message| {
                label()
                    .text(message)
                    .font_size(text_size(12.))
                    .color(colors::danger())
            }))
            .child(resettable(keycap, custom, None))
            .child(EnabledSwitch { id: shortcut.id() });

        let (icon, title, description) = shortcut_text(shortcut);
        settings_row(icon, t(title), t(description), trailing)
    }
}

/// Keys that stay as they are, shown like the others so the column lines up.
#[derive(PartialEq)]
struct FixedRow {
    keys: FixedKeys,
}

impl Component for FixedRow {
    fn render(&self) -> impl IntoElement {
        let keys = self.keys;
        let fixed = use_state(|| ());
        let keycap = Button::new()
            .secondary()
            .small()
            .width(Size::px(104.))
            .text(keys.label());
        let trailing = rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(10.)
            .child(resettable(keycap, fixed, ()))
            .child(EnabledSwitch { id: keys.id() });
        let (icon, title, description) = fixed_text(keys);
        settings_row(icon, t(title), t(description), trailing)
    }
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

inventory::submit! {
    SearchItem {
        id: "keybinds.hints",
        icon: IconType::InfoCircle,
        title: "oneclient.settings.keybinds.hints.title",
        description: "oneclient.settings.keybinds.hints.description",
        keywords: &["keybinds", "shortcuts", "hints", "tooltip"],
        route: Route::SettingsKeybinds {},
    }
}
