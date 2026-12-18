mod index;
mod install_target;
mod package;

pub use index::Browser;
use index::state_key;
pub(crate) use index::{browsable_type, encode_package_id};

mod modpack_prompt;
mod world_prompt;
use modpack_prompt::{
    ModpackInstancePrompt, ModpackLoaderPrompt, ModpackVersionPrompt, cluster_version,
    cluster_versions, install_pick, instance_choices, loader_options, minecraft_choices,
    prefer_release,
};
use world_prompt::WorldInstallPrompt;

/// Projects shipping both a mod and a data pack tag the mod files with a loader
fn preferred_version<'a>(
    versions: &'a [oneclient_content::packages::types::VersionSummary],
    content_type: oneclient_content::packages::ContentType,
    installed: Option<&Installed>,
) -> Option<&'a oneclient_content::packages::types::VersionSummary> {
    let loaderless = content_type == ContentType::DataPack;
    let pool = versions
        .iter()
        .filter(move |v| !loaderless || v.loaders.is_empty());
    let prerelease_installed = pool.clone().any(|v| {
        !matches!(v.release_type, ReleaseType::Release)
            && installed.is_some_and(|i| i.is_version(&v.version_id))
    });
    if prerelease_installed {
        return pool.clone().next();
    }
    prefer_release(pool)
}
// Limit a latest-data-pack lookup without restricting the version-history pager.
const DATAPACK_VERSION_LIMIT: usize = 200;

pub use package::BrowserPackage;

fn ownership_ready(required: bool, busy: bool, failed: bool) -> bool {
    !required || (!busy && !failed)
}

/// What the instance already has
#[derive(Clone, PartialEq)]
struct Ownership {
    ready: bool,
    settled: bool,
    error: Option<String>,
    installed: Rc<HashMap<(ProviderId, String), Installed>>,
}

/// Memoized so the installed map is rebuilt only when a query changes: the page renders on every
/// frame of the results slide. The handler refetches whichever of the queries failed
fn use_ownership(cluster_id: i64, content_type: ContentType) -> (Ownership, EventHandler<()>) {
    let content = use_cluster_content(cluster_id, content_type);
    let bundles = use_bundles_with_status(cluster_id);
    let overrides = use_bundle_overrides(cluster_id);

    let ownership = use_memo(move || {
        let tracked = !matches!(content_type, ContentType::DataPack | ContentType::Modpack);
        let required = tracked && cluster_id != 0;
        let error = required
            .then(|| {
                query_error(&content)
                    .or_else(|| query_error(&bundles))
                    .or_else(|| query_error(&overrides))
            })
            .flatten();
        let linked = settled_or_loading(&content);
        let bundled = settled_or_loading(&bundles);
        let overridden = settled_or_loading(&overrides);
        // A retry in flight reports no error and holds nothing yet, so it must not read as ready
        let missing = linked.is_none() || bundled.is_none() || overridden.is_none();
        let installed = if tracked {
            installed_map(
                linked.unwrap_or_default(),
                &bundled.unwrap_or_default(),
                &overridden.unwrap_or_default(),
            )
        } else {
            HashMap::new()
        };
        Ownership {
            ready: ownership_ready(required, missing, error.is_some()),
            settled: !(query_is_busy(&content)
                || query_is_busy(&bundles)
                || query_is_busy(&overrides)),
            error,
            installed: Rc::new(installed),
        }
    });

    let retry = EventHandler::new(move |()| {
        if query_error(&content).is_some() {
            content.invalidate();
        }
        if query_error(&bundles).is_some() {
            bundles.invalidate();
        }
        if query_error(&overrides).is_some() {
            overrides.invalidate();
        }
    });

    let current = ownership.read().clone();
    (current, retry)
}

fn settled_page(page: usize, total: usize, page_size: usize, settled: bool) -> usize {
    if settled {
        page.min(total.div_ceil(page_size).saturating_sub(1))
    } else {
        page
    }
}

pub(crate) const fn uses_loader(content_type: ContentType) -> bool {
    matches!(content_type, ContentType::Mod | ContentType::Modpack)
}

const CURSEFORGE_MODPACK_VERSIONS: usize = 50;

/// Cards and the package page share one query so both pick the same version
pub(crate) fn versions_request(
    content_type: ContentType,
    provider: ProviderId,
    game_version: Option<String>,
    loader: Option<GameLoader>,
    add_to: Option<(String, GameLoader)>,
) -> (Option<String>, Option<GameLoader>, usize) {
    if content_type != ContentType::Modpack {
        let limit = if content_type == ContentType::DataPack {
            DATAPACK_VERSION_LIMIT
        } else {
            VERSIONS_PAGE_SIZE
        };
        return (game_version, loader, limit);
    }
    match add_to {
        Some((version, loader)) => (
            Some(version),
            Some(loader).filter(|l| l.is_modded()),
            ALL_VERSIONS,
        ),
        None if provider == ProviderId::CurseForge => {
            (game_version, loader, CURSEFORGE_MODPACK_VERSIONS)
        }
        None => (game_version, loader, ALL_VERSIONS),
    }
}

pub(crate) fn use_saved_override(
    cluster_id: i64,
    package_type: &str,
    pick_cluster: bool,
) -> Option<SearchOverride> {
    use_browser_state_store()
        .read()
        .get(&state_key(cluster_id, package_type, pick_cluster))
        .and_then(|saved| saved.search_override.clone())
}

