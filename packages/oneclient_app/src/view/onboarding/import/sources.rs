//! The installs the step offers and the words and pictures used for them

use freya::prelude::*;
use oneclient_common::domain::GameLoader;
use oneclient_core::{ExternalDetection, ExternalInstance, ExternalLauncher};

use crate::AppAssets;
use crate::components::{Icon, IconType};
use crate::hooks::ClusterBundles;
use crate::i18n::{t, tf};
use crate::ui::relative_since;

pub(crate) fn import_key(instance: &ExternalInstance) -> String {
    format!(
        "{}|{}|{}",
        instance.launcher.id(),
        instance.id,
        instance.game_dir.display()
    )
}

pub(crate) fn source_id(detection: &ExternalDetection) -> String {
    format!("{}|{}", detection.launcher.id(), detection.root.display())
}

/// The folder an install is in ("PrismLauncher-2"), from its source id
pub(crate) fn install_folder_of(id: &str) -> Option<String> {
    id.split_once('|')
        .and_then(|(_, root)| std::path::Path::new(root).file_name())
        .map(|folder| folder.to_string_lossy().to_string())
}

/// "Prism Launcher"; "Prism Launcher (PrismLauncher-2)" when `twins`, another
/// install of the same launcher being in the same list, by its folder
pub(crate) fn install_label(launcher: ExternalLauncher, id: &str, twins: bool) -> String {
    let name = launcher.display_name().to_string();
    match install_folder_of(id).filter(|_| twins) {
        Some(folder) => format!("{name} ({folder})"),
        None => name,
    }
}

/// The install's folder, only when another install of its launcher is in
/// `all` and the folder is what tells them apart
pub(crate) fn install_folder(
    detection: &ExternalDetection,
    all: &[ExternalDetection],
) -> Option<String> {
    let twins = all
        .iter()
        .filter(|d| d.launcher == detection.launcher)
        .count()
        > 1;
    install_folder_of(&source_id(detection)).filter(|_| twins)
}

/// The install's name among `all`, with its folder when it has a twin there
pub(crate) fn install_name(detection: &ExternalDetection, all: &[ExternalDetection]) -> String {
    let name = detection.launcher.display_name().to_string();
    match install_folder(detection, all) {
        Some(folder) => format!("{name} ({folder})"),
        None => name,
    }
}

/// A card's second line: the folder first when it tells two installs
/// apart (so it is never the part cut off), then `rest`
pub(crate) fn with_folder(folder: Option<String>, rest: String) -> String {
    match folder {
        Some(folder) => format!("{folder}  ·  {rest}"),
        None => rest,
    }
}

/// The order players are offered launchers in: the featured ones, then
/// the rest by how many players use them
pub(crate) fn launcher_rank(launcher: ExternalLauncher) -> u8 {
    match launcher {
        ExternalLauncher::Lunar => 0,
        ExternalLauncher::Dawn => 1,
        ExternalLauncher::ModrinthApp => 2,
        ExternalLauncher::Prism => 3,
        ExternalLauncher::MinecraftLauncher => 4,
        ExternalLauncher::CurseForge => 5,
        ExternalLauncher::Badlion => 6,
        ExternalLauncher::Feather => 7,
        ExternalLauncher::LabyMod => 8,
        ExternalLauncher::TLauncher => 9,
        ExternalLauncher::AtLauncher => 10,
        ExternalLauncher::GdLauncher => 11,
        ExternalLauncher::FtbApp => 12,
        ExternalLauncher::SkLauncher => 13,
        ExternalLauncher::Technic => 14,
        ExternalLauncher::Hmcl => 15,
        ExternalLauncher::Pcl => 16,
        ExternalLauncher::Xmcl => 17,
        ExternalLauncher::LegacyLauncher => 18,
        ExternalLauncher::NoRisk => 19,
        ExternalLauncher::MultiMc => 20,
        ExternalLauncher::PolyMc => 21,
        ExternalLauncher::GdLauncherLegacy => 22,
        ExternalLauncher::BakaXl => 23,
        ExternalLauncher::Salwyrr => 24,
        ExternalLauncher::PvpLounge => 25,
        ExternalLauncher::Crystal => 26,
        ExternalLauncher::Polymerium => 27,
        ExternalLauncher::Pojav => 28,
    }
}

/// The launchers worth offering, in the order above, each listing what was
/// played last first
pub(crate) fn import_sources(found: Vec<ExternalDetection>) -> Vec<ExternalDetection> {
    let mut found: Vec<ExternalDetection> = found
        .into_iter()
        .filter(|d| d.instances.iter().any(|i| i.unsupported_loader.is_none()))
        .collect();
    for detection in &mut found {
        detection
            .instances
            .sort_by_key(|i| std::cmp::Reverse(i.hints.last_played));
    }
    found.sort_by_key(|d| launcher_rank(d.launcher));
    found
}

