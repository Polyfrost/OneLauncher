//! Key names between LWJGL 2's (`KEY_V`, Lunar), GLFW codes (Dawn) and the
//! `key.keyboard.v` translation keys OneConfig and modern Minecraft save

/// `KEY_V` → `key.keyboard.v`; `None` for unbound or unknown keys
pub(super) fn from_lwjgl(name: &str) -> Option<String> {
    let name = name.trim().strip_prefix("KEY_")?;
    let mapped = match name {
        "NONE" | "SCROLL" | "" => return None,
        "LCONTROL" => "left.control",
        "RCONTROL" => "right.control",
        "LSHIFT" => "left.shift",
        "RSHIFT" => "right.shift",
        "LMENU" => "left.alt",
        "RMENU" => "right.alt",
        "LMETA" => "left.win",
        "RMETA" => "right.win",
        "RETURN" => "enter",
        "BACK" => "backspace",
        "ESCAPE" => "escape",
        "SPACE" => "space",
        "TAB" => "tab",
        "CAPITAL" => "caps.lock",
        "GRAVE" => "grave.accent",
        "MINUS" => "minus",
        "EQUALS" => "equal",
        "LBRACKET" => "left.bracket",
        "RBRACKET" => "right.bracket",
        "BACKSLASH" => "backslash",
        "SEMICOLON" => "semicolon",
        "APOSTROPHE" => "apostrophe",
        "COMMA" => "comma",
        "PERIOD" => "period",
        "SLASH" => "slash",
        "UP" => "up",
        "DOWN" => "down",
        "LEFT" => "left",
        "RIGHT" => "right",
        "INSERT" => "insert",
        "DELETE" => "delete",
        "HOME" => "home",
        "END" => "end",
        "PRIOR" => "page.up",
        "NEXT" => "page.down",
        "MULTIPLY" => "keypad.multiply",
        "ADD" => "keypad.add",
        "SUBTRACT" => "keypad.subtract",
        "DECIMAL" => "keypad.decimal",
        "DIVIDE" => "keypad.divide",
        "NUMPADENTER" => "keypad.enter",
        other => {
            if let Some(n) = other.strip_prefix("NUMPAD")
                && n.len() == 1
                && n.chars().all(|c| c.is_ascii_digit())
            {
                return Some(format!("key.keyboard.keypad.{n}"));
            }
            if let Some(n) = other.strip_prefix('F')
                && n.parse::<u8>().is_ok_and(|n| (1..=25).contains(&n))
            {
                return Some(format!("key.keyboard.f{n}"));
            }
            if other.len() == 1 && other.chars().all(|c| c.is_ascii_alphanumeric()) {
                return Some(format!("key.keyboard.{}", other.to_ascii_lowercase()));
            }
            return None;
        }
    };
    Some(format!("key.keyboard.{mapped}"))
}

/// A GLFW key code → `key.keyboard.*`; `0` and negatives are unbound
pub(super) fn from_glfw(code: i64) -> Option<String> {
    let name = match code {
        32 => "space".to_string(),
        39 => "apostrophe".to_string(),
        44 => "comma".to_string(),
        45 => "minus".to_string(),
        46 => "period".to_string(),
        47 => "slash".to_string(),
        48..=57 | 65..=90 => {
            let c = u8::try_from(code).ok()? as char;
            c.to_ascii_lowercase().to_string()
        }
        59 => "semicolon".to_string(),
        61 => "equal".to_string(),
        91 => "left.bracket".to_string(),
        92 => "backslash".to_string(),
        93 => "right.bracket".to_string(),
        96 => "grave.accent".to_string(),
        257 => "enter".to_string(),
        258 => "tab".to_string(),
        259 => "backspace".to_string(),
        260 => "insert".to_string(),
        261 => "delete".to_string(),
        262 => "right".to_string(),
        263 => "left".to_string(),
        264 => "down".to_string(),
        265 => "up".to_string(),
        266 => "page.up".to_string(),
        267 => "page.down".to_string(),
        268 => "home".to_string(),
        269 => "end".to_string(),
        290..=314 => format!("f{}", code - 289),
        320..=329 => format!("keypad.{}", code - 320),
        330 => "keypad.decimal".to_string(),
        331 => "keypad.divide".to_string(),
        332 => "keypad.multiply".to_string(),
        333 => "keypad.subtract".to_string(),
        334 => "keypad.add".to_string(),
        335 => "keypad.enter".to_string(),
        336 => "keypad.equal".to_string(),
        340 => "left.shift".to_string(),
        341 => "left.control".to_string(),
        342 => "left.alt".to_string(),
        344 => "right.shift".to_string(),
        345 => "right.control".to_string(),
        346 => "right.alt".to_string(),
        _ => return None,
    };
    Some(format!("key.keyboard.{name}"))
}

/// `key.keyboard.v` → GLFW's code for it, the inverse of [`from_glfw`]
#[cfg(test)]
pub(super) fn to_glfw(name: &str) -> Option<i64> {
    (1..=348).find(|code| from_glfw(*code).as_deref() == Some(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lwjgl_names_become_translation_keys() {
        assert_eq!(from_lwjgl("KEY_V").as_deref(), Some("key.keyboard.v"));
        assert_eq!(
            from_lwjgl("KEY_NUMPAD0").as_deref(),
            Some("key.keyboard.keypad.0")
        );
        assert_eq!(
            from_lwjgl("KEY_LCONTROL").as_deref(),
            Some("key.keyboard.left.control")
        );
        assert_eq!(from_lwjgl("KEY_F5").as_deref(), Some("key.keyboard.f5"));
        assert_eq!(
            from_lwjgl("KEY_PERIOD").as_deref(),
            Some("key.keyboard.period")
        );
        assert_eq!(from_lwjgl("KEY_NONE"), None);
        assert_eq!(from_lwjgl("nonsense"), None);
    }

    #[test]
    fn glfw_codes_become_translation_keys() {
        assert_eq!(from_glfw(86).as_deref(), Some("key.keyboard.v"));
        assert_eq!(from_glfw(341).as_deref(), Some("key.keyboard.left.control"));
        assert_eq!(from_glfw(294).as_deref(), Some("key.keyboard.f5"));
        assert_eq!(from_glfw(268).as_deref(), Some("key.keyboard.home"));
        assert_eq!(to_glfw("key.keyboard.keypad.enter"), Some(335));
        assert_eq!(from_glfw(0), None);
        assert_eq!(to_glfw("key.keyboard.l"), Some(76));
        assert_eq!(to_glfw("key.keyboard.period"), Some(46));
        assert_eq!(to_glfw("key.keyboard.nonsense"), None);
    }
}
