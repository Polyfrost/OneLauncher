//! Lunar Client's in-game settings: `settings/game/profile_manager.json`
//! lists the settings profiles (`name` is the folder, `displayName` what the
//! player sees, one `active`, one `default`), each a folder with `mods.json`
//!
//! `mods.json` holds only what the player changed from Lunar's defaults: a
//! mod without `enabled` is in its default state, a missing option has its
//! default value, a HUD element without `position` sits where Lunar first
//! puts it. Numbers are sometimes written as strings, colours as
//! `{"value": <signed argb>}`, keys as LWJGL names (`KEY_V`)
//!
//! A HUD element's matching edge (or middle) sits on one of Lunar's anchors,
//! 2 scaled pixels in from the screen edge (30 beside the hotbar for the
//! `bottomCenter*` ones), moved by `x`/`y` right and down
//!
//! Lunar draws its HUD at its own scale, 2 screen pixels per unit (4 past
//! GUI scale 4), whatever the game's GUI scale: an element's `scale` and
//! its offsets are in those units, not GUI pixels

use std::path::Path;

use serde::Deserialize;
use serde_json::{Map, Value};

use super::crosshair;
use super::keys;
use super::model::{
    Anchor, Argb, AutoTextMacro, BlockOutline, Crosshair, Features, FixedScale, Hud, HudKind,
    Placement, PotionLook, SettingsProfile, SprintTexts, TabListLook, TextStyle,
};

/// Mods Lunar turns on in a new profile; every other one starts off
const ON_BY_DEFAULT: &[&str] = &[
    "ARMORSTATUS",
    "COORDINATES",
    "POTION_EFFECTS",
    "DIRECTION_HUD",
    "SCOREBOARD",
    "ZOOM",
    "TOGGLE_SNEAK",
    "SATURATION",
    "COOLDOWNS",
    "NAMETAG",
    "CHAT",
    "TAB",
    "BOSSBAR",
    "FREELOOK",
    "SCREENSHOT",
    "TITLES",
    "MENU_BLUR",
    "LIGHTING",
    "WAYPOINTS",
    "ONE_SEVEN_VISUALS",
    "HYPIXEL_MOD",
    "HYPIXEL_BEDWARS",
    "MARKERS",
    "RADIO",
    "REWIND",
];

/// Child elements that show unless turned off
const CHILD_ON_BY_DEFAULT: &[&str] = &["PING_HUD", "TOGGLE_SNEAK_HUD_CHILD"];

/// Lunar's inset from the screen edge, and from the middle beside the
/// hotbar, in scaled pixels
const PAD: f64 = 2.0;
const HOTBAR_REACH: f64 = 30.0;

/// Lunar's HUD unit at the effective GUI scale: how many screen pixels
/// and how many GUI pixels one unit covers
#[derive(Debug, Clone, Copy, PartialEq)]
struct Unit {
    base: f64,
    factor: f64,
}

impl Unit {
    fn at_gui_scale(gui_scale: u32) -> Self {
        let base = if gui_scale > 4 { 4.0 } else { 2.0 };
        let factor = base / f64::from(gui_scale);
        Self { base, factor }
    }
}

/// Mods OneClient has nothing for yet, by Lunar's id, with the name Lunar's
/// menu shows them under
const UNMATCHED: &[(&str, &str)] = &[
    ("2D_ITEMS", "2D Items"),
    ("COOLDOWNS", "Cooldowns"),
    ("F3_DISPLAY", "Custom F3"),
    ("FOG", "Fog Customizer"),
    ("HEIGHT_LIMIT", "Height Limit"),
    ("HORSE_STATS", "Horse Stats"),
    ("INVENTORY_MOD", "Inventory"),
    ("ITEM_CUSTOMIZER", "Item Customizer"),
    ("KILL_SOUNDS", "Kill Sounds"),
    ("KNOCKBACK_TRAINER", "Knockback Trainer"),
    ("LIGHT_OVERLAY", "Light Overlay"),
    ("MARKERS", "Markers"),
    ("MINIMAP", "Minimap"),
    ("MOB_SIZE", "Mob Size"),
    ("MUMBLE_LINK", "Mumble Link"),
    ("PACK_DISPLAY", "Pack Display"),
    ("POTION_COUNTER", "Potion Counter"),
    ("RADIO", "Radio"),
    ("REPLAYMOD", "ReplayMod"),
    ("REWIND", "Rewind"),
    ("SNAPLOOK", "Snaplook"),
    ("STOPWATCH", "Stopwatch"),
    ("TEAM_VIEW", "Team View"),
    ("TOTEM_COUNTER", "Totem Counter"),
    ("WORLDEDIT_CUI", "WorldEdit CUI"),
];

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ManagedProfile {
    name: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    default: bool,
    #[serde(default)]
    active: bool,
}

