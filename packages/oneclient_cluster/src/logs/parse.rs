use std::borrow::Cow;
use std::sync::{LazyLock, RwLock};

use regex::Regex;

use super::LogLevel;

static SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(--accessToken|--session(?:Id)?)(['"]?[\s,=]+['"]?)[^\s,\[\]'"]+|(\(Session ID is )[^)\s]+|(token:)[^:\s]+|(Setting user: [^,\s]+, )\S+|eyJ[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]*"#,
    )
    .expect("secret pattern")
});

static NAMES: LazyLock<RwLock<Vec<String>>> = LazyLock::new(|| {
    let home_user = std::env::home_dir()
        .and_then(|home| home.file_name()?.to_str().map(str::to_string))
        .filter(|name| name.len() >= 3);
    RwLock::new(home_user.into_iter().collect())
});

pub fn censor_username(name: &str) {
    let name = name.trim();
    if name.len() < 3 {
        return;
    }
    let mut names = NAMES.write().unwrap_or_else(|err| err.into_inner());
    if !names.iter().any(|known| known == name) {
        names.push(name.to_string());
    }
}

pub fn censor(line: &str) -> Cow<'_, str> {
    let out = SECRET.replace_all(line, "${1}${2}${3}${4}${5}[censored]");
    let names = NAMES.read().unwrap_or_else(|err| err.into_inner());
    censor_names(out, &names)
}

/// One pass that takes the longest name at each spot since replacing them in
/// turn leaves the end of `Steve2` behind when `Steve` goes first
fn censor_names<'a>(text: Cow<'a, str>, names: &[String]) -> Cow<'a, str> {
    let next = |from: usize| {
        names
            .iter()
            .filter(|name| !name.is_empty())
            .filter_map(|name| Some((from + text[from..].find(name.as_str())?, name.len())))
            .min_by_key(|&(at, len)| (at, std::cmp::Reverse(len)))
    };

    let mut out = String::new();
    let mut from = 0;
    while let Some((at, len)) = next(from) {
        out.push_str(&text[from..at]);
        out.push_str("[censored]");
        from = at + len;
    }
    if from == 0 {
        return text;
    }
    out.push_str(&text[from..]);
    Cow::Owned(out)
}

pub fn parse_level(line: &str) -> Option<LogLevel> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'['
            && let Some(rel_end) = line[i + 1..].find(']')
        {
            let seg = &line[i + 1..i + 1 + rel_end];
            if let Some(level) = level_from_segment(seg) {
                return Some(level);
            }
            i = i + 1 + rel_end + 1;
            continue;
        }
        i += 1;
    }
    None
}

fn level_from_segment(seg: &str) -> Option<LogLevel> {
    let token = seg.rsplit('/').next().unwrap_or(seg).trim();
    LogLevel::from_token(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_log_lines_stay_borrowed() {
        let line = "[Render thread/INFO]: Loaded 138 advancements";
        let names = [String::from("SamplePlayer")];

        assert!(matches!(
            censor_names(Cow::Borrowed(line), &names),
            Cow::Borrowed(text) if text == line
        ));
    }

    #[test]
    fn redacts_names_after_secrets() {
        let line = "--accessToken SYNTHETIC EchoGuest EchoGuest123 EchoGuest";
        let redacted = SECRET.replace_all(line, "${1}${2}${3}${4}${5}[censored]");
        let names = [String::from("EchoGuest"), String::from("EchoGuest123")];

        assert_eq!(
            censor_names(redacted, &names),
            "--accessToken [censored] [censored] [censored] [censored]"
        );
    }

    #[test]
    fn quoted_tokens_are_censored() {
        assert_eq!(
            censor("'--accessToken' 'SYNTHETIC' --uuid '1234'"),
            "'--accessToken' '[censored]' --uuid '1234'"
        );
        assert_eq!(
            censor("\"--session\" \"SYNTHETIC\""),
            "\"--session\" \"[censored]\""
        );
    }

    #[test]
    fn legacy_applet_session_is_censored() {
        assert_eq!(
            censor("Setting user: Steve, 0123456789abcdef"),
            "Setting user: Steve, [censored]"
        );
    }

    #[test]
    fn a_name_inside_another_name_leaves_nothing_behind() {
        let names = ["Steve", "Steve2", "censor"].map(String::from);

        assert_eq!(
            censor_names(Cow::Borrowed("Steve2 joined, Steve left"), &names),
            "[censored] joined, [censored] left"
        );
    }
}
