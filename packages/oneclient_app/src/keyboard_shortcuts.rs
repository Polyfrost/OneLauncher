//! App-wide keyboard shortcuts, read the same way in every window.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, Ordering};

use freya::prelude::*;
use oneclient_core::settings::{Keybind, LauncherSettings};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppShortcut {
    /// Ctrl/Cmd+,
    OpenSettings,
    /// Ctrl/Cmd+F or Ctrl/Cmd+L
    FocusSearch,
    /// Ctrl/Cmd+[
    Back,
    /// Ctrl/Cmd+]
    Forward,
    /// Ctrl/Cmd+Enter
    StartInstance,
    /// Ctrl/Cmd+.
    StopInstance,
    /// Ctrl/Cmd+I
    EditInstance,
    /// Ctrl/Cmd+1 to 4, the navbar's pages from the left
    Navbar(u8),
}

static CUSTOM: RwLock<BTreeMap<String, Keybind>> = RwLock::new(BTreeMap::new());
static RECORDING: AtomicBool = AtomicBool::new(false);
static HINTS: AtomicBool = AtomicBool::new(true);
static OFF: RwLock<BTreeSet<String>> = RwLock::new(BTreeSet::new());

/// Uses the keybinds and hint choice saved in settings from now on.
pub fn apply_keybind_settings(settings: &LauncherSettings) {
    HINTS.store(settings.keybind_hints, Ordering::Relaxed);
    if let Ok(mut off) = OFF.write()
        && *off != settings.keybinds_off
    {
        *off = settings.keybinds_off.clone();
    }
    if let Ok(mut current) = CUSTOM.write()
        && *current != settings.keybinds
    {
        *current = settings.keybinds.clone();
    }
}

/// While a keybind is being recorded, no shortcut fires.
pub fn set_recording(recording: bool) {
    RECORDING.store(recording, Ordering::Relaxed);
}

impl AppShortcut {
    /// The shortcuts with one keybind each, in the order settings lists them.
    pub const LISTED: [Self; 6] = [
        Self::OpenSettings,
        Self::Back,
        Self::Forward,
        Self::StartInstance,
        Self::StopInstance,
        Self::EditInstance,
    ];

    /// The name a changed keybind is saved under.
    pub fn id(self) -> &'static str {
        match self {
            Self::OpenSettings => "settings",
            Self::Back => "back",
            Self::Forward => "forward",
            Self::StartInstance => "start",
            Self::StopInstance => "stop",
            Self::EditInstance => "edit",
            Self::FocusSearch => "search",
            Self::Navbar(_) => FixedKeys::Navbar.id(),
            Self::InstanceTab(_) => FixedKeys::InstanceTabs.id(),
            Self::NextTab | Self::PreviousTab => FixedKeys::CycleTabs.id(),
        }
    }

    fn is_off(self) -> bool {
        OFF.read().is_ok_and(|off| off.contains(self.id()))
    }

    pub fn default_keybind(self) -> Option<Keybind> {
        default_keybind(self, primary())
    }

    /// The saved keybind, or the default one.
    pub fn keybind(self, custom: &BTreeMap<String, Keybind>) -> Option<Keybind> {
        custom
            .get(self.id())
            .cloned()
            .or_else(|| self.default_keybind())
    }
}

fn primary() -> Modifiers {
    if cfg!(target_os = "macos") {
        Modifiers::META
    } else {
        Modifiers::CONTROL
    }
}

fn with_modifiers(key: &str, modifiers: Modifiers) -> Keybind {
    Keybind {
        key: key.to_string(),
        ctrl: modifiers.contains(Modifiers::CONTROL),
        meta: modifiers.contains(Modifiers::META),
        alt: modifiers.contains(Modifiers::ALT),
        shift: modifiers.contains(Modifiers::SHIFT),
    }
}

fn default_keybind(shortcut: AppShortcut, primary: Modifiers) -> Option<Keybind> {
    let key = match shortcut {
        AppShortcut::OpenSettings => ",",
        AppShortcut::Back => "[",
        AppShortcut::Forward => "]",
        AppShortcut::StartInstance => "Enter",
        AppShortcut::StopInstance => ".",
        AppShortcut::EditInstance => "i",
        _ => return None,
    };
    Some(with_modifiers(key, primary))
}

/// The physical key's character, for layouts whose typed character is not plain ASCII.
fn code_char(code: Code) -> Option<char> {
    let name = format!("{code:?}");
    if let Some(letter) = name.strip_prefix("Key")
        && letter.len() == 1
    {
        return letter.chars().next().map(|c| c.to_ascii_lowercase());
    }
    if let Some(digit) = name.strip_prefix("Digit")
        && digit.len() == 1
    {
        return digit.chars().next();
    }
    Some(match code {
        Code::Comma => ',',
        Code::Period => '.',
        Code::BracketLeft => '[',
        Code::BracketRight => ']',
        Code::Slash => '/',
        Code::Backslash => '\\',
        Code::Semicolon => ';',
        Code::Quote => '\'',
        Code::Minus => '-',
        Code::Equal => '=',
        Code::Backquote => '`',
        _ => return None,
    })
}

