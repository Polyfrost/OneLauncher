/// Escapes text for an HTML or XML body or attribute value
pub fn escape_markup(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn strip_formatting(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '§' {
            chars.next();
        } else {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{escape_markup, strip_formatting};

    #[test]
    fn strips_formatting_codes() {
        assert_eq!(
            strip_formatting("! §eptil §8[§f5k§8].zip"),
            "! ptil [5k].zip"
        );
        assert_eq!(
            strip_formatting("§b§lWater_ 50k Special .zip"),
            "Water_ 50k Special .zip"
        );
        assert_eq!(strip_formatting("plain§"), "plain");
    }

    #[test]
    fn escapes_markup_without_double_escaping() {
        assert_eq!(
            escape_markup(r#"<a href="x">&'"#),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;"
        );
    }
}
