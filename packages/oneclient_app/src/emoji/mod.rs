use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};

const UNICODE_JSON: &str = include_str!("../../assets/emoji/unicode.json");
const SHORTCODES_JSON: &str = include_str!("../../assets/emoji/shortcodes.json");

type CatalogEntry = (&'static str, Vec<&'static str>, Vec<&'static str>);

// The maps PolyPlus ships in assets/polyplus/emoji/, synced at the rev in POLYPLUS_REV by
// .github/scripts/sync_emoji.sh so the launcher offers the same emoji and shortcodes as the game.
// Each maps to PolyPlus's private-use glyph, whose order is the Unicode category order.
static CATALOG: LazyLock<Vec<CatalogEntry>> = LazyLock::new(|| {
    let load = |json: &'static str| {
        serde_json::from_str::<BTreeMap<&'static str, &'static str>>(json)
            .expect("valid PolyPlus emoji map")
    };
    let mut by_glyph = BTreeMap::<&str, CatalogEntry>::new();
    for (emoji, glyph) in load(UNICODE_JSON) {
        let entry = by_glyph
            .entry(glyph)
            .or_insert((emoji, Vec::new(), Vec::new()));
        // The game also matches the emoji without U+FE0F; the picker sends the full sequence.
        if emoji.len() > entry.0.len() {
            entry.0 = emoji;
        }
    }
    for (alias, glyph) in load(SHORTCODES_JSON) {
        if let Some(entry) = by_glyph.get_mut(glyph) {
            entry.1.push(alias);
        }
    }
    for (alias, glyph) in load(include_str!("../../assets/emoji/shortcodes_extra.json")) {
        if let Some(entry) = by_glyph.get_mut(glyph) {
            entry.2.push(alias);
        }
    }
    by_glyph.into_values().collect()
});

const MAX_RECENTS: usize = 18;
const RECENTS_FILE: &str = "emoji_recents.json";

pub(crate) static SHORTCODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r":([a-z0-9_+-]+):").expect("valid shortcode regex"));

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct EmojiEntry {
    pub glyph: &'static str,
    aliases: &'static [&'static str],
    extra: &'static [&'static str],
}

impl EmojiEntry {
    pub fn alias(&self) -> &'static str {
        self.aliases
            .iter()
            .min_by_key(|alias| alias.len())
            .copied()
            .unwrap_or_default()
    }

    fn all_aliases(&self) -> impl Iterator<Item = &'static str> {
        self.aliases.iter().chain(self.extra).copied()
    }
}

fn all_entries() -> impl Iterator<Item = EmojiEntry> {
    CATALOG.iter().map(|(glyph, aliases, extra)| EmojiEntry {
        glyph,
        aliases,
        extra,
    })
}

static BY_SHORTCODE: LazyLock<HashMap<&'static str, EmojiEntry>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for entry in all_entries() {
        for alias in entry.aliases {
            map.entry(*alias).or_insert(entry);
        }
    }
    for entry in all_entries() {
        for alias in entry.extra {
            map.entry(*alias).or_insert(entry);
        }
    }
    map
});

#[must_use]
pub(crate) fn emoji_for_shortcode(alias: &str) -> Option<&'static str> {
    BY_SHORTCODE.get(alias).map(|entry| entry.glyph)
}

static TO_SHORTCODE: LazyLock<(Regex, HashMap<&'static str, String>)> = LazyLock::new(|| {
    let load = |json: &'static str| {
        serde_json::from_str::<BTreeMap<&'static str, &'static str>>(json)
            .expect("valid PolyPlus emoji map")
    };
    let mut alias_for = HashMap::<&str, &str>::new();
    for (alias, glyph) in load(SHORTCODES_JSON) {
        let shortest = alias_for.entry(glyph).or_insert(alias);
        if alias.len() < shortest.len() {
            *shortest = alias;
        }
    }
    let mut sequences: Vec<_> = load(UNICODE_JSON).into_iter().collect();
    sequences.sort_by_key(|(sequence, _)| std::cmp::Reverse(sequence.len()));
    let replacements: HashMap<&'static str, String> = sequences
        .iter()
        .filter_map(|(sequence, glyph)| {
            alias_for
                .get(glyph)
                .map(|alias| (*sequence, format!(":{alias}:")))
        })
        .collect();
    let pattern = sequences
        .iter()
        .filter(|(sequence, _)| replacements.contains_key(sequence))
        .map(|(sequence, _)| regex::escape(sequence))
        .collect::<Vec<_>>()
        .join("|");
    (
        Regex::new(&pattern).expect("valid emoji sequence regex"),
        replacements,
    )
});