fn number(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    let value = value.get("value").unwrap_or(value);
    match value {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
    .filter(|n: &f64| n.is_finite())
}

fn boolean(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// `{"value": <signed argb>}`, or a bare number
fn color(value: Option<&Value>) -> Option<Argb> {
    number(value).map(|n| n as i64 as i32 as u32)
}

fn option<'a>(entry: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    entry.get("options")?.get(key)
}

fn key_name(value: Option<&Value>) -> Option<Option<String>> {
    let value = value?;
    let raw = value.get("value").unwrap_or(value).as_str()?;
    Some(keys::from_lwjgl(raw))
}

fn anchor(name: &str) -> Option<(Anchor, Anchor)> {
    Some(match name {
        "topLeft" => (Anchor::TopLeft, Anchor::TopLeft),
        "topCenter" => (Anchor::TopCenter, Anchor::TopCenter),
        "topRight" => (Anchor::TopRight, Anchor::TopRight),
        "middleLeft" => (Anchor::CenterLeft, Anchor::CenterLeft),
        "middleCenter" => (Anchor::Center, Anchor::Center),
        "middleRight" => (Anchor::CenterRight, Anchor::CenterRight),
        "bottomLeft" => (Anchor::BottomLeft, Anchor::BottomLeft),
        "bottomRight" => (Anchor::BottomRight, Anchor::BottomRight),
        // Either side of the hotbar: the element's right (or left) edge
        // beside the middle of the bottom edge
        "bottomCenterLeft" => (Anchor::BottomCenter, Anchor::BottomRight),
        "bottomCenterRight" => (Anchor::BottomCenter, Anchor::BottomLeft),
        _ => return None,
    })
}

fn default_spot(id: &str) -> (&'static str, f64, f64) {
    match id {
        "DIRECTION_HUD" | "DAY_COUNTER" | "ITEM_COUNTER" => ("topCenter", 0.0, 0.0),
        "BOSSBAR" => ("topCenter", 0.0, 1.0),
        "CLOCK" | "COMBO" | "MEMORY" | "SATURATION" | "TOGGLE_SNEAK" => ("topRight", 0.0, 0.0),
        "POTION_EFFECTS" | "ITEM_TRACKER" => ("middleLeft", 0.0, 0.0),
        "TITLES" => ("middleCenter", 0.0, 0.0),
        "SCOREBOARD" => ("middleRight", 0.0, 0.0),
        "ARMORSTATUS" => ("bottomRight", 0.0, 0.0),
        _ => ("topLeft", 0.0, 0.0),
    }
}

/// Lunar's spot in OneConfig's terms: how far the element's anchored point
/// is from the screen's, right and down
fn placement(id: &str, holder: &Map<String, Value>, scale: f64, unit: Unit) -> Placement {
    let (default_anchor, default_x, default_y) = default_spot(id);
    let name = holder
        .get("position")
        .and_then(Value::as_str)
        .unwrap_or(default_anchor);
    let (anchor, align) = anchor(name).unwrap_or((Anchor::TopLeft, Anchor::TopLeft));
    let x = number(holder.get("x")).unwrap_or(default_x);
    let y = number(holder.get("y")).unwrap_or(default_y);
    let inset_x = match name {
        "bottomCenterLeft" => HOTBAR_REACH * scale,
        "bottomCenterRight" => -HOTBAR_REACH * scale,
        _ if anchor.fx() == 0.0 => PAD * scale,
        _ if anchor.fx() == 1.0 => -PAD * scale,
        _ => 0.0,
    };
    let inset_y = if anchor.fy() == 0.0 {
        PAD * scale
    } else if anchor.fy() == 1.0 {
        -PAD * scale
    } else {
        0.0
    };
    Placement {
        anchor,
        align,
        x: (x + inset_x) * unit.factor,
        y: (y + inset_y) * unit.factor,
        scale,
    }
}

/// Lunar's text elements default to a dark box with a shadowed white text
fn style(id: &str, entry: &Map<String, Value>) -> TextStyle {
    let (background, shadow) = match id {
        "ARMORSTATUS" | "BOSSBAR" | "TOGGLE_SNEAK" => (false, true),
        "KEYSTROKES" => (true, false),
        "SCOREBOARD" => (true, false),
        _ => (true, true),
    };
    // The scoreboard is lighter than the other boxes
    let default_bg = if id == "SCOREBOARD" {
        0x5000_0000
    } else {
        0x6F00_0000
    };
    let background = boolean(option(entry, "background")).unwrap_or(background);
    // Lunar only draws brackets around text without a box
    let brackets = !background && boolean(option(entry, "brackets")).unwrap_or(true);
    TextStyle {
        text_color: Some(color(option(entry, "textColor")).unwrap_or(0xFFFF_FFFF)),
        text_chroma: Some(
            option(entry, "textColor")
                .and_then(|c| boolean(c.get("chroma")))
                .unwrap_or(false),
        ),
        shadow: Some(boolean(option(entry, "textShadow")).unwrap_or(shadow)),
        background: Some(background),
        background_color: Some(color(option(entry, "backgroundColor")).unwrap_or(default_bg)),
        border: Some(boolean(option(entry, "border")).unwrap_or(false)),
        border_color: Some(color(option(entry, "borderColor")).unwrap_or(0x9F00_0000)),
        border_size: Some(number(option(entry, "borderThickness")).unwrap_or(0.5)),
        brackets: Some(brackets),
        fixed_box: None,
    }
}

fn enabled(id: &str, entry: &Map<String, Value>) -> bool {
    boolean(entry.get("enabled")).unwrap_or_else(|| ON_BY_DEFAULT.contains(&id))
}

fn child<'a>(entry: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    entry.get(key).and_then(Value::as_object)
}

