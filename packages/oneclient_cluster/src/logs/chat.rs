use std::borrow::Cow;
use std::sync::LazyLock;

use regex::Regex;

/// `[12:00:00] [` with the date some loaders and packs put before the time
static HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\[(?:\S+ )?\d+:\d+:\d+(?:\.\d+)?\] \[").expect("valid header pattern")
});

/// Forge adds the logger after the thread and newer versions put a tag such as
/// `[System]` or `[Not Secure]` before `[CHAT]`
static CHAT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^\[(?:\S+ )?\d+:\d+:\d+(?:\.\d+)?\] \[[^\]]*\](?: \[[^\]]*\])?:? (?:\[[\w ]+\] )?\[CHAT\]",
    )
    .expect("valid chat pattern")
});

/// Lines without a header that are never the rest of a chat message
static DIAGNOSTIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\s+at |\s*\.\.\. \d+ |Caused by: |Exception in thread |[\w.$]+(?:Exception|Error)\b|#|\[)")
        .expect("valid diagnostic pattern")
});

/// Leaves the in-game chat out of a log that is about to be shared, with one
/// line in its place saying how much is gone
///
/// A message can span several lines and only the first one has a header, so the
/// ones after it go too. They stay when they look like an error, or when nothing
/// was logged after them, since that is where a crash prints its last words
pub(super) fn without_chat(content: &str) -> Cow<'_, str> {
    if !content.contains("[CHAT]") {
        return Cow::Borrowed(content);
    }

    let mut kept: Vec<&str> = Vec::new();
    let mut first = None;
    let mut removed = 0;
    let mut in_chat = false;
    let mut rest_of_message: Vec<&str> = Vec::new();

    for line in content.lines() {
        if HEADER.is_match(line) {
            removed += rest_of_message.len();
            rest_of_message.clear();
            in_chat = CHAT.is_match(line);
            if in_chat {
                first.get_or_insert(kept.len());
                removed += 1;
            } else {
                kept.push(line);
            }
        } else if in_chat && !DIAGNOSTIC.is_match(line) {
            rest_of_message.push(line);
        } else {
            in_chat = false;
            removed += rest_of_message.len();
            rest_of_message.clear();
            kept.push(line);
        }
    }
    kept.append(&mut rest_of_message);

    let Some(first) = first else {
        return Cow::Borrowed(content);
    };
    let marker = format!("... {removed} lines of chat left out ...");
    kept.insert(first, &marker);
    Cow::Owned(kept.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_without_chat_is_left_alone() {
        let log = "[12:00:00] [Render thread/INFO]: Loaded 138 advancements\r\n";
        assert!(matches!(without_chat(log), Cow::Borrowed(text) if text == log));
    }

    #[test]
    fn every_chat_format_is_left_out() {
        for line in [
            "[12:00:00] [Client thread/INFO]: [CHAT] <Bob> hi",
            "[12:00:00] [Netty Client IO #0/INFO]: [CHAT] hi",
            "[12:00:00] [Render thread/INFO]: [System] [CHAT] Bob joined the game",
            "[12:00:00] [Render thread/INFO]: [Not Secure] [CHAT] <Bob> hi",
            "[12:00:00] [Render thread/INFO]: [Reportable] [CHAT] <Bob> hi",
            "[12:00:00] [Client thread/INFO] [minecraft/GuiNewChat]: [CHAT] <Bob> hi",
            "[27Dec2026 12:29:00.123] [Render thread/INFO] [net.minecraft.client.gui.components.ChatComponent/]: [System] [CHAT] hi",
        ] {
            let log = format!(
                "[11:59:59] [main/INFO]: before\n{line}\n{line}\n[12:00:01] [main/INFO]: after"
            );
            assert_eq!(
                without_chat(&log),
                "[11:59:59] [main/INFO]: before\n... 2 lines of chat left out ...\n[12:00:01] [main/INFO]: after"
            );
        }
    }

    #[test]
    fn a_line_that_only_mentions_the_chat_stays() {
        let log = "[12:00:00] [main/WARN]: Unknown key [CHAT] in config";
        assert_eq!(without_chat(log), log);
    }

    #[test]
    fn the_rest_of_a_chat_message_goes_with_it() {
        let log = "[12:00:00] [Client thread/INFO]: [CHAT] -----\n  Welcome!\n\n-----\n[12:00:01] [Client thread/WARN]: slow";
        assert_eq!(
            without_chat(log),
            "... 4 lines of chat left out ...\n[12:00:01] [Client thread/WARN]: slow"
        );
    }

    #[test]
    fn an_error_right_after_a_chat_message_stays() {
        let trace =
            "java.lang.NullPointerException: boom\n\tat Foo.bar(Foo.java:1)\nCaused by: x\nplain";
        let log = format!(
            "[12:00:00] [Client thread/INFO]: [CHAT] hi\n{trace}\n[12:00:01] [main/INFO]: after"
        );
        assert_eq!(
            without_chat(&log),
            format!("... 1 lines of chat left out ...\n{trace}\n[12:00:01] [main/INFO]: after")
        );
    }

    #[test]
    fn what_a_crash_prints_at_the_end_stays() {
        let log = "[12:00:00] [Client thread/INFO]: [CHAT] hi\nPure virtual function called";
        assert_eq!(
            without_chat(log),
            "... 1 lines of chat left out ...\nPure virtual function called"
        );
    }
}
