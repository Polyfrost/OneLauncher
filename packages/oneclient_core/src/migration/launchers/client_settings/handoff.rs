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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HudBox {
    pub kind: String,
    pub label: String,
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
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
    pub preview: Vec<HudBox>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Handoff {
    pub format: u32,
    pub source: String,
    pub source_id: String,
    pub created_at: i64,
    pub active: String,
    pub profiles: Vec<HandoffProfile>,
    pub global: Vec<FileOp>,
    pub unmatched: Vec<String>,
}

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