pub(crate) fn use_version_filter(
    cluster_id: i64,
    content_type: ContentType,
    search_override: Option<SearchOverride>,
) -> (Option<String>, Option<GameLoader>, IncompatibleMode) {
    let compat = *use_browser_compat().read();
    let cluster = use_cluster(cluster_id);
    let uses_loader = uses_loader(content_type);

    if content_type == ContentType::Modpack {
        return (
            search_override.as_ref().and_then(|o| o.version.clone()),
            search_override.and_then(|o| o.loader),
            IncompatibleMode::Refuse,
        );
    }
    if let Some(o) = search_override {
        return (
            o.version,
            o.loader.filter(|_| uses_loader),
            IncompatibleMode::Ask,
        );
    }
    match (compat, cluster) {
        (true, Some(c)) => (
            Some(c.mc_version),
            uses_loader.then_some(c.mc_loader),
            IncompatibleMode::Refuse,
        ),
        _ => (None, None, IncompatibleMode::Refuse),
    }
}

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use freya::prelude::*;
use oneclient_common::domain::GameLoader;
use oneclient_content::packages::types::ReleaseType;
use oneclient_content::packages::{ContentType, ProviderId};
use oneclient_core::{
    BundleFileKind, BundleWithUpdateStatus, FileUpdateStatus, LinkedArtifactInfo,
};
use oneclient_db::models::OverrideType;

use crate::components::{Button, Icon, IconType, set_enabled_action};
use crate::hooks::{
    ALL_VERSIONS, ClusterAction, SearchOverride, VERSIONS_PAGE_SIZE, loaded_image,
    mutation_is_running, query_error, query_is_busy, settled_or_loading, use_browser_compat,
    use_browser_state_store, use_bundle_overrides, use_bundles_with_status, use_cached_image,
    use_cluster, use_cluster_content, use_cluster_mutation,
};
use crate::i18n::t;
use crate::install::IncompatibleMode;
use crate::theme::{colors, rounded, text_size};
use crate::ui::{ImageFallbackExt, border_all_color};

/// Small controls follow the glass capsules next to them instead of adding a third corner size
pub(crate) fn control_radius(height: f32, fallback: f32) -> CornerRadius {
    if colors::active_theme().liquid_glass {
        CornerRadius::new_all(height / 2.)
    } else {
        rounded(fallback)
    }
}

/// How a provider list stands: kept apart so a failure or a fetch in flight never reads as "nothing here"
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListStatus {
    Loading,
    Failed,
    Ready,
}

impl ListStatus {
    /// Whatever is already on screen wins: a failed refetch over shown results keeps the results
    pub(crate) fn of(has_items: bool, loading: bool, failed: bool) -> Self {
        if has_items {
            Self::Ready
        } else if failed {
            Self::Failed
        } else if loading {
            Self::Loading
        } else {
            Self::Ready
        }
    }
}

/// A provider request that failed: says so and offers Retry, in place of the empty or loading copy
pub(crate) fn load_failed(message: &'static str, on_retry: impl FnMut(()) + 'static) -> Element {
    let mut on_retry = on_retry;
    rect()
        .vertical()
        .width(Size::fill())
        .cross_align(Alignment::Center)
        .padding(Gaps::new_all(32.))
        .spacing(10.)
        .child(
            Icon::new(IconType::AlertCircle)
                .size(24.)
                .color(colors::fg_secondary()),
        )
        .child(
            label()
                .text(message)
                .text_align(TextAlign::Center)
                .font_size(text_size(13.))
                .color(colors::fg_primary()),
        )
        .child(
            Button::new()
                .secondary()
                .small()
                .on_press(move |_| on_retry(()))
                .child(Icon::new(IconType::RefreshCw01).size(13.))
                .text(t("oneclient.common.retry")),
        )
        .into_element()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum InstallSource {
    Manual,
    Bundled,
}

impl InstallSource {
    fn label(self) -> &'static str {
        match self {
            Self::Manual => t("oneclient.browser.common.source.installed"),
            Self::Bundled => t("oneclient.browser.common.source.bundled"),
        }
    }

    /// Bundled reads blue rather than green the cluster's bundle put it there not the user
    fn color(self) -> Color {
        match self {
            Self::Manual => colors::success(),
            Self::Bundled => colors::code_info(),
        }
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct BundlePin {
    pub bundle_name: String,
    pub package_id: String,
    pub manifest_default: bool,
    pub removed: bool,
}

#[derive(Clone, PartialEq)]
pub(crate) struct InstalledVersion {
    pub version_id: String,
    pub display_version: Option<String>,
    /// The artifact to remove
    /// `None` when a bundle names this version but nothing is linked
    pub hash: Option<String>,
    pub enabled: bool,
    pub source: InstallSource,
    pub bundle: Option<BundlePin>,
}

impl InstalledVersion {
    pub fn enable_action(&self, cluster_id: i64) -> Option<ClusterAction> {
        let pin = self.bundle.as_ref()?;
        if pin.removed || self.hash.is_none() {
            return Some(ClusterAction::SetBundlePackageRemoved {
                cluster_id,
                bundle_name: pin.bundle_name.clone(),
                package_id: pin.package_id.clone(),
                hash: self.hash.clone(),
                removed: false,
            });
        }
        set_enabled_action(
            cluster_id,
            self.hash.as_deref(),
            Some(&pin.bundle_name),
            &pin.package_id,
            pin.manifest_default,
            true,
        )
    }
}

/// Holds every version found rather than an arbitrary winner a cluster can end up with more than one
#[derive(Clone, PartialEq)]
pub(crate) struct Installed {
    /// A bundle claiming the project wins over a hand-installed copy
    pub source: InstallSource,
    pub bundled_version: Option<String>,
    pub versions: Vec<InstalledVersion>,
    unversioned_enabled: Option<bool>,
}

impl Installed {
    pub fn is_version(&self, version_id: &str) -> bool {
        self.versions
            .iter()
            .any(|v| v.version_id == version_id && v.hash.is_some())
    }

    fn has_link(&self) -> bool {
        self.unversioned_enabled.is_some() || self.versions.iter().any(|v| v.hash.is_some())
    }

    pub fn find_version(&self, version_id: &str) -> Option<&InstalledVersion> {
        self.versions.iter().find(|v| v.version_id == version_id)
    }

    pub fn bundled_version_label(&self) -> Option<String> {
        let version_id = self.bundled_version.as_ref()?;

        Some(
            self.find_version(version_id)
                .and_then(|version| version.display_version.clone())
                .unwrap_or_else(|| version_id.clone()),
        )
    }

    pub fn conflicts_with_bundle(&self, version_id: &str) -> bool {
        self.source == InstallSource::Bundled && self.bundled_version.as_deref() != Some(version_id)
    }

    /// Counts linked artifacts only a bundle pin the cluster never downloaded is not a second copy
    pub fn is_duplicated(&self) -> bool {
        self.versions.iter().filter(|v| v.hash.is_some()).count() > 1
    }

    pub fn disabled_bundled(&self) -> Option<&InstalledVersion> {
        if self.unversioned_enabled == Some(true) || self.versions.iter().any(|v| v.enabled) {
            return None;
        }
        self.versions.iter().find(|v| v.bundle.is_some())
    }
}

/// What the cluster's bundles say about each package whichever bundle lists it, indexed once so every
/// bundled package is a lookup. Reads the same as the Mods page: a declined bundle's overrides say
/// nothing, and Disabled wins over Removed
fn package_overrides<'a>(
    bundles: &'a [BundleWithUpdateStatus],
    overrides: &'a HashMap<(String, String), String>,
) -> HashMap<&'a str, OverrideType> {
    let declined: HashSet<&str> = bundles
        .iter()
        .filter(|bundle| !bundle.taken)
        .map(|bundle| bundle.archive.manifest.name.as_str())
        .collect();
    let mut index = HashMap::new();
    for ((bundle_name, package_id), value) in overrides {
        if declined.contains(bundle_name.as_str()) {
            continue;
        }
        match OverrideType::parse(value) {
            Some(OverrideType::Disabled) => {
                index.insert(package_id.as_str(), OverrideType::Disabled);
            }
            Some(OverrideType::Removed) => {
                index
                    .entry(package_id.as_str())
                    .or_insert(OverrideType::Removed);
            }
            Some(OverrideType::Enabled) | None => {}
        }
    }
    index
}

