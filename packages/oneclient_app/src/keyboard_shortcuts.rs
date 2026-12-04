//! App-wide keyboard shortcuts, read the same way in every window.

use freya::prelude::*;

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

/// The typed character decides, and the physical key stands in when that character is not plain ASCII.
pub fn app_shortcut(
    key: &Key,
    code: Code,
    modifiers: Modifiers,
    primary: Modifiers,
) -> Option<AppShortcut> {
    let held =
        modifiers & (Modifiers::CONTROL | Modifiers::META | Modifiers::ALT | Modifiers::SHIFT);
    if held != primary {
        return None;
    }
    let digit = match code {
        Code::Digit1 => Some(1),
        Code::Digit2 => Some(2),
        Code::Digit3 => Some(3),
        Code::Digit4 => Some(4),
        _ => None,
    };
    if let Some(n) = digit {
        return Some(AppShortcut::Navbar(n));
    }
    let typed = match key {
        Key::Character(c) => {
            let mut chars = c.chars();
            match (chars.next(), chars.next()) {
                (Some(ch), None) if ch.is_ascii_graphic() => Some(ch.to_ascii_lowercase()),
                _ => None,
            }
        }
        Key::Named(NamedKey::Enter) => return Some(AppShortcut::StartInstance),
        _ => return None,
    };
    let typed = typed.or(match code {
        Code::Comma => Some(','),
        Code::KeyF => Some('f'),
        Code::KeyL => Some('l'),
        Code::BracketLeft => Some('['),
        Code::BracketRight => Some(']'),
        Code::Period => Some('.'),
        Code::KeyI => Some('i'),
        _ => None,
    })?;
    match typed {
        ',' => Some(AppShortcut::OpenSettings),
        'f' | 'l' => Some(AppShortcut::FocusSearch),
        '[' => Some(AppShortcut::Back),
        ']' => Some(AppShortcut::Forward),
        '.' => Some(AppShortcut::StopInstance),
        'i' => Some(AppShortcut::EditInstance),
        _ => None,
    }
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
        app_shortcut(&key, code, modifiers, CMD)
    }

    fn pc(key: Key, code: Code, modifiers: Modifiers) -> Option<AppShortcut> {
        app_shortcut(&key, code, modifiers, CTRL)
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
            assert_eq!(mac(ch(key), code, CMD | Modifiers::CAPS_LOCK), Some(shortcut));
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
        assert_eq!(mac(ch("1"), Code::Digit1, CMD), Some(AppShortcut::Navbar(1)));
        assert_eq!(pc(ch("&"), Code::Digit1, CTRL), Some(AppShortcut::Navbar(1)));
        assert_eq!(pc(ch("4"), Code::Digit4, CTRL), Some(AppShortcut::Navbar(4)));
        assert_eq!(pc(ch("5"), Code::Digit5, CTRL), None);
        assert_eq!(pc(ch("1"), Code::Digit1, Modifiers::empty()), None);
    }
}