fn child_on(entry: &Map<String, Value>, key: &str, default: bool) -> bool {
    child(entry, key)
        .and_then(|c| boolean(c.get("enabled")))
        .unwrap_or(default)
}

/// The element a mod draws and the child its position is kept on, if not
/// the mod itself
fn hud_for(id: &str, entry: &Map<String, Value>) -> Option<(HudKind, Option<&'static str>)> {
    let opt = |key: &str| option(entry, key);
    let kind = match id {
        "FPS" => HudKind::Fps,
        "CPS" => HudKind::Cps {
            right_click: Some(boolean(opt("rightClick")).unwrap_or(false)),
        },
        "KEYSTROKES" => HudKind::Keystrokes {
            mouse: Some(boolean(opt("keyStrokesClicks")).unwrap_or(true)),
            space: Some(boolean(opt("keyStrokesSpacebar")).unwrap_or(true)),
            cps: Some(
                boolean(opt("leftCPS")).unwrap_or(false)
                    || boolean(opt("rightCPS")).unwrap_or(false),
            ),
            pressed_color: Some(color(opt("textPressedColor")).unwrap_or(0xFF00_0000)),
            pressed_background: Some(
                color(opt("backgroundPressedColor")).unwrap_or(0x7000_0000 | 0x00FF_FFFF),
            ),
        },
        "ARMORSTATUS" => HudKind::Armor {
            held_item: Some(child_on(entry, "ARMORSTATUS_HELD_ITEM_CHILD", true)),
            percent: Some(
                opt("damageDisplay")
                    .and_then(Value::as_str)
                    .is_some_and(|d| d.eq_ignore_ascii_case("percent")),
            ),
            durability_left: opt("durabilityPosition")
                .and_then(Value::as_str)
                .map(|d| d == "left"),
            durability: Some(
                boolean(opt("armorDamage")).unwrap_or(true)
                    || boolean(opt("itemDamage")).unwrap_or(true),
            ),
            // Lunar stacks the pieces touching, with no off-hand slot
            spacing: Some(0.0),
            offhand: Some(false),
        },
        "COORDINATES" => HudKind::Coordinates {
            biome: Some(child_on(entry, "COORDINATES_BIOME_CHILD", true)),
            direction: Some(
                child_on(entry, "COORDINATES_DIRECTION_CHILD", true)
                    && boolean(opt("cardinalDirection")).unwrap_or(true),
            ),
            decimals: Some(if boolean(opt("decimalCoordinates")).unwrap_or(false) {
                number(opt("decimalPlaces")).map_or(2, |n| n.clamp(0.0, 4.0) as u32)
            } else {
                0
            }),
        },
        "DIRECTION_HUD" => HudKind::Direction,
        "PING" => return Some((HudKind::Ping, Some("PING_HUD"))),
        "MEMORY" => HudKind::Memory {
            percent: Some(
                opt("displayMode")
                    .and_then(Value::as_str)
                    .is_none_or(|m| m.eq_ignore_ascii_case("percentage")),
            ),
        },
        "CLOCK" => HudKind::Clock {
            twenty_four: Some(boolean(opt("militaryTime")).unwrap_or(false)),
        },
        "REACH_DISPLAY" => HudKind::Reach,
        "COMBO" => HudKind::Combo,
        "PLAYTIME" => HudKind::Playtime,
        "SERVER_ADDRESS" => HudKind::ServerAddress,
        "SATURATION" => return Some((HudKind::Saturation, Some("SATURATION_HUD_CHILD"))),
        "MOMENTUM" => HudKind::Speed,
        "DAY_COUNTER" => HudKind::DayCounter,
        "ITEM_COUNTER" => HudKind::ItemCounter,
        "ITEM_TRACKER" => HudKind::ItemTracker,
        "POTION_EFFECTS" => HudKind::PotionEffects {
            names: Some(boolean(opt("effectName")).unwrap_or(true)),
            look: PotionLook::default(),
        },
        "SCOREBOARD" => HudKind::Scoreboard {
            numbers: Some(boolean(opt("numbers")).unwrap_or(false)),
            header_color: Some(color(opt("headerColor")).unwrap_or(0x5000_0000)),
        },
        "BOSSBAR" => HudKind::BossBar,
        "TOGGLE_SNEAK" => {
            return Some((
                HudKind::SprintStatus(SprintTexts::default()),
                Some("TOGGLE_SNEAK_HUD_CHILD"),
            ));
        }
        _ => return None,
    };
    Some((kind, None))
}