/// Local files and a bundle's external files are left out they have no project id to match against
pub(crate) fn installed_map(
    content: Vec<LinkedArtifactInfo>,
    bundles: &[BundleWithUpdateStatus],
    overrides: &HashMap<(String, String), String>,
) -> HashMap<(ProviderId, String), Installed> {
    let mut map: HashMap<(ProviderId, String), Installed> = HashMap::new();

    for item in content {
        let (Some(provider), Some(project_id)) = (item.provider, item.project_id) else {
            continue;
        };

        // Created even without a recorded version the package is in the cluster it just cannot be tied to a version row
        let installed = map.entry((provider, project_id)).or_insert(Installed {
            source: InstallSource::Manual,
            bundled_version: None,
            versions: Vec::new(),
            unversioned_enabled: None,
        });

        if let Some(version_id) = item.version_id {
            installed.versions.push(InstalledVersion {
                version_id,
                display_version: item.display_version,
                hash: Some(item.hash),
                enabled: item.enabled,
                source: InstallSource::Manual,
                bundle: None,
            });
        } else {
            installed.unversioned_enabled =
                Some(installed.unversioned_enabled.unwrap_or(false) || item.enabled);
        }
    }

    // Look up the bundle's tracked release when it differs from the current
    // manifest. A missing pin still belongs in the map alongside manual links.
    let shared_overrides = package_overrides(bundles, overrides);
    for bundle in bundles {
        let bundle_name = &bundle.archive.manifest.name;
        for (file, status) in &bundle.files {
            if !bundle.opted_in_types.contains(&file.content_type()) {
                continue;
            }
            let BundleFileKind::Managed {
                provider,
                project_id,
                version_id,
                ..
            } = &file.kind
            else {
                continue;
            };
            let bundle_version = match status {
                FileUpdateStatus::UpdateAvailable {
                    installed_version_id,
                    ..
                } if !installed_version_id.is_empty() => installed_version_id,
                _ => version_id,
            };
            let package_id = file.kind.package_id();
            let shared = shared_overrides.get(package_id.as_str()).copied();
            // This bundle's own override first, then what the other taken bundles say
            let user_override = overrides
                .get(&(bundle_name.clone(), package_id.clone()))
                .and_then(|value| OverrideType::parse(value))
                .filter(|ty| bundle.taken || *ty != OverrideType::Removed)
                .or(shared);
            let pin = BundlePin {
                bundle_name: bundle_name.clone(),
                package_id,
                manifest_default: file.enabled,
                removed: shared == Some(OverrideType::Removed)
                    && user_override != Some(OverrideType::Enabled),
            };
            let installed = map
                .entry((*provider, project_id.clone()))
                .or_insert_with(|| Installed {
                    source: InstallSource::Bundled,
                    bundled_version: None,
                    versions: Vec::new(),
                    unversioned_enabled: None,
                });
            installed.source = InstallSource::Bundled;
            installed.bundled_version = Some(bundle_version.clone());

            if let Some(version) = installed
                .versions
                .iter_mut()
                .find(|v| v.version_id == *bundle_version)
            {
                version.source = InstallSource::Bundled;
                version.bundle.get_or_insert(pin);
            } else {
                installed.versions.push(InstalledVersion {
                    version_id: bundle_version.clone(),
                    display_version: None,
                    hash: None,
                    enabled: !pin.removed && oneclient_core::effective_enabled(file, user_override),
                    source: InstallSource::Bundled,
                    bundle: Some(pin),
                });
            }
        }
    }

    map
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum EnableVariant {
    Sidebar,
    Card { height: f32 },
    VersionRow,
}

#[derive(PartialEq)]
pub(crate) struct EnableButton {
    pub action: ClusterAction,
    pub variant: EnableVariant,
}

impl Component for EnableButton {
    fn render(&self) -> impl IntoElement {
        let mutation = use_cluster_mutation();
        let running = mutation_is_running(&mutation);
        let action = self.action.clone();

        let button = Button::new()
            .enabled(!running)
            .on_press(move |_| mutation.mutate(action.clone()));

        match self.variant {
            EnableVariant::Sidebar => button
                .primary()
                .width(Size::fill())
                .child(Icon::new(IconType::CheckCircle).size(14.))
                .text(if running {
                    t("oneclient.browser.common.enabling_ellipsis")
                } else {
                    t("oneclient.browser.common.enable")
                })
                .into_element(),
            EnableVariant::Card { height } => rect()
                .on_press(|e: Event<PressEventData>| e.stop_propagation())
                .child(
                    button
                        .primary()
                        .small()
                        .height(Size::px(height))
                        .padding(Gaps::new_symmetric(0., 11.))
                        .corner_radius(control_radius(height, 6.))
                        .child(
                            Icon::new(if running {
                                IconType::Loading02
                            } else {
                                IconType::CheckCircle
                            })
                            .size(12.)
                            .color(colors::fg_primary()),
                        )
                        .child(
                            label()
                                .text(if running {
                                    t("oneclient.browser.common.enabling")
                                } else {
                                    t("oneclient.browser.common.enable")
                                })
                                .font_size(text_size(11.))
                                .font_weight(FontWeight::SEMI_BOLD)
                                .max_lines(1)
                                .color(colors::fg_primary()),
                        ),
                )
                .into_element(),
            EnableVariant::VersionRow => button
                .secondary()
                .small()
                .text(t("oneclient.browser.common.enable"))
                .into_element(),
        }
    }
}

pub(crate) fn installed_badge(installed: InstallSource, font_size: f32) -> impl IntoElement {
    badge(installed, font_size, installed.color().with_a(38), None)
}

/// Which of several installed versions the game actually loads
pub(crate) fn activity_badge(active: bool) -> impl IntoElement {
    let (text, color) = if active {
        (t("oneclient.browser.common.active"), colors::brand())
    } else {
        (
            t("oneclient.browser.common.inactive"),
            colors::fg_secondary(),
        )
    };

    // No icon three pills in a row all wearing a tick reads as decoration
    rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .padding(Gaps::new_symmetric(2., 8.))
        .corner_radius(rounded(999.))
        .background(color.with_a(38))
        .child(
            label()
                .text(text)
                .font_size(text_size(11.))
                .max_lines(1)
                .color(color),
        )
}

fn badge(
    installed: InstallSource,
    font_size: f32,
    background: Color,
    border: Option<Color>,
) -> impl IntoElement {
    let color = installed.color();

    rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(4.)
        .padding(Gaps::new_symmetric(2., 8.))
        .corner_radius(rounded(999.))
        .background(background)
        .map(border, |el, border| el.border(border_all_color(1., border)))
        .child(
            Icon::new(IconType::CheckCircle)
                .size(font_size)
                .color(color),
        )
        .child(
            label()
                .text(installed.label())
                .font_size(text_size(font_size))
                .max_lines(1)
                .color(color),
        )
}

#[derive(PartialEq)]
pub(crate) struct Thumbnail {
    icon_url: Option<String>,
    size: f32,
    radius: f32,
    key: DiffKey,
}

impl Thumbnail {
    pub fn new(icon_url: Option<String>, size: f32) -> Self {
        Self {
            icon_url,
            size,
            radius: 10.,
            key: DiffKey::None,
        }
    }

    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }
}

