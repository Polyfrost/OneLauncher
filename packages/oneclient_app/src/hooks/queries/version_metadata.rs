use oneclient_common::domain::GameLoader;
use oneclient_common::{VersionKey, parse_mc_version};
use oneclient_core::VersionMetadata;
use oneclient_core::clusters::Cluster;
use oneclient_core::versions::VersionArts;

use freya::query::QueriesStorage;

use crate::i18n;
use super::use_versions;
use super::versions::{VersionArtsKeys, VersionArtsQuery, VersionsMetadataQuery, use_version_arts};

pub fn pick_version_metadata(
    list: &[VersionMetadata],
    major: u32,
    key: Option<VersionKey>,
    loader: Option<GameLoader>,
) -> Option<VersionMetadata> {
    let loader_matches = |m: &VersionMetadata| match (&m.loader, loader) {
        (Some(s), Some(l)) => l.to_string().eq_ignore_ascii_case(s),
        _ => false,
    };

    if let Some(key) = key {
        if let Some(hit) = list
            .iter()
            .find(|m| m.major_version == major && m.key() == Some(key) && loader_matches(m))
        {
            return Some(hit.clone());
        }
        if let Some(hit) = list
            .iter()
            .find(|m| m.major_version == major && m.key() == Some(key))
        {
            return Some(hit.clone());
        }
        let (minor, _) = key;
        if let Some(hit) = list
            .iter()
            .find(|m| m.major_version == major && m.minor_version == Some(minor))
        {
            return Some(hit.clone());
        }
    }

    list.iter()
        .find(|m| m.major_version == major && m.minor_version.is_none())
        .cloned()
}

/// The translation table key for a curated version row's name or description.
/// Minor lines get their own key (`oneclient.versions.21.10.name`); a major
/// line falls back to the major key (`oneclient.versions.21.name`).
fn version_translation_key(metadata: &VersionMetadata, field: &str) -> String {
    match metadata.minor_version {
        Some(minor) => {
            format!("oneclient.versions.{}.{}.{field}", metadata.major_version, minor)
        }
        None => format!("oneclient.versions.{}.{field}", metadata.major_version),
    }
}

/// The curated version row's name, preferring its translation over the
/// manifest text.
#[must_use]
pub fn version_display_name(metadata: &VersionMetadata) -> String {
    let key = version_translation_key(metadata, "name");
    match i18n::lookup(&key) {
        Some(text) => text.to_string(),
        None => metadata.name.clone(),
    }
}

/// The curated version row's description, preferring its translation over the
/// manifest text.
#[must_use]
pub fn version_display_description(metadata: &VersionMetadata) -> Option<String> {
    let key = version_translation_key(metadata, "description");
    match i18n::lookup(&key) {
        Some(text) => Some(text.to_string()),
        None => metadata.long_description.clone(),
    }
}