/// What the step lists: the installs found on this PC plus any the player
/// pointed at by hand, each install once
pub(crate) fn onboarding_sources(
    found: Option<Vec<ExternalDetection>>,
    extra: &[ExternalDetection],
) -> Vec<ExternalDetection> {
    // One that could not be read would hide the same folder picked by hand
    let mut all = import_sources(found.unwrap_or_default());
    for added in extra {
        if !all.iter().any(|d| d.covers(added)) {
            all.push(added.clone());
        }
    }
    import_sources(all)
}

pub(crate) fn version_parts(version: &str) -> Vec<u32> {
    version
        .split(|c: char| !c.is_ascii_digit())
        .map_while(|part| part.parse().ok())
        .collect()
}

/// `1.21.11` and `1.21.4` are both 1.21; `26.1.2` is 26.1
pub(crate) fn version_family(version: &str) -> Vec<u32> {
    version_parts(version).into_iter().take(2).collect()
}

/// OneClient's own cluster closest to the instance: its exact version, or
/// the newest one of the same family, never an older one, which could damage
/// its worlds. Any instance can go into it; only its worlds, servers and
/// settings do
pub(crate) fn merge_target<'a>(
    instance: &ExternalInstance,
    items: &'a [ClusterBundles],
) -> Option<&'a ClusterBundles> {
    if instance.unsupported_loader.is_some() {
        return None;
    }
    if let Some(exact) = items
        .iter()
        .find(|cb| cb.cluster.mc_version == instance.mc_version)
    {
        return Some(exact);
    }
    let family = version_family(&instance.mc_version);
    let played = version_parts(&instance.mc_version);
    items
        .iter()
        .filter(|cb| !family.is_empty() && version_family(&cb.cluster.mc_version) == family)
        .max_by_key(|cb| version_parts(&cb.cluster.mc_version))
        .filter(|cb| version_parts(&cb.cluster.mc_version) > played)
}

pub(crate) fn newest_of(detection: &ExternalDetection) -> Option<i64> {
    detection
        .instances
        .iter()
        .filter_map(|i| i.hints.last_played)
        .max()
}

/// Where the launcher's own logo is bundled
pub(crate) fn logo_asset(launcher: ExternalLauncher) -> String {
    match launcher {
        ExternalLauncher::MinecraftLauncher => "launchers/minecraft.png".to_string(),
        other => format!("launchers/{}.png", other.id()),
    }
}

/// The launcher's own logo
pub(crate) fn launcher_logo(launcher: ExternalLauncher, size: f32) -> Element {
    let asset = logo_asset(launcher);
    match AppAssets::get_bytes(&asset) {
        Some(bytes) => ImageViewer::new((asset, bytes))
            .width(Size::px(size))
            .height(Size::px(size))
            .aspect_ratio(AspectRatio::Min)
            .into_element(),
        None => {
            let icon = match launcher {
                ExternalLauncher::ModrinthApp => IconType::Modrinth,
                _ => IconType::Cube01,
            };
            rect()
                .center()
                .width(Size::px(size))
                .height(Size::px(size))
                .child(Icon::new(icon).size(size * 0.9))
                .into_element()
        }
    }
}

pub(crate) fn played_ago(secs: Option<i64>) -> Option<String> {
    let at = chrono::DateTime::from_timestamp(secs?, 0)?;
    // "played just now": the time reads mid-sentence here
    let since = relative_since(at);
    let mut chars = since.chars();
    let since: String = match chars.next() {
        Some(first) => first.to_lowercase().chain(chars).collect(),
        None => since,
    };
    Some(tf("oneclient.onboarding.import.played", &[&since]))
}

pub(crate) fn instances_text(n: usize) -> String {
    count_text(
        n,
        "oneclient.onboarding.import.instances.one",
        "oneclient.onboarding.import.instances.other",
    )
}

pub(crate) fn count_text(n: usize, one: &'static str, many: &'static str) -> String {
    if n == 1 {
        t(one).to_string()
    } else {
        tf(many, &[&n])
    }
}

/// What an instance runs: its loader, or for a client's built-in versions
/// the client itself
pub(crate) fn loader_text(instance: &ExternalInstance) -> String {
    // Lunar runs Badlion and plain vanilla profiles too
    let client = instance.hints.badge.unwrap_or(instance.launcher);
    if is_client_build(instance) {
        return client.display_name().to_string();
    }
    match instance.loader {
        GameLoader::Vanilla => t("oneclient.onboarding.import.vanilla").to_string(),
        loader => loader.to_string(),
    }
}