impl KeyExt for Thumbnail {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for Thumbnail {
    fn render(&self) -> impl IntoElement {
        let size = self.size;
        let radius = self.radius;
        let query = use_cached_image(self.icon_url.clone(), 256);
        let loaded = loaded_image(self.icon_url.as_deref(), &query);

        let placeholder = thumbnail_placeholder(size, radius, 0.4);

        match loaded {
            Some((url, bytes)) => ImageViewer::new((url, bytes))
                .width(Size::px(size))
                .height(Size::px(size))
                .aspect_ratio(AspectRatio::Min)
                .corner_radius(rounded(radius))
                .fallback(placeholder)
                .into_element(),
            None => placeholder,
        }
    }
}

fn thumbnail_placeholder(size: f32, radius: f32, icon_ratio: f32) -> Element {
    rect()
        .center()
        .width(Size::px(size))
        .height(Size::px(size))
        .corner_radius(rounded(radius))
        .background(colors::component_bg())
        .child(
            Icon::new(IconType::DotsGrid)
                .size(size * icon_ratio)
                .color(colors::fg_secondary()),
        )
        .into_element()
}

#[derive(PartialEq)]
pub(crate) struct PackageBanner {
    icon_url: Option<String>,
    height: f32,
    key: DiffKey,
}

impl PackageBanner {
    pub fn new(icon_url: Option<String>, height: f32) -> Self {
        Self {
            icon_url,
            height,
            key: DiffKey::None,
        }
    }
}

impl KeyExt for PackageBanner {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for PackageBanner {
    fn render(&self) -> impl IntoElement {
        let h = self.height;
        let icon = h * 0.62;
        let query = use_cached_image(self.icon_url.clone(), 256);
        let loaded = loaded_image(self.icon_url.as_deref(), &query);

        let banner = rect()
            .width(Size::fill())
            .height(Size::px(h))
            .center()
            .overflow(Overflow::Clip)
            .background(colors::page_elevated());

        let icon_placeholder = thumbnail_placeholder(icon, 10., 0.45);

        match loaded {
            Some((url, bytes)) => banner
                .child(
                    rect()
                        .position(Position::new_absolute().top(0.).left(0.))
                        .width(Size::fill())
                        .height(Size::fill())
                        .overflow(Overflow::Clip)
                        .child(
                            ImageViewer::new((url.clone(), bytes.clone()))
                                .width(Size::fill())
                                .height(Size::fill())
                                .aspect_ratio(AspectRatio::Max)
                                .image_cover(ImageCover::Center)
                                .fallback(rect().width(Size::fill()).height(Size::fill())),
                        )
                        .layer(Layer::Relative(1)),
                )
                .child({
                    rect()
                        .position(Position::new_absolute().top(0.).left(0.))
                        .width(Size::fill())
                        .height(Size::fill())
                        .backdrop_blur(12.)
                        .background(colors::page_elevated().with_a(120))
                        .overflow(Overflow::Clip)
                        .layer(Layer::Relative(3))
                        .into_element()
                })
                .child({
                    rect()
                        .width(Size::px(icon))
                        .height(Size::px(icon))
                        .child(
                            ImageViewer::new((url, bytes))
                                .width(Size::px(icon))
                                .height(Size::px(icon))
                                .aspect_ratio(AspectRatio::Min)
                                .corner_radius(rounded(10.))
                                .fallback(icon_placeholder.clone()),
                        )
                        .layer(Layer::Relative(5))
                        .into_element()
                }),
            None => banner.child(icon_placeholder),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::onboarding::test_support::archive;
    use oneclient_content::packages::ContentType;
    use oneclient_core::BundleFile;

    #[test]
    fn ownership_must_finish_successfully_before_installing() {
        assert!(!ownership_ready(true, true, false));
        assert!(!ownership_ready(true, false, true));
        assert!(ownership_ready(true, false, false));
        assert!(ownership_ready(false, true, true));
    }

    #[test]
    fn settled_totals_clamp_the_requested_page_but_loading_does_not() {
        assert_eq!(settled_page(4, 21, 20, false), 4);
        assert_eq!(settled_page(4, 21, 20, true), 1);
        assert_eq!(settled_page(4, 0, 20, true), 0);
        assert_eq!(settled_page(1, 40, 20, true), 1);
    }

    #[test]
    fn the_latest_install_skips_a_newer_beta_for_a_release() {
        use oneclient_content::packages::types::VersionSummary;

        let version = |id: &str, release_type, loaders: Vec<GameLoader>| VersionSummary {
            version_id: id.to_string(),
            project_id: String::new(),
            name: String::new(),
            version_number: String::new(),
            published: Default::default(),
            release_type,
            game_versions: vec!["26.2".to_string()],
            loaders,
            downloads: 0,
            file_size: 0,
            dependencies: Vec::new(),
            blocked: false,
        };
        let pick = |versions: &[VersionSummary], content_type| {
            preferred_version(versions, content_type, None).map(|v| v.version_id.clone())
        };
        let fabric = || vec![GameLoader::Fabric];

        let sodium = [
            version("0.9.4-beta.1", ReleaseType::Beta, fabric()),
            version("0.9.2", ReleaseType::Release, fabric()),
        ];
        assert_eq!(pick(&sodium, ContentType::Mod), Some("0.9.2".into()));

        let betas = [
            version("b2", ReleaseType::Beta, fabric()),
            version("a1", ReleaseType::Alpha, fabric()),
        ];
        assert_eq!(pick(&betas, ContentType::Mod), Some("b2".into()));

        let datapack = [
            version("mod", ReleaseType::Release, fabric()),
            version("pack-beta", ReleaseType::Beta, Vec::new()),
        ];
        assert_eq!(
            pick(&datapack, ContentType::DataPack),
            Some("pack-beta".into())
        );

        let installed = Installed {
            unversioned_enabled: None,
            source: InstallSource::Manual,
            bundled_version: None,
            versions: vec![InstalledVersion {
                version_id: "0.9.4-beta.1".to_string(),
                display_version: None,
                hash: Some("linked-beta".to_owned()),
                enabled: true,
                source: InstallSource::Manual,
                bundle: None,
            }],
        };
        let kept = preferred_version(&sodium, ContentType::Mod, Some(&installed));
        assert_eq!(kept.map(|v| v.version_id.as_str()), Some("0.9.4-beta.1"));

        let newer_beta = [
            version("0.9.4-beta.3", ReleaseType::Beta, fabric()),
            version("0.9.4-beta.1", ReleaseType::Beta, fabric()),
            version("0.9.2", ReleaseType::Release, fabric()),
        ];
        let offered = preferred_version(&newer_beta, ContentType::Mod, Some(&installed));
        assert_eq!(offered.map(|v| v.version_id.as_str()), Some("0.9.4-beta.3"));
    }

    #[test]
    fn a_card_asks_for_the_versions_its_button_installs() {
        let version = || Some("1.21.1".to_string());
        let fabric = Some(GameLoader::Fabric);
        let request = |content_type, provider, add_to: Option<GameLoader>| {
            versions_request(
                content_type,
                provider,
                version(),
                fabric,
                add_to.map(|loader| ("1.20.1".to_string(), loader)),
            )
        };
        let (pack, curseforge) = (ContentType::Modpack, ProviderId::CurseForge);
        let target = Some("1.20.1".to_string());

        assert_eq!(
            request(pack, curseforge, Some(GameLoader::Forge)),
            (target.clone(), Some(GameLoader::Forge), ALL_VERSIONS)
        );
        assert_eq!(
            request(pack, curseforge, Some(GameLoader::Vanilla)),
            (target, None, ALL_VERSIONS)
        );
        assert_eq!(
            request(pack, curseforge, None),
            (version(), fabric, CURSEFORGE_MODPACK_VERSIONS)
        );
        assert_eq!(
            request(pack, ProviderId::Modrinth, None),
            (version(), fabric, ALL_VERSIONS)
        );
        assert_eq!(
            request(ContentType::Mod, curseforge, None),
            (version(), fabric, VERSIONS_PAGE_SIZE)
        );
    }

    #[test]
    fn the_modpack_browser_shares_one_state_across_clusters() {
        let standalone = state_key(1, "modpack", true);
        assert_eq!(standalone, state_key(2, "modpack", true));
        assert_ne!(standalone, state_key(1, "modpack", false));
    }

    fn linked(project_id: &str, version_id: Option<&str>, hash: &str) -> LinkedArtifactInfo {
        disabled_linked(project_id, version_id, hash, true)
    }

    fn disabled_linked(
        project_id: &str,
        version_id: Option<&str>,
        hash: &str,
        enabled: bool,
    ) -> LinkedArtifactInfo {
        LinkedArtifactInfo {
            hash: hash.to_string(),
            cluster_file_name: format!("{hash}.jar"),
            enabled,
            content_type: ContentType::Mod,
            file_name: format!("{hash}.jar"),
            size_bytes: None,
            project_id: Some(project_id.to_string()),
            version_id: version_id.map(Into::into),
            display_name: None,
            display_version: None,
            provider: Some(ProviderId::Modrinth),
            published_at: None,
            added_at: None,
            seen_status: oneclient_core::SeenStatus::Seen,
        }
    }

    fn versioned(
        project_id: &str,
        version_id: &str,
        hash: &str,
        display_version: &str,
    ) -> LinkedArtifactInfo {
        LinkedArtifactInfo {
            display_version: Some(display_version.to_string()),
            ..linked(project_id, Some(version_id), hash)
        }
    }

    fn managed(project_id: &str, version_id: &str) -> BundleFile {
        BundleFile {
            enabled: true,
            hidden: false,
            path: format!("mods/{project_id}.jar"),
            size: 1,
            file_type: oneclient_core::BundleFileType::Normal,
            kind: BundleFileKind::Managed {
                provider: ProviderId::Modrinth,
                project_id: project_id.to_string(),
                version_id: version_id.to_string(),
                sha1: format!("sha-{version_id}"),
            },
        }
    }

    fn bundles(files: Vec<BundleFile>) -> Vec<BundleWithUpdateStatus> {
        vec![BundleWithUpdateStatus {
            files: files
                .iter()
                .cloned()
                .map(|f| (f, FileUpdateStatus::UpToDate))
                .collect(),
            archive: archive("performance", true, files),
            has_updates: false,
            opted_in_types: [ContentType::Mod].into(),
            taken: true,
        }]
    }

    fn installed_map(
        content: Vec<LinkedArtifactInfo>,
        bundles: &[BundleWithUpdateStatus],
    ) -> HashMap<(ProviderId, String), Installed> {
        super::installed_map(content, bundles, &HashMap::new())
    }

    fn optional(project_id: &str, version_id: &str) -> BundleFile {
        BundleFile {
            enabled: false,
            ..managed(project_id, version_id)
        }
    }

    fn overridden(
        project_id: &str,
        override_type: OverrideType,
    ) -> HashMap<(String, String), String> {
        HashMap::from([(
            (
                archive("performance", true, Vec::new()).manifest.name,
                project_id.to_string(),
            ),
            override_type.as_str().to_string(),
        )])
    }

    fn entry(map: &HashMap<(ProviderId, String), Installed>, project: &str) -> Installed {
        map.get(&(ProviderId::Modrinth, project.to_string()))
            .expect("project missing from the map")
            .clone()
    }

    #[test]
    fn every_installed_version_of_one_project_is_listed() {
        let map = installed_map(
            vec![
                linked("sodium", Some("v1"), "hash-1"),
                linked("sodium", Some("v2"), "hash-2"),
            ],
            &[],
        );

        let sodium = entry(&map, "sodium");
        assert!(
            sodium.is_version("v1"),
            "the older version is still in there"
        );
        assert!(sodium.is_version("v2"));
        assert_eq!(
            sodium.find_version("v2").and_then(|v| v.hash.clone()),
            Some("hash-2".to_string()),
            "each version carries the artifact the remove button needs"
        );
    }

    #[test]
    fn a_bundle_marks_only_the_version_it_ships() {
        let map = installed_map(
            vec![
                linked("sodium", Some("v1"), "hash-1"),
                linked("sodium", Some("v2"), "hash-2"),
            ],
            &bundles(vec![managed("sodium", "v1")]),
        );

        let sodium = entry(&map, "sodium");
        assert_eq!(
            sodium.source,
            InstallSource::Bundled,
            "the bundle owns the project"
        );
        assert_eq!(
            sodium.find_version("v1").map(|v| v.source),
            Some(InstallSource::Bundled)
        );
        assert_eq!(
            sodium.find_version("v2").map(|v| v.source),
            Some(InstallSource::Manual),
            "a version the user added themselves does not become the bundle's"
        );
    }

    #[test]
    fn an_unlinked_bundle_pin_is_the_fallback() {
        let map = installed_map(Vec::new(), &bundles(vec![managed("sodium", "v1")]));

        let sodium = entry(&map, "sodium");
        assert_eq!(sodium.source, InstallSource::Bundled);
        assert!(!sodium.has_link());
        assert!(!sodium.is_version("v1"));
        assert_eq!(
            sodium.find_version("v1").map(|v| v.hash.clone()),
            Some(None),
            "nothing is linked, so there is no artifact to remove"
        );
    }

    #[test]
    fn a_declined_bundle_does_not_claim_a_manual_link_or_an_unlinked_pin() {
        let mut declined = bundles(vec![managed("sodium", "v1"), managed("lithium", "v1")]);
        declined[0].opted_in_types.clear();
        let map = installed_map(vec![linked("sodium", Some("v1"), "hash-1")], &declined);

        let sodium = entry(&map, "sodium");
        assert_eq!(sodium.source, InstallSource::Manual);
        assert!(sodium.is_version("v1"));
        assert!(!sodium.conflicts_with_bundle("v2"));
        assert!(!map.contains_key(&(ProviderId::Modrinth, "lithium".into())));
    }

    #[test]
    fn the_unlinked_bundle_pin_stays_separate_from_a_linked_version() {
        let map = installed_map(
            vec![linked("sodium", Some("v2"), "hash-2")],
            &bundles(vec![optional("sodium", "v1")]),
        );

        let sodium = entry(&map, "sodium");
        let pin = sodium.find_version("v1").unwrap();
        assert_eq!(pin.hash, None);
        assert!(!pin.enabled);
        assert!(sodium.find_version("v2").unwrap().bundle.is_none());
        assert!(!sodium.is_duplicated());
        assert!(sodium.disabled_bundled().is_none());
    }

    #[test]
    fn only_the_version_the_bundle_pinned_is_free_of_conflict() {
        let map = installed_map(
            vec![linked("sodium", Some("v1"), "hash-1")],
            &bundles(vec![managed("sodium", "v1")]),
        );

        let sodium = entry(&map, "sodium");
        assert!(!sodium.conflicts_with_bundle("v1"));
        assert!(sodium.conflicts_with_bundle("v2"));
    }

    #[test]
    fn a_hand_installed_project_never_conflicts_with_a_bundle() {
        let map = installed_map(vec![linked("sodium", Some("v1"), "hash-1")], &[]);

        assert!(!entry(&map, "sodium").conflicts_with_bundle("v2"));
    }

    #[test]
    fn the_pinned_version_is_labelled_by_its_version_number() {
        let map = installed_map(
            vec![versioned("sodium", "v1", "hash-1", "0.5.8")],
            &bundles(vec![managed("sodium", "v1")]),
        );

        assert_eq!(
            entry(&map, "sodium").bundled_version_label(),
            Some("0.5.8".to_string())
        );
    }

    #[test]
    fn a_pin_with_nothing_linked_falls_back_to_the_raw_id() {
        let map = installed_map(Vec::new(), &bundles(vec![managed("sodium", "v1")]));

        assert_eq!(
            entry(&map, "sodium").bundled_version_label(),
            Some("v1".to_string())
        );
    }

    #[test]
    fn a_single_copy_is_not_a_duplicate() {
        let map = installed_map(vec![linked("sodium", Some("v1"), "hash-1")], &[]);

        assert!(!entry(&map, "sodium").is_duplicated());
    }

    #[test]
    fn an_unlinked_bundle_pin_is_not_a_second_copy() {
        let map = installed_map(Vec::new(), &bundles(vec![managed("sodium", "v1")]));

        assert!(
            !entry(&map, "sodium").is_duplicated(),
            "one pin and nothing linked is not two of anything"
        );
    }

    #[test]
    fn each_copy_reports_whether_the_game_loads_it() {
        let map = installed_map(
            vec![
                disabled_linked("sodium", Some("v1"), "hash-1", false),
                linked("sodium", Some("v2"), "hash-2"),
            ],
            &[],
        );

        let sodium = entry(&map, "sodium");
        assert!(sodium.is_duplicated());
        assert_eq!(sodium.find_version("v1").map(|v| v.enabled), Some(false));
        assert_eq!(sodium.find_version("v2").map(|v| v.enabled), Some(true));
    }

    #[test]
    fn an_artifact_with_no_recorded_version_still_marks_the_project() {
        let map = installed_map(vec![linked("sodium", None, "hash-1")], &[]);

        let sodium = entry(&map, "sodium");
        assert!(
            sodium.versions.is_empty(),
            "there is no version to tie to a row in the list"
        );
        assert_eq!(sodium.source, InstallSource::Manual);
    }

    #[test]
    fn an_optional_mod_never_downloaded_offers_enable_through_the_bundle() {
        let map = installed_map(Vec::new(), &bundles(vec![optional("sodium", "v1")]));

        let sodium = entry(&map, "sodium");
        let disabled = sodium.disabled_bundled().expect("offers enable");
        assert!(matches!(
            disabled.enable_action(7),
            Some(ClusterAction::SetBundlePackageRemoved {
                cluster_id: 7,
                removed: false,
                ..
            })
        ));
    }

    #[test]
    fn an_enabled_pin_waiting_for_sync_does_not_offer_enable() {
        let map = installed_map(Vec::new(), &bundles(vec![managed("sodium", "v1")]));

        assert!(entry(&map, "sodium").disabled_bundled().is_none());
    }

    #[test]
    fn a_disabled_override_on_an_unlinked_pin_offers_enable() {
        let map = super::installed_map(
            Vec::new(),
            &bundles(vec![managed("sodium", "v1")]),
            &overridden("sodium", OverrideType::Disabled),
        );

        let sodium = entry(&map, "sodium");
        assert!(matches!(
            sodium.disabled_bundled().and_then(|v| v.enable_action(7)),
            Some(ClusterAction::SetBundlePackageRemoved { removed: false, .. })
        ));
    }

    #[test]
    fn a_declined_bundles_removal_does_not_mark_a_taken_bundles_mod_removed() {
        let mut bundles = bundles(vec![managed("sodium", "v1")]);
        bundles.push(BundleWithUpdateStatus {
            archive: archive("extras", false, vec![managed("sodium", "v1")]),
            files: vec![(managed("sodium", "v1"), FileUpdateStatus::UpToDate)],
            has_updates: false,
            opted_in_types: Default::default(),
            taken: false,
        });
        let pin = |overrides: &HashMap<(String, String), String>| {
            let map = super::installed_map(Vec::new(), &bundles, overrides);
            let version = entry(&map, "sodium").find_version("v1").cloned().unwrap();
            let removed = version.bundle.as_ref().unwrap().removed;
            (removed, version.enabled)
        };
        let [taken, declined] = [0, 1].map(|index: usize| {
            (
                bundles[index].archive.manifest.name.clone(),
                "sodium".to_string(),
            )
        });
        let removed = OverrideType::Removed.as_str().to_string();

        assert_eq!(
            pin(&HashMap::from([(declined.clone(), removed.clone())])),
            (false, true),
            "a bundle the cluster turned down removes nothing"
        );
        assert_eq!(
            pin(&HashMap::from([(taken.clone(), removed.clone())])),
            (true, false),
            "a taken bundle's removal still counts"
        );

        // The Mods page reads a package another bundle disabled as disabled, not removed
        bundles[1].taken = true;
        let disabled = OverrideType::Disabled.as_str().to_string();
        let both = HashMap::from([(taken, removed), (declined, disabled)]);
        let map = super::installed_map(Vec::new(), &bundles, &both);
        let version = entry(&map, "sodium").find_version("v1").cloned().unwrap();
        assert!(!version.bundle.unwrap().removed);
        assert!(!version.enabled);
    }

    #[test]
    fn a_disabled_linked_bundle_artifact_is_enabled_by_hash() {
        let map = installed_map(
            vec![disabled_linked("sodium", Some("v1"), "hash-1", false)],
            &bundles(vec![managed("sodium", "v1")]),
        );

        let sodium = entry(&map, "sodium");
        assert!(matches!(
            sodium.disabled_bundled().and_then(|v| v.enable_action(7)),
            Some(ClusterAction::SetArtifactEnabled { ref hash, enabled: true, .. }) if hash == "hash-1"
        ));
    }

    #[test]
    fn a_disabled_copy_from_an_older_bundle_pin_still_offers_enable() {
        let mut bundles = bundles(vec![managed("sodium", "v2")]);
        bundles[0].files[0].1 = FileUpdateStatus::UpdateAvailable {
            installed_version_id: "v1".into(),
            new_version_id: "v2".into(),
        };
        let map = installed_map(
            vec![disabled_linked("sodium", Some("v1"), "hash-1", false)],
            &bundles,
        );

        let sodium = entry(&map, "sodium");
        assert_eq!(
            sodium.disabled_bundled().unwrap().hash.as_deref(),
            Some("hash-1")
        );
        assert!(sodium.conflicts_with_bundle("v2"));
    }

    #[test]
    fn another_enabled_copy_hides_enable() {
        let map = installed_map(
            vec![
                disabled_linked("sodium", Some("v1"), "hash-1", false),
                linked("sodium", Some("v2"), "hash-2"),
            ],
            &bundles(vec![managed("sodium", "v1")]),
        );

        assert!(
            entry(&map, "sodium").disabled_bundled().is_none(),
            "enabling the bundle copy would load two"
        );
    }

    #[test]
    fn a_hand_installed_disabled_mod_is_not_offered_enable() {
        let map = installed_map(
            vec![disabled_linked("sodium", Some("v1"), "hash-1", false)],
            &[],
        );

        assert!(entry(&map, "sodium").disabled_bundled().is_none());
    }

    #[test]
    fn a_failed_or_pending_list_never_reads_as_empty() {
        assert_eq!(ListStatus::of(false, true, false), ListStatus::Loading);
        assert_eq!(ListStatus::of(false, false, true), ListStatus::Failed);
        // A settled empty answer is the only real "nothing here"
        assert_eq!(ListStatus::of(false, false, false), ListStatus::Ready);
        // Results already on screen stay through a failed refetch
        assert_eq!(ListStatus::of(true, false, true), ListStatus::Ready);
    }
}
