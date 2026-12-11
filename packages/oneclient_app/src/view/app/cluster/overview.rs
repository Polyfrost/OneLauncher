use std::collections::{HashMap, HashSet};

use freya::prelude::*;
use oneclient_content::packages::{CachedPackageMeta, ContentType, ProviderId};
use oneclient_core::clusters::Cluster;
use oneclient_core::game::DuplicateMods;
use oneclient_core::{
    BundleFileKind, BundleWithUpdateStatus, FileUpdateStatus, LinkedArtifactInfo,
};
use oneclient_db::models::OverrideType;

use crate::components::{Icon, IconType};
use crate::hooks::{
    query_error, query_is_loading, try_cluster_analytics, use_bundle_overrides,
    use_bundles_with_status, use_cluster, use_cluster_analytics, use_cluster_content,
    use_shadowed_mods,
};
use crate::i18n::t;
use crate::layout::{ClusterShell, cluster_content};
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all_color, columns_for, last_played_label};

use super::cluster_not_found;
use super::package_manager::{PackageMetaMap, use_content_meta};

const FACT_MIN_W: f32 = 160.;
const FACT_MAX_COLS: usize = 3;
const FACT_GAP: f32 = 12.;
const SECTION_GAP: f32 = 16.;
/// The radius shared by rows, cards and panels across the workspace dialogs
const SURFACE_RADIUS: f32 = 12.;
/// The activity block's share of the pane height, and its limits
const ACTIVITY_SHARE: f32 = 0.28;
const ACTIVITY_MIN: f32 = 160.;
const ACTIVITY_MAX: f32 = 240.;

fn activity_height(pane_height: f32) -> f32 {
    (ACTIVITY_SHARE * pane_height).clamp(ACTIVITY_MIN, ACTIVITY_MAX)
}

/// Columns that spread `count` tiles over as few rows as fit, with the rows as even as possible
fn balanced_columns(count: usize, max_columns: usize) -> usize {
    let max_columns = max_columns.max(1);
    if count == 0 {
        return max_columns;
    }
    let rows = count.div_ceil(max_columns);
    count.div_ceil(rows)
}

#[derive(PartialEq)]
pub struct ClusterOverview {
    pub cluster_id: i64,
}

impl Component for ClusterOverview {
    fn render(&self) -> impl IntoElement {
        let cluster = use_cluster(self.cluster_id);
        let Some(cluster) = cluster else {
            return cluster_content().child(cluster_not_found()).into_element();
        };
        let facts = instance_facts(&cluster);
        if cluster.lacks_mod_loader() {
            OverviewBody {
                cluster_id: self.cluster_id,
                facts,
            }
            .into_element()
        } else {
            ModdedOverview {
                cluster_id: self.cluster_id,
                facts,
            }
            .into_element()
        }
    }
}