#[must_use]
pub(crate) fn to_shortcodes(text: &str) -> String {
    let (pattern, replacements) = &*TO_SHORTCODE;
    pattern
        .replace_all(text, |c: &Captures| replacements[&c[0]].clone())
        .into_owned()
}

static ENTRIES: LazyLock<Vec<EmojiEntry>> = LazyLock::new(|| all_entries().collect());

pub(crate) fn catalog() -> &'static [EmojiEntry] {
    &ENTRIES
}

pub(crate) fn search(query: &str) -> Vec<EmojiEntry> {
    search_in(catalog(), query)
}

fn search_in(entries: &[EmojiEntry], query: &str) -> Vec<EmojiEntry> {
    let spaced = query.trim().to_lowercase();
    let spaced = spaced.trim_start_matches(':').trim_end_matches(':');
    if spaced.is_empty() {
        return entries.to_vec();
    }
    let query = &spaced.replace(' ', "_");
    let mut found: Vec<EmojiEntry> = entries
        .iter()
        .filter(|entry| {
            entry.glyph == query
                || entry.all_aliases().any(|alias| alias.contains(query))
                || emojis::get(entry.glyph).is_some_and(|emoji| emoji.name().contains(spaced))
        })
        .copied()
        .collect();
    found.sort_by_key(|entry| {
        if entry.glyph == query || entry.all_aliases().any(|alias| alias == query) {
            0
        } else if entry.all_aliases().any(|alias| alias.starts_with(query)) {
            1
        } else {
            2
        }
    });
    found
}

const COMMON: [&str; 16] = [
    "😂", "😭", "😍", "🤔", "😎", "👍", "👎", "👏", "🙏", "🔥", "✨", "💀", "🎉", "❤️", "👀", "💯",
];

pub(crate) fn default_entries() -> Vec<EmojiEntry> {
    default_entries_after(recents())
}

fn default_entries_after(recents: Vec<EmojiEntry>) -> Vec<EmojiEntry> {
    let mut seen: HashSet<&str> = recents.iter().map(|entry| entry.glyph).collect();
    let common = COMMON
        .iter()
        .filter_map(|glyph| catalog().iter().find(|entry| entry.glyph == *glyph));
    let mut entries = recents;
    entries.extend(
        common
            .chain(catalog())
            .filter(|entry| seen.insert(entry.glyph)),
    );
    entries
}

#[derive(Serialize, Deserialize, Default)]
struct RecentsState {
    #[serde(default)]
    recents: Vec<String>,
}

static RECENTS: LazyLock<Mutex<Vec<String>>> = LazyLock::new(|| {
    let recents = recents_path()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|json| serde_json::from_str::<RecentsState>(&json).ok())
        .map(|state| state.recents)
        .unwrap_or_default();
    Mutex::new(
        recents
            .into_iter()
            .filter(|alias| resolve(alias).is_some())
            .take(MAX_RECENTS)
            .collect(),
    )
});

fn recents_path() -> Option<PathBuf> {
    oneclient_common::paths::config_dir()
        .ok()
        .map(|dir| dir.join(RECENTS_FILE))
}

fn resolve(alias: &str) -> Option<EmojiEntry> {
    let glyph = BY_SHORTCODE.get(alias)?.glyph;
    catalog().iter().find(|entry| entry.glyph == glyph).copied()
}

fn recents() -> Vec<EmojiEntry> {
    RECENTS
        .lock()
        .map(|recents| recents.iter().filter_map(|alias| resolve(alias)).collect())
        .unwrap_or_default()
}

