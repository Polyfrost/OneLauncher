//! Brings a client's in-game setup over: which HUD elements are on, where
//! they sit and how they look, the crosshair, zoom, toggle sprint and the
//! other features OneClient has a mod for
//!
//! Lunar Client and Dawn each keep several settings profiles; every one
//! becomes a OneConfig profile of the same name in the game folder the
//! profile is poured into, and the one the player had active stays active.
//! Mods OneClient has no counterpart for are listed instead
//!
//! The launcher only reads and converts: the result is handed to the game
//! ([`hand_over`]), whose setup brings it in where the player can see it

mod crosshair;
mod dawn;
mod handoff;
mod keys;
mod lunar;
mod model;
mod mods;
mod oneconfig;

use std::path::Path;

use super::ExternalLauncher;

pub use handoff::{
    HANDOFF_DIR, HANDOFF_FORMAT, Handoff, HandoffProfile, HudBox, hand_over, handoff, handoff_path,
    keep_options,
};
pub use model::*;
pub use oneconfig::{FileOp, PlannedProfile, SettingsPlan};

const LEGACY_VERSION: &str = "1.8.9";

/// Every settings profile `launcher` keeps in `dir` (Lunar's
/// `settings/game`, Dawn's `feather` folder)
pub fn read(launcher: ExternalLauncher, dir: &Path) -> Vec<SettingsProfile> {
    read_at_gui_scale(launcher, dir, effective_gui_scale("", false))
}

/// [`read`], for the game folder the profiles go into: Lunar's HUD is
/// measured against the GUI scale that the copied `options.txt` can use
pub fn read_for_game(
    launcher: ExternalLauncher,
    dir: &Path,
    game_dir: &Path,
    mc_version: &str,
) -> Vec<SettingsProfile> {
    let options = std::fs::read_to_string(game_dir.join("options.txt")).unwrap_or_default();
    let gui_scale = effective_gui_scale(&options, mc_version == LEGACY_VERSION);
    read_at_gui_scale(launcher, dir, gui_scale)
}

fn effective_gui_scale(options: &str, legacy: bool) -> u32 {
    let option = |key| {
        options
            .lines()
            .rev()
            .filter_map(|line| line.split_once(':'))
            .find_map(|(name, value)| (name == key).then_some(value.trim()))
    };
    let positive = |value: &str| value.parse::<u32>().ok().filter(|&n| n > 0);
    let dimensions = if option("fullscreen") == Some("true") {
        option("fullscreenResolution")
            .and_then(|value| value.split('@').next())
            .and_then(|size| size.split_once('x'))
    } else {
        option("overrideWidth").zip(option("overrideHeight"))
    };
    let (width, height) = dimensions
        .and_then(|(w, h)| positive(w).zip(positive(h)))
        .unwrap_or((1920, 1080));

    // Minecraft grows the scale while the window still holds 320×240 GUI pixels.
    let max = (width / 320).min(height / 240).max(1);
    let scale = option("guiScale")
        .and_then(positive)
        .unwrap_or(max)
        .min(max);
    if option("forceUnicodeFont") == Some("true") && scale % 2 != 0 {
        if legacy {
            (scale - 1).max(1)
        } else {
            scale + 1
        }
    } else {
        scale
    }
}

fn read_at_gui_scale(
    launcher: ExternalLauncher,
    dir: &Path,
    gui_scale: u32,
) -> Vec<SettingsProfile> {
    match launcher {
        ExternalLauncher::Lunar => lunar::read_all(dir, gui_scale),
        // Dawn kept the Feather Client's settings files as they were
        ExternalLauncher::Dawn | ExternalLauncher::Feather => dawn::read_all(dir),
        _ => Vec::new(),
    }
}