#[derive(PartialEq)]
struct ModdedOverview {
    cluster_id: i64,
    facts: Vec<(&'static str, String)>,
}

impl Component for ModdedOverview {
    fn render(&self) -> impl IntoElement {
        let mods = use_cluster_content(self.cluster_id, ContentType::Mod);
        let bundles = use_bundles_with_status(self.cluster_id);
        let overrides = use_bundle_overrides(self.cluster_id);
        let shadowed = use_shadowed_mods(self.cluster_id);
        let mod_reader = mods.read();
        let mod_state = mod_reader.state();
        let content = mod_state.ok().map_or(&[][..], Vec::as_slice);
        let bundle_reader = bundles.read();
        let bundle_state = bundle_reader.state();
        let bundle_items = bundle_state.ok().map_or(&[][..], Vec::as_slice);
        // Names and authors only matter when a bundled mod can fold into a loose install.
        let needs_identity = !content.is_empty()
            && bundle_items.iter().any(|bundle| {
                bundle
                    .files
                    .iter()
                    .any(|(file, _)| file.content_type() == ContentType::Mod)
            });
        let (meta_content, meta_bundles) = if needs_identity {
            (content, bundle_items)
        } else {
            (&[][..], &[][..])
        };
        let meta = use_content_meta(meta_content, meta_bundles, ContentType::Mod);
        let failed = query_error(&mods).is_some()
            || query_error(&bundles).is_some()
            || query_error(&overrides).is_some();
        let loading =
            query_is_loading(&mods) || query_is_loading(&bundles) || query_is_loading(&overrides);
        let value = match mod_count_state(failed, loading) {
            ModCountState::Unavailable => {
                t("oneclient.cluster.overview.facts.unavailable").to_string()
            }
            ModCountState::Loading => "\u{2026}".to_string(),
            ModCountState::Ready => {
                let reader = overrides.read();
                let state = reader.state();
                let empty = HashMap::new();
                indexed_mod_count(
                    content,
                    bundle_items,
                    state.ok().unwrap_or(&empty),
                    &meta,
                    &shadowed,
                )
                .to_string()
            }
        };
        let mut facts = self.facts.clone();
        facts.insert(2, (t("oneclient.cluster.overview.facts.mods"), value));
        OverviewBody {
            cluster_id: self.cluster_id,
            facts,
        }
    }
}

#[derive(PartialEq)]
struct OverviewBody {
    cluster_id: i64,
    facts: Vec<(&'static str, String)>,
}

impl Component for OverviewBody {
    fn render(&self) -> impl IntoElement {
        let query = use_cluster_analytics(self.cluster_id);
        let mut facts_width = use_state(|| 0f32);
        let (_, pane_height) = ClusterShell::workspace_pane_size();
        let padding = ClusterShell::workspace_padding();
        let analytics = try_cluster_analytics(&query);
        let activity = activity_height(pane_height);
        let body = match &analytics {
            None if query_error(&query).is_some() => activity_notice(
                IconType::BarChartSquare02,
                t("oneclient.cluster.overview.facts.unavailable"),
                None,
                activity,
            ),
            None => activity_notice(
                IconType::ClockRewind,
                t("oneclient.cluster.overview.loading"),
                None,
                activity,
            ),
            Some(analytics) if analytics.playtime.session_count == 0 => activity_notice(
                IconType::BarChartSquare02,
                t("oneclient.cluster.overview.no_history"),
                Some(t("oneclient.cluster.overview.start_history")),
                activity,
            ),
            Some(analytics) => crate::view::app::analytics_body(analytics),
        };

        let facts: Vec<Element> = self
            .facts
            .clone()
            .into_iter()
            .map(|(name, value)| fact_tile(name, value))
            .collect();
        let cols = balanced_columns(
            facts.len(),
            columns_for(*facts_width.read(), FACT_MIN_W, FACT_MAX_COLS, FACT_GAP),
        );
        // Every row fills the width; a shorter last row stretches its tiles instead of leaving a gap
        let fact_rows = rect()
            .vertical()
            .width(Size::fill())
            .spacing(FACT_GAP)
            .on_sized(move |event: Event<SizedEventData>| {
                let width = event.area.width();
                if (width - *facts_width.peek()).abs() > 0.5 {
                    facts_width.set(width);
                }
            })
            .children(facts.chunks(cols).map(|row| {
                rect()
                    .horizontal()
                    .content(Content::Flex)
                    .width(Size::fill())
                    .spacing(FACT_GAP)
                    .children(row.iter().cloned())
                    .into_element()
            }));

        cluster_content()
            .child(
                crate::view::app::settings::settings_pane()
                    .padding(Gaps::new(0., padding, 0., 0.))
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .spacing(SECTION_GAP)
                            .child(fact_rows)
                            .child(body),
                    ),
            )
            .into_element()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ModCountState {
    Unavailable,
    Loading,
    Ready,
}

fn mod_count_state(failed: bool, loading: bool) -> ModCountState {
    if failed {
        ModCountState::Unavailable
    } else if loading {
        ModCountState::Loading
    } else {
        ModCountState::Ready
    }
}

struct CountedMod<'a> {
    hash: Option<&'a str>,
    identity: Option<(String, String)>,
    bundled: bool,
    visible_and_enabled: bool,
}

fn mod_identity(
    meta: Option<&CachedPackageMeta>,
    fallback_name: impl FnOnce() -> String,
) -> Option<(String, String)> {
    let meta = meta.filter(|meta| !meta.author.is_empty())?;
    let name = if meta.name.is_empty() {
        fallback_name()
    } else {
        meta.name.clone()
    };
    Some((
        oneclient_common::strip_formatting(&name).to_lowercase(),
        meta.author.to_lowercase(),
    ))
}

/// Match the Mods list's bundle ownership and enabled state, keeping only the data used to count.
fn indexed_mod_count(
    content: &[LinkedArtifactInfo],
    bundles: &[BundleWithUpdateStatus],
    overrides: &HashMap<(String, String), String>,
    meta: &PackageMetaMap,
    shadowed: &DuplicateMods,
) -> usize {
    let by_hash: HashMap<_, _> = content
        .iter()
        .map(|info| (info.hash.as_str(), info))
        .collect();
    let by_project: HashMap<_, _> = content
        .iter()
        .filter_map(|info| Some((info.project_id.as_deref()?, info)))
        .collect();
    let public: HashSet<_> = bundles
        .iter()
        .flat_map(|b| &b.files)
        .filter(|(f, _)| !f.hidden && f.content_type() == ContentType::Mod)
        .map(|(f, _)| f.kind.package_id())
        .collect();
    let declined: HashSet<_> = bundles
        .iter()
        .filter(|b| !b.taken)
        .map(|b| b.archive.manifest.name.as_str())
        .collect();
    // Both disabled and removed prevent a default install when the file moved to another bundle.
    let suppressed: HashSet<_> = overrides
        .iter()
        .filter(|((name, _), value)| {
            !declined.contains(name.as_str())
                && matches!(
                    OverrideType::parse(value),
                    Some(OverrideType::Disabled | OverrideType::Removed)
                )
        })
        .map(|((_, pid), _)| pid.as_str())
        .collect();
    let mut ordered: Vec<_> = bundles.iter().collect();
    ordered.sort_by_key(|bundle| {
        (
            !bundle.opted_in_types.contains(&ContentType::Mod),
            !bundle.taken,
        )
    });

    let mut seen = HashSet::new();
    let mut mods = Vec::new();
    for bundle in ordered {
        let opted_in = bundle.opted_in_types.contains(&ContentType::Mod);
        for (file, status) in &bundle.files {
            if file.content_type() != ContentType::Mod {
                continue;
            }
            let pid = file.kind.package_id();
            if (file.hidden && public.contains(&pid)) || !seen.insert(pid.clone()) {
                continue;
            }
            let installed = match &file.kind {
                BundleFileKind::Managed { .. } => by_project
                    .get(pid.as_str())
                    .or_else(|| by_hash.get(pid.as_str())),
                BundleFileKind::External { file, .. } => {
                    let hash = match status {
                        FileUpdateStatus::UpdateAvailable {
                            installed_version_id,
                            ..
                        } => installed_version_id,
                        _ => &file.sha1,
                    };
                    seen.insert(hash.clone());
                    by_hash.get(hash.as_str())
                }
            }
            .copied();
            let enabled = installed.map_or_else(
                || {
                    let setting = overrides
                        .get(&(bundle.archive.manifest.name.clone(), pid.clone()))
                        .and_then(|value| OverrideType::parse(value))
                        .or_else(|| {
                            suppressed
                                .contains(pid.as_str())
                                .then_some(OverrideType::Disabled)
                        });
                    opted_in && oneclient_core::effective_enabled(file, setting)
                },
                |info| info.enabled,
            );
            mods.push(CountedMod {
                hash: installed.map(|info| info.hash.as_str()),
                identity: mod_identity(
                    meta.get(&(file.kind.metadata_provider(), file.kind.metadata_id())),
                    || file.display_name(),
                ),
                bundled: true,
                visible_and_enabled: !file.hidden && enabled,
            });
        }
    }

    for info in content {
        if seen.contains(&info.hash)
            || info
                .project_id
                .as_ref()
                .is_some_and(|pid| seen.contains(pid))
        {
            continue;
        }
        let key = (
            info.provider.unwrap_or(ProviderId::Local),
            info.project_id.as_ref().unwrap_or(&info.hash).clone(),
        );
        mods.push(CountedMod {
            hash: Some(&info.hash),
            identity: mod_identity(meta.get(&key), || {
                info.display_name
                    .as_ref()
                    .unwrap_or(&info.file_name)
                    .clone()
            }),
            bundled: false,
            visible_and_enabled: info.enabled,
        });
    }

    let present: HashSet<_> = mods.iter().filter_map(|item| item.hash).collect();
    let mut ignored = HashSet::new();
    let mut owns_copies = HashSet::new();
    for (used, copies) in &shadowed.copies {
        if present.contains(used.as_str()) {
            for copy in copies.iter().filter(|hash| present.contains(hash.as_str())) {
                ignored.insert(copy.as_str());
                owns_copies.insert(used.as_str());
            }
        }
    }
    mods.retain(|item| !item.hash.is_some_and(|hash| ignored.contains(hash)));
    // Hand-installed matches remain separate unless the loader explicitly skipped them.
    // A bundle winner with actual copies also keeps its own row.
    let hand_installed: HashSet<_> = mods
        .iter()
        .filter(|item| !item.bundled)
        .filter_map(|item| item.identity.as_ref())
        .collect();
    mods.iter()
        .filter(|item| {
            item.visible_and_enabled
                && (!item.bundled
                    || item.hash.is_some_and(|hash| owns_copies.contains(hash))
                    || !item
                        .identity
                        .as_ref()
                        .is_some_and(|id| hand_installed.contains(id)))
        })
        .count()
}

/// What the instance already knows about itself, so the page is useful before any play history
fn instance_facts(cluster: &Cluster) -> Vec<(&'static str, String)> {
    let loader = if cluster.mc_loader.is_modded() {
        match cluster.mc_loader_version.as_deref() {
            Some(version) => format!("{} {version}", cluster.mc_loader),
            None => cluster.mc_loader.to_string(),
        }
    } else {
        t("oneclient.cluster.overview.facts.vanilla").to_string()
    };
    let created = cluster.created_at.map_or_else(
        || t("oneclient.cluster.overview.facts.unknown").to_string(),
        |created| {
            created
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
                .to_string()
        },
    );
    let folder = if cluster.uses_dedicated_dir() {
        t("oneclient.cluster.overview.facts.folder.dedicated")
    } else {
        t("oneclient.cluster.overview.facts.folder.shared")
    };

    vec![
        (
            t("oneclient.cluster.overview.facts.version"),
            cluster.mc_version.clone(),
        ),
        (t("oneclient.cluster.overview.facts.loader"), loader),
        (
            t("oneclient.cluster.overview.facts.last_played"),
            last_played_label(cluster.last_played),
        ),
        (t("oneclient.cluster.overview.facts.created"), created),
        (
            t("oneclient.cluster.overview.facts.folder"),
            folder.to_string(),
        ),
    ]
}

fn fact_tile(name: &'static str, value: String) -> Element {
    rect()
        .vertical()
        .width(Size::flex(1.0))
        .spacing(4.)
        .padding(Gaps::new_symmetric(12., 14.))
        .corner_radius(rounded(SURFACE_RADIUS))
        .background(colors::card())
        .border(border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner))
        .child(
            label()
                .text(name)
                .font_size(text_size(12.))
                .max_lines(1)
                .color(crate::view::app::settings::readable_secondary()),
        )
        .child(
            label()
                .text(value)
                .font_size(text_size(14.))
                .font_weight(FontWeight::SEMI_BOLD)
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .width(Size::fill())
                .color(colors::fg_primary()),
        )
        .into_element()
}

/// The message in place of play history, centered in a block sized to a share of the pane
fn activity_notice(icon: IconType, title: &str, hint: Option<&str>, height: f32) -> Element {
    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::px(height))
        .center()
        .spacing(6.)
        .padding(Gaps::new_all(24.))
        .background(colors::card())
        .corner_radius(rounded(SURFACE_RADIUS))
        .border(border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner))
        .child(
            rect()
                .padding(Gaps::new(0., 0., 4., 0.))
                .child(Icon::new(icon).size(28.).color(colors::fg_secondary())),
        )
        .child(
            label()
                .text(title.to_string())
                .width(Size::fill())
                .text_align(TextAlign::Center)
                .font_size(text_size(14.))
                .font_weight(FontWeight::SEMI_BOLD)
                .color(colors::fg_primary()),
        )
        .maybe_child(hint.map(|hint| {
            label()
                .text(hint.to_string())
                .width(Size::fill())
                .text_align(TextAlign::Center)
                .font_size(text_size(12.))
                .color(crate::view::app::settings::readable_secondary())
        }))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_count_is_unavailable_on_failure_instead_of_zero() {
        assert_eq!(mod_count_state(true, false), ModCountState::Unavailable);
        assert_eq!(mod_count_state(true, true), ModCountState::Unavailable);
        assert_eq!(mod_count_state(false, true), ModCountState::Loading);
        assert_eq!(mod_count_state(false, false), ModCountState::Ready);
    }

    #[test]
    fn indexed_count_matches_mods_for_hand_installed_copies_and_bundle_overrides() {
        use crate::view::app::cluster::mods::fold_mod_copies;
        use crate::view::app::cluster::package_manager::bundle_packages;
        use crate::view::onboarding::test_support::{archive, file};
        use oneclient_core::SeenStatus;

        let linked = |hash: &str| LinkedArtifactInfo {
            hash: hash.into(),
            cluster_file_name: format!("{hash}.jar"),
            enabled: true,
            content_type: ContentType::Mod,
            file_name: format!("{hash}.jar"),
            project_id: None,
            version_id: None,
            display_name: None,
            display_version: None,
            provider: None,
            published_at: None,
            added_at: None,
            seen_status: SeenStatus::Seen,
            size_bytes: None,
        };
        let files = vec![
            file("bundle-copy", true, false),
            file("bundle-winner", true, false),
            file("hidden", true, true),
            file("optional", false, false),
            file("removed", true, false),
        ];
        let archive = archive("Mods", true, files.clone());
        let overrides = HashMap::from([
            (
                (archive.manifest.name.clone(), "optional".into()),
                "enabled".into(),
            ),
            (("Old bundle".into(), "removed".into()), "removed".into()),
        ]);
        let bundles = [BundleWithUpdateStatus {
            archive,
            files: files
                .into_iter()
                .map(|file| (file, FileUpdateStatus::UpToDate))
                .collect(),
            has_updates: false,
            taken: true,
            opted_in_types: [ContentType::Mod].into(),
        }];
        let content = [
            "hand-one",
            "hand-two",
            "ignored",
            "bundle-winner",
            "old-copy",
        ]
        .map(linked);
        let meta: PackageMetaMap = content
            .iter()
            .map(|info| info.hash.as_str())
            .chain(["bundle-copy"])
            .map(|hash| {
                let meta = CachedPackageMeta {
                    provider: ProviderId::Local,
                    project_id: hash.into(),
                    name: if hash == "bundle-copy" {
                        "EXAMPLE"
                    } else {
                        "Example"
                    }
                    .into(),
                    summary: String::new(),
                    author: "Author".into(),
                    icon_url: None,
                };
                ((meta.provider, meta.project_id.clone()), meta)
            })
            .collect();

        let check = |shadowed: &DuplicateMods, expected: usize| {
            let rows = bundle_packages(
                content.to_vec(),
                &bundles,
                &overrides,
                &meta,
                &HashSet::new(),
                ContentType::Mod,
            );
            let folded = fold_mod_copies(rows, shadowed);
            let list_count = folded
                .iter()
                .filter(|row| row.opted_in && !row.deleted && !row.hidden && row.enabled)
                .count();
            assert_eq!(list_count, expected);
            assert_eq!(
                indexed_mod_count(&content, &bundles, &overrides, &meta, shadowed),
                list_count
            );
        };
        let mut shadowed = DuplicateMods::default();
        // Four loose installs remain distinct even with identical metadata. Both matching
        // bundles fold away, leaving those four plus the explicitly enabled optional mod.
        check(&shadowed, 5);
        shadowed
            .copies
            .insert("missing".into(), vec!["hand-two".into()]);
        check(&shadowed, 5);
        shadowed
            .copies
            .insert("hand-one".into(), vec!["ignored".into()]);
        shadowed
            .copies
            .insert("bundle-winner".into(), vec!["old-copy".into()]);
        // Two loose installs, the bundle that owns a skipped copy, and the optional mod.
        check(&shadowed, 4);
    }

    #[test]
    fn the_activity_block_takes_28_percent_of_the_pane_between_160_and_240() {
        assert_eq!(activity_height(371.), 160.);
        assert!((activity_height(725.) - 203.).abs() < 0.01);
        assert_eq!(activity_height(859.), 240.);
    }

    #[test]
    fn fact_tiles_spread_evenly_over_the_fewest_rows() {
        assert_eq!(balanced_columns(6, 3), 3);
        assert_eq!(balanced_columns(6, 2), 2);
        assert_eq!(balanced_columns(5, 3), 3);
        assert_eq!(balanced_columns(4, 3), 2);
        assert_eq!(balanced_columns(6, 5), 3);
        assert_eq!(balanced_columns(6, 1), 1);
    }
}