/// The pressed key with the modifiers held, or nothing for a lone modifier.
/// The typed character decides, and the physical key stands in when that character is not plain ASCII.
pub fn pressed_keybind(key: &Key, code: Code, modifiers: Modifiers) -> Option<Keybind> {
    let name = match key {
        Key::Character(c) => {
            let mut chars = c.chars();
            match (chars.next(), chars.next()) {
                (Some(' '), None) => "Space".to_string(),
                (Some(ch), None) if ch.is_ascii_graphic() => ch.to_ascii_lowercase().to_string(),
                _ => code_char(code)?.to_string(),
            }
        }
        Key::Named(
            NamedKey::Shift
            | NamedKey::Control
            | NamedKey::Meta
            | NamedKey::Alt
            | NamedKey::AltGraph
            | NamedKey::Fn
            | NamedKey::FnLock
            | NamedKey::CapsLock
            | NamedKey::NumLock
            | NamedKey::Unidentified,
        ) => return None,
        Key::Named(named) => format!("{named:?}"),
    };
    Some(with_modifiers(&name, modifiers))
}

/// The number on the physical key, so every layout gets the same pages.
fn digit(code: Code) -> Option<u8> {
    let name = format!("{code:?}");
    name.strip_prefix("Digit")?
        .parse::<u8>()
        .ok()
        .filter(|n| (1..=4).contains(n))
}

/// Shortcuts held to a fixed key, which no setting changes.
fn fixed_shortcut(
    code: Code,
    held: Modifiers,
    primary: Modifiers,
) -> Option<AppShortcut> {
    let n = digit(code).filter(|n| *n <= 4)?;
    (held == primary).then_some(AppShortcut::Navbar(n))
}

fn find_shortcut(
    key: &Key,
    code: Code,
    modifiers: Modifiers,
    primary: Modifiers,
    custom: &BTreeMap<String, Keybind>,
) -> Option<AppShortcut> {
    let held =
        modifiers & (Modifiers::CONTROL | Modifiers::META | Modifiers::ALT | Modifiers::SHIFT);
    if let Some(fixed) = fixed_shortcut(code, held, primary) {
        return Some(fixed);
    }
    let pressed = pressed_keybind(key, code, held)?;
    let listed = AppShortcut::LISTED.into_iter().find(|shortcut| {
        custom
            .get(shortcut.id())
            .cloned()
            .or_else(|| default_keybind(*shortcut, primary))
            .as_ref()
            == Some(&pressed)
    });
    listed.or_else(|| {
        (pressed == with_modifiers("f", primary) || pressed == with_modifiers("l", primary))
            .then_some(AppShortcut::FocusSearch)
    })
}

/// `shortcut`'s keybind as shown to the user.
pub fn keybind_text(shortcut: AppShortcut) -> Option<String> {
    let custom = CUSTOM.read().ok()?;
    shortcut
        .keybind(&custom)
        .map(|keybind| keybind_label(&keybind))
}

/// The keybind to show for `shortcut` on buttons and tooltips, unless hints are off.
pub fn keybind_hint(shortcut: AppShortcut) -> Option<String> {
    if !HINTS.load(Ordering::Relaxed) || shortcut.is_off() {
        return None;
    }
    keybind_text(shortcut)
}

/// Shortcuts held to fixed keys, listed under Keybinds in settings by group.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FixedKeys {
    Navbar,
    InstanceTabs,
    CycleTabs,
}

impl FixedKeys {
    pub const ALL: [Self; 3] = [Self::Navbar, Self::InstanceTabs, Self::CycleTabs];

    /// The group a keybind belongs to, if it is one of the fixed keys.
    pub fn owning(keybind: &Keybind) -> Option<Self> {
        let primary = primary();
        let digit = keybind
            .key
            .parse::<u8>()
            .ok()
            .filter(|n| (1..=9).contains(n));
        if keybind.key == "Tab" && keybind.ctrl && !keybind.meta && !keybind.alt {
            Some(Self::CycleTabs)
        } else if digit.is_some()
            && *keybind == with_modifiers(&keybind.key, primary | Modifiers::ALT)
        {
            Some(Self::InstanceTabs)
        } else if digit.is_some_and(|n| n <= 4) && *keybind == with_modifiers(&keybind.key, primary)
        {
            Some(Self::Navbar)
        } else {
            None
        }
    }