/// The player list. Off, Lunar's tab mod leaves the game's own list, which
/// VanillaHUD then draws the vanilla way; neither ever slides open
fn tab_list(entry: &Map<String, Value>) -> Hud {
    let mut hud = Hud::vanilla_tab_list();
    if !enabled("TAB", entry) {
        return hud;
    }
    let flag = |key: &str, default: bool| Some(boolean(option(entry, key)).unwrap_or(default));
    let paint = |key: &str, default: Argb| Some(color(option(entry, key)).unwrap_or(default));
    hud.kind = HudKind::TabList(TabListLook {
        header_color: paint("headerColor", 0x8000_0000),
        footer_color: paint("footerColor", 0x8000_0000),
        row_color: paint("rowsColor", 0x2000_0000),
        header: flag("disableHeader", false).map(|off| !off),
        footer: flag("disableFooter", false).map(|off| !off),
        heads: flag("displayPlayerHead", true),
        hat_layer: Some(false),
        ping: flag("hidePing", false).map(|off| !off),
        number_ping: flag("displayPingAsNumber", false),
        hide_false_ping: None,
        self_at_top: flag("moveSelfToTop", false),
        toggle: None,
    });
    hud.style.shadow = flag("nameShadow", true);
    hud.style.background_color = paint("backgroundColor", 0x8000_0000);
    hud
}