pub fn use_version_metadata(
    major: Option<u32>,
    key: Option<VersionKey>,
    loader: Option<GameLoader>,
) -> Option<VersionMetadata> {
    let versions_query = use_versions();

    let major = major?;
    let reader = versions_query.read();
    let state = reader.state();
    let list = state.ok()?;

    pick_version_metadata(list, major, key, loader)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VersionArtCandidates {
    pub minor: Option<String>,
    pub fallback: Option<String>,
}

pub fn use_version_art(major: Option<u32>, key: Option<VersionKey>) -> VersionArtCandidates {
    let arts_query = use_version_arts();
    let reader = arts_query.read();
    let state = reader.state();

    let Some(arts) = state.ok() else {
        return VersionArtCandidates::default();
    };

    VersionArtCandidates {
        minor: arts.specific_art_url(major, key),
        fallback: arts.fallback_art_url(major),
    }
}

pub async fn refresh_version_art_gallery() {
    QueriesStorage::<VersionArtsQuery>::invalidate_matching(VersionArtsKeys).await;
}

pub async fn invalidate_version_queries() {
    tokio::join!(
        QueriesStorage::<VersionsMetadataQuery>::invalidate_all(),
        QueriesStorage::<VersionArtsQuery>::invalidate_all(),
    );
}

pub fn use_version_art_gallery() -> Vec<String> {
    let arts_query = use_version_arts();
    let reader = arts_query.read();
    let state = reader.state();

    state.ok().map(|arts| arts.gallery()).unwrap_or_default()
}

pub fn resolve_art_url(
    curated: Option<&VersionMetadata>,
    candidates: &VersionArtCandidates,
) -> Option<String> {
    let curated_minor = curated
        .filter(|m| m.minor_version.is_some())
        .and_then(|m| m.art_url.clone());

    curated_minor
        .or_else(|| candidates.minor.clone())
        .or_else(|| curated.and_then(|m| m.art_url.clone()))
        .or_else(|| candidates.fallback.clone())
}

pub fn cluster_art_url(
    cluster: &Cluster,
    list: &[VersionMetadata],
    arts: &VersionArts,
) -> Option<String> {
    let parsed = parse_mc_version(&cluster.mc_version);
    let major = parsed.as_ref().map(|p| p.major);
    let key = parsed.and_then(|p| p.key());
    let curated =
        major.and_then(|major| pick_version_metadata(list, major, key, Some(cluster.mc_loader)));
    let candidates = VersionArtCandidates {
        minor: arts.specific_art_url(major, key),
        fallback: arts.fallback_art_url(major),
    };
    resolve_art_url(curated.as_ref(), &candidates)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        major: u32,
        minor: Option<u32>,
        patch: Option<u32>,
        loader: Option<&str>,
        name: &str,
    ) -> VersionMetadata {
        VersionMetadata {
            major_version: major,
            minor_version: minor,
            patch_version: patch,
            loader: loader.map(str::to_string),
            name: name.to_string(),
            art_url: None,
            long_description: None,
            tags: Vec::new(),
        }
    }

    fn list() -> Vec<VersionMetadata> {
        vec![
            entry(26, None, None, None, "major"),
            entry(26, Some(1), None, Some("fabric"), "bare minor"),
            entry(26, Some(1), Some(2), Some("fabric"), "patched"),
        ]
    }

    fn candidates(minor: Option<&str>, fallback: Option<&str>) -> VersionArtCandidates {
        VersionArtCandidates {
            minor: minor.map(str::to_string),
            fallback: fallback.map(str::to_string),
        }
    }

    fn with_art(mut entry: VersionMetadata, art: &str) -> VersionMetadata {
        entry.art_url = Some(art.to_string());
        entry
    }

    #[test]
    fn a_minor_specific_art_beats_the_curated_cluster_row() {
        let cluster = with_art(entry(21, None, None, None, "major"), "trials");
        let resolved = resolve_art_url(Some(&cluster), &candidates(Some("garden"), Some("trials")));
        assert_eq!(resolved.as_deref(), Some("garden"));
    }

    #[test]
    fn a_curated_entry_art_beats_the_arts_manifest() {
        let curated = with_art(
            entry(21, Some(10), None, Some("fabric"), "copper"),
            "copper",
        );
        let resolved = resolve_art_url(Some(&curated), &candidates(Some("other"), Some("trials")));
        assert_eq!(resolved.as_deref(), Some("copper"));
    }

    #[test]
    fn the_cluster_row_still_wins_over_a_line_level_art() {
        let cluster = with_art(entry(21, None, None, None, "major"), "trials");
        let resolved = resolve_art_url(Some(&cluster), &candidates(None, Some("line")));
        assert_eq!(resolved.as_deref(), Some("trials"));
    }

    #[test]
    fn nothing_curated_falls_through_to_the_arts_manifest() {
        assert_eq!(
            resolve_art_url(None, &candidates(None, Some("dirt"))).as_deref(),
            Some("dirt")
        );
        assert_eq!(
            resolve_art_url(None, &candidates(Some("combat"), Some("dirt"))).as_deref(),
            Some("combat")
        );
        assert_eq!(resolve_art_url(None, &candidates(None, None)), None);
    }

    #[test]
    fn a_curated_row_without_art_does_not_shadow_the_manifest() {
        let cluster = entry(21, None, None, None, "major");
        let resolved = resolve_art_url(Some(&cluster), &candidates(None, Some("dirt")));
        assert_eq!(resolved.as_deref(), Some("dirt"));
    }

    #[test]
    fn patch_and_bare_minor_are_distinct() {
        let bare = pick_version_metadata(&list(), 26, Some((1, None)), Some(GameLoader::Fabric));
        assert_eq!(bare.unwrap().name, "bare minor");

        let patched =
            pick_version_metadata(&list(), 26, Some((1, Some(2))), Some(GameLoader::Fabric));
        assert_eq!(patched.unwrap().name, "patched");
    }

    #[test]
    fn unknown_patch_falls_back_to_its_minor_line() {
        let hit = pick_version_metadata(&list(), 26, Some((1, Some(9))), Some(GameLoader::Fabric));
        assert_eq!(hit.unwrap().name, "bare minor");
    }

    #[test]
    fn unknown_minor_falls_back_to_major() {
        let hit = pick_version_metadata(&list(), 26, Some((7, None)), Some(GameLoader::Fabric));
        assert_eq!(hit.unwrap().name, "major");
    }

    #[test]
    fn minor_rows_use_their_own_translation_key() {
        let row = entry(21, Some(10), None, None, "The Copper Age");
        assert_eq!(
            version_translation_key(&row, "name"),
            "oneclient.versions.21.10.name"
        );

        let major = entry(21, None, None, None, "Tricky Trials");
        assert_eq!(
            version_translation_key(&major, "description"),
            "oneclient.versions.21.description"
        );
    }

    #[test]
    fn known_curated_lines_ship_english_keys() {
        assert_eq!(i18n::lookup("oneclient.versions.8.name"), Some("Bountiful Update"));
        assert_eq!(i18n::lookup("oneclient.versions.21.name"), Some("Tricky Trials"));
        assert_eq!(
            i18n::lookup("oneclient.versions.21.10.name"),
            Some("The Copper Age")
        );
        assert_eq!(
            i18n::lookup("oneclient.versions.21.11.name"),
            Some("Mounts of Mayhem")
        );
        assert_eq!(
            i18n::lookup("oneclient.versions.26.name"),
            Some("Minecraft from 2026")
        );
        assert_eq!(i18n::lookup("oneclient.versions.26.1.name"), Some("Tiny Takeover"));
        assert_eq!(i18n::lookup("oneclient.versions.26.2.name"), Some("Chaos Cubed"));
        assert_eq!(
            i18n::lookup("oneclient.versions.26.3.name"),
            Some("Wilderness Bound")
        );
        assert!(i18n::lookup("oneclient.versions.8.description").is_some());
        assert!(i18n::lookup("oneclient.versions.21.description").is_some());
        assert!(i18n::lookup("oneclient.versions.26.description").is_some());
    }

    #[test]
    fn display_helpers_fall_back_to_the_manifest_text() {
        let unknown = entry(99, None, None, None, "Manifest Name");
        assert_eq!(version_display_name(&unknown), "Manifest Name");

        let mut described = entry(99, Some(4), None, None, "Unknown line");
        described.long_description = Some("Manifest description".to_string());
        assert_eq!(
            version_display_description(&described).as_deref(),
            Some("Manifest description")
        );

        assert_eq!(version_display_description(&unknown), None);
    }
}