    /// The name the group is turned off under.
    pub fn id(self) -> &'static str {
        match self {
            Self::Navbar => "navbar",
            Self::InstanceTabs => "instance_tabs",
            Self::CycleTabs => "cycle_tabs",
        }
    }

    pub fn label(self) -> String {
        let primary = primary();
        let keybind = match self {
            Self::Navbar => with_modifiers("1-4", primary),
            Self::InstanceTabs => with_modifiers("1-9", primary | Modifiers::ALT),
            Self::CycleTabs => with_modifiers("Tab", Modifiers::CONTROL),
        };
        keybind_label(&keybind)
    }
}

/// F1 to F35, which work with no modifier held.
fn is_function_key(key: &str) -> bool {
    key.strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=35).contains(&n))
}

/// A keybind needs Ctrl, Cmd or Alt, so plain typing never sets one off, unless it is an F key.
pub fn is_usable(keybind: &Keybind) -> bool {
    keybind.ctrl || keybind.meta || keybind.alt || is_function_key(&keybind.key)
}

/// The keybind as shown to the user, such as "⌘[" on macOS and "Ctrl+[" elsewhere.
pub fn keybind_label(keybind: &Keybind) -> String {
    let mac = cfg!(target_os = "macos");
    let key = match keybind.key.as_str() {
        "Enter" if mac => "\u{23ce}".to_string(),
        "ArrowLeft" => "\u{2190}".to_string(),
        "ArrowRight" => "\u{2192}".to_string(),
        "ArrowUp" => "\u{2191}".to_string(),
        "ArrowDown" => "\u{2193}".to_string(),
        "Backspace" if mac => "\u{232b}".to_string(),
        "Escape" => "Esc".to_string(),
        key if key.chars().count() == 1 => key.to_uppercase(),
        key => key.to_string(),
    };
    if mac {
        let mut out = String::new();
        for (held, symbol) in [
            (keybind.ctrl, "\u{2303}"),
            (keybind.alt, "\u{2325}"),
            (keybind.shift, "\u{21e7}"),
            (keybind.meta, "\u{2318}"),
        ] {
            if held {
                out.push_str(symbol);
            }
        }
        out + &key
    } else {
        let mut parts = Vec::new();
        for (held, name) in [
            (keybind.ctrl, "Ctrl"),
            (keybind.alt, "Alt"),
            (keybind.shift, "Shift"),
            (keybind.meta, "Win"),
        ] {
            if held {
                parts.push(name.to_string());
            }
        }
        parts.push(key);
        parts.join("+")
    }
}

fn keycap(key: String) -> Rect {
    rect()
        .padding(Gaps::new_symmetric(2., 6.))
        .corner_radius(crate::theme::rounded(5.))
        .child(
            label()
                .text(key)
                .font_size(crate::theme::text_size(12.))
                .font_weight(FontWeight::MEDIUM),
        )
}

/// A keycap with the Start Instance keybind for Launch buttons.
pub fn launch_hint() -> Option<Element> {
    let key = keybind_hint(AppShortcut::StartInstance)?;
    Some(
        keycap(key)
            .margin(Gaps::new(0., 0., 0., 6.))
            .background(Color::from_af32rgb(0.18, 255, 255, 255))
            .into_element(),
    )
}

/// A keycap with `shortcut`'s keybind for menu rows.
pub fn row_hint(shortcut: AppShortcut) -> Option<Element> {
    let key = keybind_hint(shortcut)?;
    Some(
        keycap(key)
            .background(crate::theme::colors::component_bg())
            .border(crate::ui::border_all_color(
                1.,
                crate::theme::colors::component_border(),
            ))
            .color(crate::theme::colors::fg_secondary())
            .into_element(),
    )
}

/// A tooltip with `shortcut`'s keybind after it.
pub fn with_hint(text: &str, shortcut: AppShortcut) -> String {
    match keybind_hint(shortcut) {
        Some(key) => crate::i18n::tf("oneclient.keybinds.hint.with_key", &[&text, &key]),
        None => text.to_string(),
    }
}

pub fn app_shortcut(key: &Key, code: Code, modifiers: Modifiers) -> Option<AppShortcut> {
    if RECORDING.load(Ordering::Relaxed) {
        return None;
    }
    let custom = CUSTOM.read().ok()?;
    find_shortcut(key, code, modifiers, primary(), &custom).filter(|shortcut| !shortcut.is_off())
}

#[cfg(test)]
mod tests {
    use super::*;

    const CMD: Modifiers = Modifiers::META;
    const CTRL: Modifiers = Modifiers::CONTROL;

    fn ch(c: &str) -> Key {
        Key::Character(c.into())
    }