/// One of a client's own builds (Lunar 1.8.9, a Lunar-run Badlion), whose
/// loader is the client's business rather than the player's
pub(crate) fn is_client_build(instance: &ExternalInstance) -> bool {
    let client = instance.hints.badge.unwrap_or(instance.launcher);
    instance.hints.client_profile && client.kind() == oneclient_core::SourceKind::Client
}

/// The short chip on a card's picture; a client's own builds have none,
/// their meta line names the client
pub(crate) fn loader_chip(instance: &ExternalInstance) -> Option<String> {
    if is_client_build(instance) {
        return None;
    }
    if instance.linked_pack.is_some() || instance.hints.not_installed {
        return Some(t("oneclient.onboarding.import.modpack").to_string());
    }
    Some(match instance.loader {
        GameLoader::Vanilla => t("oneclient.onboarding.import.vanilla").to_string(),
        loader => loader.to_string(),
    })
}

/// The loader's own mark for the chip beside its name; a modpack's chip
/// has words only
pub(crate) fn loader_mark(instance: &ExternalInstance) -> Option<&'static str> {
    if is_client_build(instance) || instance.linked_pack.is_some() || instance.hints.not_installed {
        return None;
    }
    loader_asset(instance.loader)
}

/// A loader's mark, when OneClient ships one
pub(crate) fn loader_asset(loader: GameLoader) -> Option<&'static str> {
    match loader {
        GameLoader::Vanilla => Some("icons/vanilla.png"),
        GameLoader::Fabric => Some("icons/fabric.png"),
        GameLoader::Forge => Some("icons/forge.png"),
        GameLoader::NeoForge => Some("icons/neo-forge.png"),
        _ => None,
    }
}

/// A loader's mark at the size it has beside its name
pub(crate) fn loader_image(asset: &'static str) -> Option<Element> {
    let bytes = AppAssets::get_bytes(asset)?;
    Some(
        ImageViewer::new((asset, bytes))
            .width(Size::px(13.))
            .height(Size::px(13.))
            .aspect_ratio(AspectRatio::Min)
            .into_element(),
    )
}