fn hud(id: &str, entry: &Map<String, Value>, unit: Unit) -> Option<Hud> {
    if id == "TAB" {
        return Some(tab_list(entry));
    }
    let (kind, child_key) = hud_for(id, entry)?;
    let holder = child_key.and_then(|key| child(entry, key));
    let scale = number(option(holder.unwrap_or(entry), "scale"))
        .or_else(|| number(option(entry, "scale")))
        .filter(|s| *s > 0.0)
        .unwrap_or(1.0);
    let mut shown = enabled(id, entry);
    // A mod's own element (the ping readout, the sprint status line, the
    // saturation counter) can be switched off on its own
    if let Some(key) = child_key {
        shown &= holder
            .and_then(|c| boolean(c.get("enabled")))
            .unwrap_or(CHILD_ON_BY_DEFAULT.contains(&key));
    }
    let styled = holder
        .filter(|h| h.contains_key("options"))
        .unwrap_or(entry);
    let spot = holder.unwrap_or(entry);
    // The scoreboard and boss bar stay where the game draws them unless
    // the player moved them in Lunar
    let vanilla = matches!(kind, HudKind::Scoreboard { .. } | HudKind::BossBar);
    let placement =
        (!vanilla || spot.contains_key("position")).then(|| placement(id, spot, scale, unit));
    Some(Hud {
        kind,
        shown,
        placement,
        style: style(id, styled),
        fixed_scale: Some(FixedScale {
            scale,
            gui_scale: unit.base,
            factor: unit.factor,
        }),
    })
}

