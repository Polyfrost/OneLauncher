//! Hands a client's HUD and mod settings to the game instead of writing
//! them from the launcher
//!
//! Bringing a HUD over is something the player should see happen, so the
//! launcher only plans it: `<game dir>/oneclient/client-import/<source>.json`
//! holds every change as a [`FileOp`], one entry per settings profile, and
//! a picture of each profile's HUD. OneClient's in-game setup (PolyPlus)
//! finds the file, shows the HUD coming in, carries the changes out, turns
//! each selected profile into a OneConfig profile of the same name and uses
//! the opening profile's game-wide settings. It then renames the file to
//! `<source>.applied.json`, or `<source>.skipped.json` when the player says no

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::model::{Hud, HudKind, SettingsProfile};
use super::oneconfig::{self, FileOp, PlannedProfile};
use crate::LauncherResult;
use crate::migration::launchers::ExternalLauncher;

/// The handoff's layout; the game ignores a file of a newer one
pub const HANDOFF_FORMAT: u32 = 1;

/// Where handoffs wait, relative to the game folder
pub const HANDOFF_DIR: &str = "oneclient/client-import";

/// A screen at GUI scale 4 on a 1080p monitor, which HUD positions are
/// pictured on
const SCREEN_W: f64 = 480.;
const SCREEN_H: f64 = 270.;

/// One HUD element as a box on the screen, every number a fraction of it
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HudBox {
    pub kind: String,
    /// What the element is called, short enough to fit on it
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    /// The OneClient HUD it becomes, which the game draws in its place
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hud: Option<String>,
    /// The point of it its position holds to, as fractions of its width
    /// and height: a HUD of another size grows away from it
    #[serde(default)]
    pub ax: f64,
    #[serde(default)]
    pub ay: f64,
    /// Its size against the HUD's own
    #[serde(default = "unscaled")]
    pub scale: f64,
}