/// The chip itself: the loader's mark and its name, on a dark pill so it
/// reads over any picture
pub(crate) fn loader_pill(instance: &ExternalInstance) -> Option<Element> {
    use crate::theme::{colors, rounded, text_size};
    let text = loader_chip(instance)?;
    let mark = loader_mark(instance).and_then(loader_image);
    let padding = if mark.is_some() {
        Gaps::new(3., 9., 3., 6.)
    } else {
        Gaps::new_symmetric(3., 9.)
    };
    Some(
        rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(5.)
            .padding(padding)
            .corner_radius(rounded(999.))
            .background(colors::page().with_a(190))
            .maybe_child(mark)
            .child(
                label()
                    .text(text)
                    .font_size(text_size(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .max_lines(1)
                    .color(colors::fg_primary()),
            )
            .into_element(),
    )
}

/// `1.21.4 · 84 mods · 2 worlds`
pub(crate) fn details_line(instance: &ExternalInstance) -> String {
    let hints = &instance.hints;
    let mut parts = vec![instance.mc_version.clone(), loader_text(instance)];
    if hints.mods > 0 {
        parts.push(count_text(
            hints.mods,
            "oneclient.onboarding.import.mods.one",
            "oneclient.onboarding.import.mods.other",
        ));
    }
    if hints.worlds > 0 {
        parts.push(count_text(
            hints.worlds,
            "oneclient.onboarding.import.worlds.one",
            "oneclient.onboarding.import.worlds.other",
        ));
    }
    parts.join(" · ")
}

/// `2.4 GB`, `310 MB`
pub(crate) fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.;
    let mut unit = 0;
    while value >= 1000. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if value < 10. && unit > 0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{:.0} {}", value.max(1.), UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::onboarding::test_support::cluster;
    use std::path::PathBuf;

    fn instance(launcher: ExternalLauncher, id: &str, version: &str) -> ExternalInstance {
        let mut i = ExternalInstance {
            launcher,
            id: id.to_string(),
            name: id.to_string(),
            game_dir: PathBuf::from(id),
            mc_version: version.to_string(),
            loader: GameLoader::Vanilla,
            loader_version: None,
            icon: None,
            notes: None,
            groups: Vec::new(),
            played_secs: 0,
            settings: Default::default(),
            linked_pack: None,
            unsupported_loader: None,
            skipped_parts: Vec::new(),
            layout: Default::default(),
            hints: Default::default(),
        };
        i.hints.client_profile = launcher.kind() == oneclient_core::SourceKind::Client;
        i
    }

    fn item(id: i64, version: &str) -> ClusterBundles {
        let mut c = cluster(id);
        c.mc_version = version.to_string();
        ClusterBundles {
            cluster: c,
            archives: Vec::new(),
        }
    }

    fn detection(
        launcher: ExternalLauncher,
        instances: Vec<ExternalInstance>,
    ) -> ExternalDetection {
        ExternalDetection {
            launcher,
            root: PathBuf::from(launcher.id()),
            instances,
            problem: None,
        }
    }

    #[test]
    fn instances_land_in_the_exact_or_newest_same_family_version() {
        let items = vec![item(1, "1.8.9"), item(2, "1.21.10"), item(3, "1.21.11")];
        let lunar = |v| instance(ExternalLauncher::Lunar, v, v);
        assert_eq!(
            merge_target(&lunar("1.8.9"), &items).map(|c| c.cluster.id),
            Some(1)
        );
        assert_eq!(
            merge_target(&lunar("1.21.4"), &items).map(|c| c.cluster.id),
            Some(3)
        );
        assert!(merge_target(&lunar("1.20.1"), &items).is_none(), "no guess");
        assert!(
            merge_target(&lunar("1.21.12"), &items).is_none(),
            "never into an older one"
        );
        // Any instance can opt in now, not only a client's built-ins
        let modded = instance(ExternalLauncher::Prism, "p", "1.21.11");
        assert_eq!(merge_target(&modded, &items).map(|c| c.cluster.id), Some(3));
        let mut odd = modded.clone();
        odd.unsupported_loader = Some("LiteLoader".into());
        assert!(merge_target(&odd, &items).is_none());
    }

    #[test]
    fn every_launcher_has_its_logo() {
        for launcher in ExternalLauncher::ALL {
            assert!(
                AppAssets::get_bytes(&logo_asset(*launcher)).is_some(),
                "{} has no logo",
                launcher.display_name()
            );
        }
    }

    #[test]
    fn launchers_are_offered_in_a_fixed_order() {
        let order: Vec<ExternalLauncher> = import_sources(vec![
            detection(
                ExternalLauncher::MinecraftLauncher,
                vec![instance(
                    ExternalLauncher::MinecraftLauncher,
                    "m",
                    "1.21.11",
                )],
            ),
            detection(
                ExternalLauncher::Prism,
                vec![instance(ExternalLauncher::Prism, "p", "1.21.11")],
            ),
            detection(ExternalLauncher::Dawn, Vec::new()),
            detection(
                ExternalLauncher::Lunar,
                vec![instance(ExternalLauncher::Lunar, "l", "1.8.9")],
            ),
            detection(
                ExternalLauncher::ModrinthApp,
                vec![instance(ExternalLauncher::ModrinthApp, "r", "1.21.11")],
            ),
        ])
        .into_iter()
        .map(|d| d.launcher)
        .collect();
        assert_eq!(
            order,
            [
                ExternalLauncher::Lunar,
                ExternalLauncher::ModrinthApp,
                ExternalLauncher::Prism,
                ExternalLauncher::MinecraftLauncher
            ]
        );
    }

    #[test]
    fn a_folder_picked_by_hand_replaces_an_unreadable_detection() {
        let picked = detection(
            ExternalLauncher::Prism,
            vec![instance(ExternalLauncher::Prism, "a", "1.21.4")],
        );
        let mut unreadable = picked.clone();
        unreadable.instances.clear();
        unreadable.problem = Some("locked".into());
        assert_eq!(
            onboarding_sources(Some(vec![unreadable]), &[picked.clone()]),
            [picked]
        );
    }

    #[test]
    fn two_installs_of_one_launcher_are_named_by_folder() {
        let one = detection(
            ExternalLauncher::Prism,
            vec![instance(ExternalLauncher::Prism, "a", "1.21.4")],
        );
        let mut two = one.clone();
        two.root = PathBuf::from("D:/Games/PrismLauncher-2");
        let lunar = detection(ExternalLauncher::Lunar, Vec::new());
        assert_eq!(
            install_name(&one, &[one.clone(), lunar.clone()]),
            "Prism Launcher"
        );
        assert_eq!(
            install_name(&two, &[one.clone(), two.clone()]),
            "Prism Launcher (PrismLauncher-2)"
        );
        assert_eq!(
            install_name(&lunar, &[one, two, lunar.clone()]),
            "Lunar Client"
        );
    }

    #[test]
    fn sizes_read_like_a_file_manager() {
        assert_eq!(size_text(0), "1 KB");
        assert_eq!(size_text(310 * 1024 * 1024), "310 MB");
        assert_eq!(size_text(6_800 * 1024 * 1024), "6.6 GB");
    }
}