fn features(mods: &Map<String, Value>) -> Features {
    let empty = Map::new();
    let entry = |id: &str| mods.get(id).and_then(Value::as_object).unwrap_or(&empty);
    let on = |id: &str| enabled(id, entry(id));
    let opt = |id: &str, key: &str| option(entry(id), key);
    let mut f = Features::default();

    let sneak_mod = on("TOGGLE_SNEAK");
    f.toggle_sprint =
        Some(sneak_mod && boolean(opt("TOGGLE_SNEAK", "toggleSprint")).unwrap_or(true));
    f.toggle_sneak =
        Some(sneak_mod && boolean(opt("TOGGLE_SNEAK", "toggleSneak")).unwrap_or(false));
    f.fly_boost = (sneak_mod && boolean(opt("TOGGLE_SNEAK", "flyBoost")).unwrap_or(true))
        .then(|| number(opt("TOGGLE_SNEAK", "flyBoostAmount")).unwrap_or(4.0));

    f.zoom = Some(on("ZOOM"));
    f.zoom_key =
        key_name(opt("ZOOM", "zoomKeybind")).unwrap_or_else(|| Some("key.keyboard.c".into()));
    f.zoom_smooth = Some(boolean(opt("ZOOM", "smoothCamera")).unwrap_or(true));
    f.zoom_scroll = Some(boolean(opt("ZOOM", "variableZoom")).unwrap_or(false));

    f.motion_blur = Some(on("MOTION_BLUR"));
    // Lunar's 1-10 is PolyBlur's 1-10
    f.motion_blur_strength =
        Some(((number(opt("MOTION_BLUR", "value")).unwrap_or(5.0) - 1.0) / 9.0).clamp(0.0, 1.0));

    let cross = entry("CROSSHAIR");
    let normal = child(cross, "CROSSHAIR_NORMAL");
    let drawn = normal
        .and_then(|n| n.get("customCrosshair"))
        .or_else(|| cross.get("custom_crosshair"))
        .and_then(Value::as_str)
        .and_then(crosshair::decode_lunar);
    // Lunar keeps a drawing even while it shows its simple cross
    let empty_child = Map::new();
    let normal_opts = normal.unwrap_or(&empty_child);
    let nopt = |key: &str| option(normal_opts, key);
    let custom_mode = nopt("crosshairMode")
        .and_then(Value::as_str)
        .is_some_and(|mode| mode.eq_ignore_ascii_case("crosshairModeCustom"));
    let shape_cross = nopt("crosshairShape")
        .and_then(Value::as_str)
        .is_none_or(|shape| shape.eq_ignore_ascii_case("cross"));
    let size =
        |key: &str, default: f64| number(nopt(key)).unwrap_or(default).clamp(0.0, 12.0) as usize;
    let grid = if custom_mode {
        drawn
    } else if shape_cross {
        crosshair::simple_cross(
            size("width", 4.0),
            size("height", 4.0),
            size("gap", 0.0),
            size("thickness", 1.0).max(1),
            boolean(nopt("crosshairDot")).unwrap_or(true),
        )
    } else {
        None
    };
    // Lunar's simple cross takes the game's own colour unless told not to
    let vanilla_color = boolean(nopt("crosshairColorVanilla")).unwrap_or(true) && !custom_mode;
    f.crosshair = Some(Crosshair {
        enabled: on("CROSSHAIR"),
        grid,
        color: color(nopt("color")).filter(|_| !vanilla_color),
        scale: None,
    });

    f.block_outline = mods.contains_key("BLOCK_OUTLINE").then(|| BlockOutline {
        enabled: on("BLOCK_OUTLINE")
            && boolean(opt("BLOCK_OUTLINE", "blockOutline")).unwrap_or(true),
        color: Some(color(opt("BLOCK_OUTLINE", "blockOutlineColor")).unwrap_or(0x6600_0000)),
        width: Some(number(opt("BLOCK_OUTLINE", "blockOutlineWidth")).unwrap_or(2.0)),
        fill: Some(boolean(opt("BLOCK_OUTLINE", "blockOverlay")).unwrap_or(false)),
        fill_color: Some(color(opt("BLOCK_OUTLINE", "blockOverlayColor")).unwrap_or(0x1A00_0000)),
    });

    f.time_changer = Some(on("TIME_CHANGER"));
    f.time = Some(number(opt("TIME_CHANGER", "timeChangerTime")).map_or(12000, |t| t as i64));

    f.freelook = Some(on("FREELOOK"));
    f.freelook_key = key_name(opt("FREELOOK", "freelook"))
        .unwrap_or_else(|| Some("key.keyboard.left.alt".into()));

    // Lunar's hurt cam mod only removes the shake when told to
    f.hurt_cam =
        Some(!(on("HURT_CAM") && boolean(opt("HURT_CAM", "disableHurtCam")).unwrap_or(false)));
    // A new Lunar profile isn't fullbright; it only lightens once asked
    f.fullbright = Some(on("LIGHTING") && boolean(opt("LIGHTING", "fullBright")).unwrap_or(false));
    f.hit_color = Some(on("HIT_COLOR"));
    f.glint_colorizer = Some(on("GLINT_COLORIZER"));
    f.color_saturation = Some(on("COLOR_SATURATION"));
    f.tnt_countdown = Some(on("TNT_COUNTDOWN"));
    f.weather_changer = Some(on("WEATHER_CHANGER"));
    f.hitboxes = Some(on("HITBOX"));
    f.item_physics = Some(on("ITEM_PHYSICS"));
    f.custom_skies = Some(on("CUSTOM_SKIES"));
    // Lunar's pause menu just appears
    f.menu_animations = Some(false);
    f.fov_changer = Some(on("FOV"));
    f.chat_stacking = Some(on("CHAT") && boolean(opt("CHAT", "stackMessages")).unwrap_or(false));
    f.auto_text = on("AUTO_TEXT_HOTKEY").then(|| auto_text(entry("AUTO_TEXT_HOTKEY")));

    // Off, Lunar's nametag mod leaves the game's own: no name over yourself
    f.nametags_own =
        Some(on("NAMETAG") && boolean(opt("NAMETAG", "showOwnNametag")).unwrap_or(true));
    // 1.7 Visuals alone changes nothing; its legacy parts bring the old look
    let legacy = entry("ONE_SEVEN_VISUALS");
    f.old_animations = Some(
        on("ONE_SEVEN_VISUALS")
            && legacy.iter().any(|(key, child)| {
                key.starts_with("ONE_SEVEN_")
                    && child
                        .as_object()
                        .and_then(|c| boolean(c.get("enabled")))
                        .unwrap_or(false)
            }),
    );
    let blur_off = |key: &str| number(opt("MENU_BLUR", key)).is_some_and(|n| n <= 0.0);
    f.menu_blur = Some(
        on("MENU_BLUR")
            && !blur_off("blurStrength")
            && !(blur_off("blurInventoryBackground") && blur_off("blurPauseBackground")),
    );
    f.chat_background = on("CHAT")
        .then(|| number(opt("CHAT", "chatBackgroundOpacity")))
        .flatten()
        .map(|n| n.clamp(0.0, 1.0));
    // Lunar's chat only slides messages in with Smooth Chat on. Its speed
    // is in a unit not known here, so OneClient's own stays
    f.chat_animations = Some(on("CHAT") && boolean(opt("CHAT", "smoothChat")).unwrap_or(false));
    f.shield_color_fade = on("SHIELDS")
        .then(|| boolean(opt("SHIELDS", "animateColorTransition")))
        .flatten();
    // Lunar's densities scale its fog, 0 being none; Sodium Extra can only
    // clear the terrain fog
    f.terrain_fog = on("FOG")
        .then(|| number(opt("FOG", "atmosphericFogDensity")))
        .flatten()
        .map(|density| density > 0.0);
    f.skin_layers_3d = Some(on("3D_SKINS"));
    f.hide_own_particles = Some(
        on("PARTICLE_CHANGER")
            && boolean(opt("PARTICLE_CHANGER", "hideFirstPersonParticles")).unwrap_or(false),
    );
    let food = on("SATURATION");
    let tooltip = food && boolean(opt("SATURATION", "showAppleskinTooltip")).unwrap_or(true);
    f.food_tooltip = Some(tooltip);
    f.food_tooltip_always = Some(tooltip);
    f.food_overlay = Some(
        food && (boolean(opt("SATURATION", "showHeldItemHunger")).unwrap_or(true)
            || boolean(opt("SATURATION", "showHeldItemSaturation")).unwrap_or(true)),
    );
    f
}