fn unscaled() -> f64 {
    1.
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffProfile {
    #[serde(flatten)]
    pub plan: PlannedProfile,
    /// The elements the profile shows, where it shows them
    pub preview: Vec<HudBox>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handoff {
    pub format: u32,
    /// The client's name, as the player knows it
    pub source: String,
    /// [`ExternalLauncher::id`]
    pub source_id: String,
    /// Unix seconds
    pub created_at: i64,
    /// The OneConfig profile that opens first
    pub active: String,
    pub profiles: Vec<HandoffProfile>,
    /// Game options shared by all the profiles
    pub global: Vec<FileOp>,
    /// Mods turned on in the client that OneClient has nothing for
    pub unmatched: Vec<String>,
}

/// The size of an element at scale 1, in GUI pixels, and what to call it
fn element(kind: &HudKind) -> (f64, f64, &'static str) {
    match kind {
        HudKind::Fps => (44., 11., "FPS"),
        HudKind::Cps { .. } => (44., 11., "CPS"),
        HudKind::Keystrokes { mouse, space, .. } => {
            let rows = 2.
                + f64::from(u8::from(mouse.unwrap_or(true))) * 0.8
                + f64::from(u8::from(space.unwrap_or(true))) * 0.4;
            (62., 20. * rows, "Keystrokes")
        }
        HudKind::Armor { .. } => (64., 68., "Armor"),
        HudKind::Coordinates { .. } => (86., 30., "Coordinates"),
        HudKind::Direction => (40., 11., "Direction"),
        HudKind::Ping => (44., 11., "Ping"),
        HudKind::Memory { .. } => (70., 11., "Memory"),
        HudKind::Clock { .. } => (46., 11., "Clock"),
        HudKind::Reach => (50., 11., "Reach"),
        HudKind::Combo => (50., 11., "Combo"),
        HudKind::Playtime => (60., 11., "Playtime"),
        HudKind::ServerAddress => (90., 11., "Server"),
        HudKind::Saturation => (60., 11., "Saturation"),
        HudKind::Speed => (56., 11., "Speed"),
        HudKind::DayCounter => (44., 11., "Day"),
        HudKind::ItemCounter => (56., 11., "Items"),
        HudKind::ItemTracker => (56., 36., "Item tracker"),
        HudKind::PotionEffects { .. } => (90., 48., "Potions"),
        HudKind::Scoreboard { .. } => (92., 110., "Scoreboard"),
        HudKind::BossBar => (182., 16., "Boss bar"),
        HudKind::TabList(_) => (200., 80., "Tab list"),
        HudKind::ActionBar => (120., 11., "Action bar"),
        HudKind::Title => (200., 40., "Title"),
        HudKind::SprintStatus(_) => (110., 11., "Sprint"),
    }
}

/// Where a shown element sits on the pictured screen; elements left where
/// OneClient puts them are not pictured
pub fn hud_box(hud: &Hud) -> Option<HudBox> {
    let placement = hud.placement.filter(|_| hud.shown)?;
    let (w, h, label) = element(&hud.kind);
    let scale = if placement.scale > 0. {
        placement.scale
    } else {
        1.
    };
    // In GUI pixels at the player's GUI scale, like its position
    let scale = scale * hud.fixed_scale.map_or(1., |fixed| fixed.factor);
    let (w, h) = (w * scale, h * scale);
    let left = placement.anchor.fx() * SCREEN_W + placement.x - placement.align.fx() * w;
    let top = placement.anchor.fy() * SCREEN_H + placement.y - placement.align.fy() * h;
    let left = left.clamp(0., (SCREEN_W - w).max(0.));
    let top = top.clamp(0., (SCREEN_H - h).max(0.));
    let round = |v: f64| (v * 10_000.).round() / 10_000.;
    Some(HudBox {
        kind: hud.kind.slug().to_string(),
        label: label.to_string(),
        x: round(left / SCREEN_W),
        y: round(top / SCREEN_H),
        w: round((w / SCREEN_W).min(1.)),
        h: round((h / SCREEN_H).min(1.)),
        hud: Some(super::mods::hud_class_name(&hud.kind)),
        ax: placement.align.fx(),
        ay: placement.align.fy(),
        scale: round(scale),
    })
}

/// The handoff bringing `profiles` from `launcher` over would leave
pub fn handoff(
    launcher: ExternalLauncher,
    profiles: &[SettingsProfile],
    mc_version: &str,
) -> Handoff {
    let plan = oneconfig::plan(profiles, mc_version);
    let profiles = plan
        .profiles
        .iter()
        .zip(profiles)
        .map(|(planned, profile)| HandoffProfile {
            plan: planned.clone(),
            preview: profile.huds.iter().filter_map(hud_box).collect(),
        })
        .collect();
    Handoff {
        format: HANDOFF_FORMAT,
        source: launcher.display_name().to_string(),
        source_id: launcher.id().to_string(),
        created_at: chrono::Utc::now().timestamp(),
        active: plan.active.clone(),
        profiles,
        global: plan.global.clone(),
        unmatched: plan.unmatched.clone(),
    }
}

/// The file a handoff from `launcher` waits in
pub fn handoff_path(game_dir: &Path, launcher: ExternalLauncher) -> PathBuf {
    let mut path = game_dir.to_path_buf();
    path.extend(HANDOFF_DIR.split('/'));
    path.join(format!("{}.json", launcher.id()))
}

/// Game options OneClient's first start changes unless a handoff sets them
const KEPT_OPTIONS: &[&str] = &[
    "enableVsync",
    "maxFps",
    "entityShadows",
    "inactivityFpsLimit",
    "textureFiltering",
    "guiScale",
];

/// The other client's `options.txt` was copied over before the handoff; its
/// values for [`KEPT_OPTIONS`] are named in the handoff so the game keeps
/// them rather than putting its own first-start defaults on
fn keep_copied_options(handoff: &mut Handoff, options: &str) {
    let kept: Vec<(String, String)> = options
        .lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| KEPT_OPTIONS.contains(key))
        .map(|(key, value)| (key.to_string(), value.trim().to_string()))
        .collect();
    if !kept.is_empty() {
        handoff.global.push(FileOp::SetLines {
            path: "options.txt".into(),
            sep: ":".into(),
            pairs: kept,
        });
    }
}

/// Beside the handoffs: the [`KEPT_OPTIONS`] that came with a copied
/// `options.txt`, one per line, for launchers that leave no handoff
const KEPT_OPTIONS_FILE: &str = "kept-options.txt";

/// Names the copied options the game's first-start defaults must leave alone
pub async fn keep_options(game_dir: &Path) -> LauncherResult<()> {
    let Ok(options) = polyio::read_to_string(game_dir.join("options.txt")).await else {
        return Ok(());
    };
    let kept: Vec<&str> = options
        .lines()
        .filter_map(|line| Some(line.split_once(':')?.0))
        .filter(|key| KEPT_OPTIONS.contains(key))
        .collect();
    if kept.is_empty() {
        return Ok(());
    }
    let mut path = game_dir.to_path_buf();
    path.extend(HANDOFF_DIR.split('/'));
    path.push(KEPT_OPTIONS_FILE);
    make_room_inside(game_dir, &path).await?;
    polyio::write_atomic(&path, kept.join("\n").into_bytes()).await?;
    Ok(())
}

/// Makes the folder of `path`, unless a link takes it out of the game folder
async fn make_room_inside(game_dir: &Path, path: &Path) -> LauncherResult<()> {
    use super::super::import::resolved_output;
    if !resolved_output(path)
        .await?
        .starts_with(resolved_output(game_dir).await?)
    {
        return Err(std::io::Error::other("Import handoff leaves the game folder").into());
    }
    if let Some(parent) = path.parent() {
        polyio::create_dir_all(parent).await?;
    }
    Ok(())
}

/// Leaves `profiles` for the game to bring in; replaces a handoff from the
/// same client that is still waiting
pub async fn hand_over(
    launcher: ExternalLauncher,
    profiles: &[SettingsProfile],
    game_dir: &Path,
    mc_version: &str,
) -> LauncherResult<()> {
    if profiles.is_empty() {
        return Ok(());
    }
    let mut handoff = handoff(launcher, profiles, mc_version);
    if let Ok(options) = polyio::read_to_string(game_dir.join("options.txt")).await {
        keep_copied_options(&mut handoff, &options);
    }
    let path = handoff_path(game_dir, launcher);
    make_room_inside(game_dir, &path).await?;
    // Older readers only apply global. New readers use sharedGlobal and
    // the openingOps of whichever profile the player actually selected.
    let mut wire = serde_json::to_value(&handoff)?;
    wire["sharedGlobal"] = wire["global"].clone();
    if let Some(active) = handoff
        .profiles
        .iter()
        .find(|p| p.plan.name == handoff.active)
    {
        let mut legacy = handoff.global.clone();
        legacy.extend_from_slice(&active.plan.opening_ops);
        wire["global"] = serde_json::to_value(legacy)?;
    }
    polyio::write_atomic(&path, serde_json::to_vec_pretty(&wire)?).await?;
    tracing::info!(
        path = %path.display(),
        profiles = handoff.profiles.len(),
        "handed the client's HUD and mod settings to the game"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::migration::launchers::client_settings::model::{
        Anchor, Features, Placement, TextStyle,
    };

    fn hud(kind: HudKind, placement: Option<Placement>) -> Hud {
        Hud {
            kind,
            shown: true,
            placement,
            style: TextStyle::default(),
            fixed_scale: None,
        }
    }

    fn profile(name: &str, is_default: bool, active: bool, huds: Vec<Hud>) -> SettingsProfile {
        SettingsProfile {
            name: name.to_string(),
            is_default,
            active,
            huds,
            features: Features::default(),
            unmatched: vec!["Waypoints".into()],
        }
    }

    #[tokio::test]
    async fn copied_options_are_named_for_the_game_to_keep() {
        let game = polyio::tempdir().await.unwrap();
        let game = game.dir_path();
        let kept = game.join(HANDOFF_DIR).join(KEPT_OPTIONS_FILE);
        keep_options(game).await.unwrap();
        assert!(!kept.exists());
        std::fs::write(
            game.join("options.txt"),
            "version:1\nmaxFps:144\nfov:0.5\nenableVsync:true\n",
        )
        .unwrap();
        keep_options(game).await.unwrap();
        assert_eq!(
            std::fs::read_to_string(kept).unwrap(),
            "maxFps\nenableVsync"
        );
    }

    #[tokio::test]
    async fn handoff_does_not_follow_a_link_to_another_game() {
        let game = polyio::tempdir().await.unwrap();
        let other = polyio::tempdir().await.unwrap();
        polyio::symlink_dir(other.dir_path(), game.dir_path().join("oneclient"))
            .await
            .unwrap();
        let profiles = [profile("Main", true, true, vec![])];
        assert!(
            hand_over(ExternalLauncher::Lunar, &profiles, game.dir_path(), "26.2")
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_dir(other.dir_path()).unwrap().count(), 0);
    }

    #[test]
    fn elements_are_pictured_where_they_sit() {
        let fps = hud_box(&hud(
            HudKind::Fps,
            Some(Placement::at(Anchor::TopLeft, 4., 4.)),
        ))
        .unwrap();
        assert_eq!((fps.x, fps.y), (round(4. / SCREEN_W), round(4. / SCREEN_H)));
        assert_eq!(fps.label, "FPS");

        // Pinned to the bottom right corner, measured inward
        let mut corner = Placement::at(Anchor::BottomRight, -2., -2.);
        corner.scale = 2.;
        let armor = hud_box(&hud(
            HudKind::Armor {
                held_item: None,
                percent: None,
                durability_left: None,
                durability: None,
                spacing: None,
                offhand: None,
            },
            Some(corner),
        ))
        .unwrap();
        assert!((armor.x + armor.w - (1. - 2. / SCREEN_W)).abs() < 0.001);
        assert!((armor.y + armor.h - (1. - 2. / SCREEN_H)).abs() < 0.001);

        // Off the screen: kept on it
        let far = hud_box(&hud(
            HudKind::Ping,
            Some(Placement::at(Anchor::TopLeft, 9_000., -50.)),
        ))
        .unwrap();
        assert!(far.x + far.w <= 1.0001 && far.y >= 0.);

        // Left where OneClient puts it, or hidden: not pictured
        assert!(hud_box(&hud(HudKind::Fps, None)).is_none());
        let mut hidden = hud(HudKind::Fps, Some(Placement::at(Anchor::TopLeft, 4., 4.)));
        hidden.shown = false;
        assert!(hud_box(&hidden).is_none());
    }

    fn round(v: f64) -> f64 {
        (v * 10_000.).round() / 10_000.
    }

    #[tokio::test]
    async fn the_game_gets_one_file_per_client_naming_every_profile() {
        let dir = polyio::tempdir().await.unwrap();
        let game = dir.dir_path();
        polyio::write(
            game.join("options.txt"),
            b"maxFps:120\nguiScale:0\n".to_vec(),
        )
        .await
        .unwrap();
        let fps = hud(HudKind::Fps, Some(Placement::at(Anchor::TopLeft, 4., 4.)));
        let mut hypixel = profile("Hypixel", false, true, vec![fps.clone()]);
        hypixel.features.toggle_sprint = Some(true);
        let profiles = vec![profile("Default", true, false, vec![fps]), hypixel];
        hand_over(ExternalLauncher::Lunar, &profiles, game, "26.2")
            .await
            .unwrap();

        let path = game.join("oneclient/client-import/lunar.json");
        let text = polyio::read_to_string(&path).await.unwrap();
        let handed: Handoff = serde_json::from_str(&text).unwrap();
        assert_eq!(handed.format, HANDOFF_FORMAT);
        assert_eq!(handed.source, "Lunar Client");
        assert_eq!(handed.active, "Hypixel");
        assert_eq!(handed.profiles.len(), 2);
        assert_eq!(handed.profiles[0].plan.dir, "config");
        assert_eq!(handed.profiles[1].plan.dir, "profiles/Hypixel");
        assert_eq!(handed.profiles[1].plan.source_name, "Hypixel");
        assert_eq!(handed.profiles[1].preview.len(), 1);
        assert_eq!(handed.unmatched, vec!["Waypoints"]);

        // Nothing of OneConfig's is touched until the game says so
        assert!(!game.join("config").exists());
        assert!(!game.join("profiles").exists());

        // The ops read the way the game's side expects them
        let raw: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(raw["format"], 1);
        assert_eq!(raw["sharedGlobal"].as_array().unwrap().len(), 1);
        assert_eq!(raw["global"][1], raw["profiles"][1]["openingOps"][0]);
        let ops = raw["profiles"][1]["ops"].as_array().unwrap();
        assert_eq!(ops[0]["op"], "removeHuds");
        assert_eq!(ops[0]["dir"], "profiles/Hypixel/huds");
        assert!(ops.iter().any(|op| {
            op["op"] == "writeJson"
                && op["path"]
                    .as_str()
                    .is_some_and(|p| p.starts_with("profiles/Hypixel/huds/"))
        }));
        assert_eq!(
            raw["global"][0]["pairs"],
            serde_json::json!([["maxFps", "120"], ["guiScale", "0"]])
        );
        for (profile, sprint) in raw["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .zip(["false", "true"])
        {
            assert!(profile["openingOps"].as_array().unwrap().iter().any(|op| {
                op["op"] == "setLines"
                    && op["path"] == "options.txt"
                    && op["pairs"]
                        .as_array()
                        .unwrap()
                        .contains(&serde_json::json!(["toggleSprint", sprint]))
            }));
        }
    }

    #[tokio::test]
    async fn carrying_a_handoff_out_lays_down_oneconfig_profiles() {
        let dir = polyio::tempdir().await.unwrap();
        let game = dir.dir_path();
        // What OneConfig itself left there: a default FPS element and a
        // mod's own setting the import does not manage
        polyio::create_dir_all(game.join("config/huds"))
            .await
            .unwrap();
        polyio::write(
            game.join("config/huds/old-fps.json"),
            br#"{"hudClass":"org.polyfrost.evergreenhud.client.hud.FpsHud"}"#.to_vec(),
        )
        .await
        .unwrap();
        polyio::write(
            game.join("config/polysprint.json"),
            br#"{"keepMe":true}"#.to_vec(),
        )
        .await
        .unwrap();
        polyio::write(game.join("options.txt"), b"version:3955\n".to_vec())
            .await
            .unwrap();

        let fps = hud(HudKind::Fps, Some(Placement::at(Anchor::TopLeft, 4., 4.)));
        let mut bed_wars = profile("Bed Wars", false, true, vec![fps.clone()]);
        bed_wars.features.zoom_scroll = Some(false);
        let profiles = vec![
            profile("Default", true, false, vec![fps.clone()]),
            bed_wars,
            profile("Hypixel", false, false, vec![fps]),
        ];
        let handed = handoff(ExternalLauncher::Lunar, &profiles, "26.2");
        let plan = oneconfig::SettingsPlan {
            profiles: handed.profiles.iter().map(|p| p.plan.clone()).collect(),
            global: handed.global,
            active: handed.active,
            unmatched: handed.unmatched,
        };
        let applied = oneconfig::execute(&plan, game).await.unwrap();
        assert_eq!(applied.active, "Bed Wars");
        assert!(applied.backup.is_some(), "replaced files are kept");

        assert!(!game.join("config/huds/old-fps.json").exists());
        let sprint = polyio::read_to_string(game.join("config/polysprint.json"))
            .await
            .unwrap();
        assert!(sprint.contains("keepMe") && sprint.contains("toggleSprint"));
        assert!(game.join("profiles/Bed Wars/hud-registry.json").is_file());
        assert!(game.join("profiles/Hypixel/hud-registry.json").is_file());
        assert!(!game.join("profiles/Hypixel/polyplus.json").exists());
        let zoom = polyio::read_to_string(game.join("config/zoomify.json"))
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&zoom).unwrap()["scrollZoom"],
            false
        );
        let options = polyio::read_to_string(game.join("options.txt"))
            .await
            .unwrap();
        assert!(options.starts_with("version:3955\n") && options.contains("toggleSprint:"));
        let state = polyio::read_to_string(game.join("oneconfig/profiles.json"))
            .await
            .unwrap();
        assert!(state.contains("\"activeProfile\": \"Bed Wars\""));
    }
}