pub(crate) fn record_recent(entry: EmojiEntry) {
    let Ok(mut recents) = RECENTS.lock() else {
        return;
    };
    let alias = entry.alias();
    recents.retain(|recent| recent != alias);
    recents.insert(0, alias.to_string());
    recents.truncate(MAX_RECENTS);
    let state = RecentsState {
        recents: recents.clone(),
    };
    drop(recents);
    if let (Some(path), Ok(json)) = (recents_path(), serde_json::to_string(&state))
        && let Err(err) = std::fs::write(&path, json)
    {
        tracing::warn!("could not save emoji recents to {}: {err}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has(entry: &EmojiEntry, pred: impl Fn(&str) -> bool) -> bool {
        entry.all_aliases().any(pred)
    }

    #[test]
    fn catalog_matches_the_in_game_set() {
        assert!(CATALOG.len() > 700);
        let mut glyphs: Vec<_> = CATALOG.iter().map(|(glyph, _, _)| *glyph).collect();
        glyphs.sort_unstable();
        glyphs.dedup();
        assert_eq!(glyphs.len(), CATALOG.len());
        assert!(CATALOG.iter().all(|(_, aliases, _)| !aliases.is_empty()));
    }

    #[test]
    fn catalog_follows_the_unicode_category_order() {
        let first: Vec<_> = all_entries().take(3).map(|entry| entry.glyph).collect();
        assert_eq!(first, ["😀", "😃", "😄"]);
        let at = |glyph: &str| {
            all_entries()
                .position(|entry| entry.glyph == glyph)
                .unwrap()
        };
        assert!(at("💀") < at("🍎") && at("🍎") < at("♈"));
    }

    #[test]
    fn primary_alias_is_the_shortest_datasource_name() {
        let thumbs = all_entries().find(|entry| entry.glyph == "👍").unwrap();
        assert_eq!(thumbs.alias(), "+1");
        let rofl = all_entries().find(|entry| entry.glyph == "🤣").unwrap();
        assert_eq!(rofl.alias(), "rolling_on_the_floor_laughing");
    }

    #[test]
    fn short_and_long_shortcodes_resolve_to_the_same_emoji() {
        assert_eq!(emoji_for_shortcode("rofl"), Some("🤣"));
        assert_eq!(
            emoji_for_shortcode("rolling_on_the_floor_laughing"),
            Some("🤣")
        );
        assert_eq!(emoji_for_shortcode("slight_smile"), Some("🙂"));
        assert_eq!(
            emoji_for_shortcode("face_with_open_eyes_and_hand_over_mouth"),
            Some("🫢")
        );
        assert_eq!(emoji_for_shortcode("nope"), None);
    }

    #[test]
    fn emoji_are_sent_as_the_shortest_shortcode() {
        assert_eq!(
            to_shortcodes("hi 🔥 :rofl: ❤️ ❤ 12:30"),
            "hi :fire: :rofl: :heart: :heart: 12:30"
        );
    }

    #[test]
    fn search_puts_prefix_matches_before_substring_matches() {
        let entries: Vec<_> = all_entries().collect();
        let found = search_in(&entries, ":Fire:");
        assert!(has(found.first().unwrap(), |alias| alias.starts_with("fire")));
        let prefix_end = found
            .iter()
            .position(|entry| !has(entry, |alias| alias.starts_with("fire")))
            .unwrap_or(found.len());
        assert!(
            found[prefix_end..]
                .iter()
                .all(|entry| has(entry, |alias| alias.contains("fire")))
        );
        assert_eq!(
            search_in(&entries, "rofl").first().map(|entry| entry.glyph),
            Some("🤣")
        );
    }

    #[test]
    fn search_puts_exact_alias_first() {
        let entries: Vec<_> = all_entries().collect();
        let found = search_in(&entries, ":heart:");
        assert!(has(found.first().unwrap(), |alias| alias == "heart"));
    }

    #[test]
    fn search_matches_unicode_names() {
        let entries: Vec<_> = all_entries().collect();
        let found = search_in(&entries, "Face with tears of joy");
        assert_eq!(found.first().map(|entry| entry.glyph), Some("😂"));
        let found = search_in(&entries, "grinning face with big eyes");
        assert!(found.iter().any(|entry| entry.glyph == "😃"));
    }

    #[test]
    fn defaults_put_common_emoji_after_recents() {
        let fire = catalog()
            .iter()
            .find(|entry| entry.glyph == "🔥")
            .copied()
            .unwrap();
        let entries = default_entries_after(vec![fire]);
        let glyphs: Vec<_> = entries.iter().map(|entry| entry.glyph).collect();
        let common: Vec<_> = COMMON.into_iter().filter(|glyph| *glyph != "🔥").collect();
        assert_eq!(glyphs[0], "🔥");
        assert_eq!(glyphs[1..=common.len()], common);
        assert_eq!(entries.len(), catalog().len());
    }

    #[test]
    fn search_matches_spaced_names() {
        let entries: Vec<_> = all_entries().collect();
        let found = search_in(&entries, "red heart");
        assert!(found.iter().any(|entry| entry.glyph == "\u{2764}\u{fe0f}"));
    }
}