/// Lunar's hotkeys, `1hotkey`, `2hotkey`... in order. Each holds its text
/// (`text`, or `value` in older files), its key under its own name, and
/// `<n>hotkeyShift`/`Control`/`Alt`
fn auto_text(entry: &Map<String, Value>) -> Vec<AutoTextMacro> {
    let Some(options) = entry.get("options").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut slots: Vec<(u32, &str, &Map<String, Value>)> = options
        .iter()
        .filter_map(|(name, slot)| {
            let n = name.strip_suffix("hotkey")?.parse().ok()?;
            Some((n, name.as_str(), slot.as_object()?))
        })
        .collect();
    slots.sort_by_key(|(n, ..)| *n);
    slots
        .into_iter()
        .filter_map(|(_, name, slot)| {
            let text = slot
                .get("text")
                .or_else(|| slot.get("value"))
                .and_then(Value::as_str)?
                .trim();
            if text.is_empty() {
                return None;
            }
            let held = |suffix: &str| {
                let v = slot.get(&format!("{name}{suffix}"));
                boolean(v.and_then(|v| v.get("value")).or(v)).unwrap_or(false)
            };
            let modifiers = u8::from(held("Shift"))
                | u8::from(held("Control")) << 1
                | u8::from(held("Alt")) << 2;
            Some(AutoTextMacro {
                text: text.to_string(),
                key: key_name(slot.get(name)).flatten(),
                modifiers,
            })
        })
        .collect()
}