    fn mac(key: Key, code: Code, modifiers: Modifiers) -> Option<AppShortcut> {
        find_shortcut(&key, code, modifiers, CMD, &BTreeMap::new())
    }

    fn pc(key: Key, code: Code, modifiers: Modifiers) -> Option<AppShortcut> {
        find_shortcut(&key, code, modifiers, CTRL, &BTreeMap::new())
    }

    #[test]
    fn only_the_primary_modifier_alone_counts() {
        for (key, code, shortcut) in [
            (",", Code::Comma, AppShortcut::OpenSettings),
            ("f", Code::KeyF, AppShortcut::FocusSearch),
            ("L", Code::KeyL, AppShortcut::FocusSearch),
            ("[", Code::BracketLeft, AppShortcut::Back),
            ("]", Code::BracketRight, AppShortcut::Forward),
            (".", Code::Period, AppShortcut::StopInstance),
            ("i", Code::KeyI, AppShortcut::EditInstance),
        ] {
            assert_eq!(
                mac(ch(key), code, CMD | Modifiers::CAPS_LOCK),
                Some(shortcut)
            );
            assert_eq!(pc(ch(key), code, CTRL), Some(shortcut));
            assert_eq!(mac(ch(key), code, CTRL), None);
            assert_eq!(pc(ch(key), code, CTRL | Modifiers::ALT), None);
            assert_eq!(pc(ch(key), code, Modifiers::empty()), None);
        }
    }

    #[test]
    fn the_layout_decides_not_the_physical_key() {
        assert_eq!(
            mac(ch(","), Code::KeyM, CMD),
            Some(AppShortcut::OpenSettings)
        );
        assert_eq!(mac(ch("u"), Code::KeyF, CMD), None);
    }

    #[test]
    fn unusable_characters_fall_back_to_the_physical_key() {
        for typed in ["а", "\u{6}"] {
            assert_eq!(
                pc(ch(typed), Code::KeyF, CTRL),
                Some(AppShortcut::FocusSearch)
            );
        }
    }

    #[test]
    fn enter_starts_an_instance() {
        let enter = Key::Named(NamedKey::Enter);
        assert_eq!(
            mac(enter.clone(), Code::Enter, CMD),
            Some(AppShortcut::StartInstance)
        );
        assert_eq!(mac(enter.clone(), Code::Enter, Modifiers::empty()), None);
        assert_eq!(mac(enter, Code::Enter, CMD | Modifiers::SHIFT), None);
    }

    #[test]
    fn the_number_keys_pick_a_navbar_page_on_any_layout() {
        assert_eq!(
            mac(ch("1"), Code::Digit1, CMD),
            Some(AppShortcut::Navbar(1))
        );
        assert_eq!(
            pc(ch("&"), Code::Digit1, CTRL),
            Some(AppShortcut::Navbar(1))
        );
        assert_eq!(
            pc(ch("4"), Code::Digit4, CTRL),
            Some(AppShortcut::Navbar(4))
        );
        assert_eq!(pc(ch("5"), Code::Digit5, CTRL), None);
        assert_eq!(pc(ch("1"), Code::Digit1, Modifiers::empty()), None);
    }
    #[test]
    fn a_changed_keybind_replaces_the_default() {
        let f8 = Key::Named(NamedKey::F8);
        let custom = BTreeMap::from([(
            "start".to_string(),
            pressed_keybind(&f8, Code::F8, Modifiers::empty()).unwrap(),
        )]);
        assert_eq!(
            find_shortcut(&f8, Code::F8, Modifiers::empty(), CMD, &custom),
            Some(AppShortcut::StartInstance)
        );
        assert_eq!(
            find_shortcut(&Key::Named(NamedKey::Enter), Code::Enter, CMD, CMD, &custom),
            None
        );
    }

    #[test]
    fn a_keybind_needs_a_modifier_or_an_f_key() {
        let usable = |key: Key, code: Code, modifiers: Modifiers| {
            is_usable(&pressed_keybind(&key, code, modifiers).unwrap())
        };
        assert!(usable(
            Key::Named(NamedKey::F4),
            Code::F4,
            Modifiers::empty()
        ));
        assert!(usable(ch("k"), Code::KeyK, Modifiers::ALT));
        assert!(usable(ch("k"), Code::KeyK, CTRL | Modifiers::SHIFT));
        assert!(!usable(ch("k"), Code::KeyK, Modifiers::empty()));
        assert!(!usable(ch("k"), Code::KeyK, Modifiers::SHIFT));
        assert!(!usable(
            Key::Named(NamedKey::Enter),
            Code::Enter,
            Modifiers::SHIFT
        ));
        assert_eq!(
            pressed_keybind(
                &Key::Named(NamedKey::Shift),
                Code::ShiftLeft,
                Modifiers::SHIFT
            ),
            None
        );
    }
}