fn general(f: &mut Features, general: &Map<String, Value>) {
    f.vanilla_main_menu = general
        .get("mainMenuStyle")
        .and_then(Value::as_str)
        .map(|style| style == "vanillaStyle");
    f.auras = boolean(general.get("showAuras"));
    f.cloth_capes = boolean(general.get("renderClothCloaks"));
}

/// `gui_scale` is the scale the game can actually use for its window
pub(super) fn read_profile(
    name: &str,
    is_default: bool,
    active: bool,
    mods: &Map<String, Value>,
    general_json: Option<&Map<String, Value>>,
    gui_scale: u32,
) -> SettingsProfile {
    let empty = Map::new();
    let unit = Unit::at_gui_scale(gui_scale);
    let mut huds: Vec<Hud> = HUD_MODS
        .iter()
        .filter_map(|id| {
            let entry = mods.get(*id).and_then(Value::as_object).unwrap_or(&empty);
            hud(id, entry, unit)
        })
        .collect();
    huds.sort_by(|a, b| a.kind.slug().cmp(b.kind.slug()));

    let mut unmatched: Vec<String> = UNMATCHED
        .iter()
        .filter(|(id, _)| {
            enabled(
                id,
                mods.get(*id).and_then(Value::as_object).unwrap_or(&empty),
            )
        })
        .map(|(_, name)| (*name).to_string())
        .collect();
    unmatched.sort();

    let mut features = features(mods);
    if let Some(json) = general_json {
        general(&mut features, json);
    }
    SettingsProfile {
        name: name.to_string(),
        is_default,
        active,
        huds,
        features,
        unmatched,
    }
}

const HUD_MODS: &[&str] = &[
    "FPS",
    "CPS",
    "KEYSTROKES",
    "ARMORSTATUS",
    "COORDINATES",
    "DIRECTION_HUD",
    "PING",
    "MEMORY",
    "CLOCK",
    "REACH_DISPLAY",
    "COMBO",
    "PLAYTIME",
    "SERVER_ADDRESS",
    "SATURATION",
    "MOMENTUM",
    "DAY_COUNTER",
    "ITEM_COUNTER",
    "ITEM_TRACKER",
    "POTION_EFFECTS",
    "SCOREBOARD",
    "BOSSBAR",
    "TOGGLE_SNEAK",
    "TAB",
];

/// Every settings profile in Lunar's `settings/game`, as the profile
/// manager lists them, with HUD positions in GUI pixels at `gui_scale`
pub(super) fn read_all(dir: &Path, gui_scale: u32) -> Vec<SettingsProfile> {
    let Ok(text) = std::fs::read_to_string(dir.join("profile_manager.json")) else {
        return Vec::new();
    };
    let Ok(listed) = serde_json::from_str::<Vec<ManagedProfile>>(&text) else {
        return Vec::new();
    };
    let any_active = listed.iter().any(|p| p.active);
    listed
        .into_iter()
        .filter_map(|managed| {
            // The folder name is only ever one level under `settings/game`
            if managed.name.contains(['/', '\\']) || managed.name.starts_with('.') {
                return None;
            }
            let text = std::fs::read_to_string(dir.join(&managed.name).join("mods.json")).ok()?;
            let mods: Map<String, Value> = serde_json::from_str(&text).ok()?;
            let general: Option<Map<String, Value>> =
                std::fs::read_to_string(dir.join(&managed.name).join("general.json"))
                    .ok()
                    .and_then(|text| serde_json::from_str(&text).ok());
            let display = managed
                .display_name
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| managed.name.clone());
            let active = managed.active || (!any_active && managed.default);
            Some(read_profile(
                display.trim(),
                managed.default,
                active,
                &mods,
                general.as_ref(),
                gui_scale,
            ))
        })
        .collect()
}
