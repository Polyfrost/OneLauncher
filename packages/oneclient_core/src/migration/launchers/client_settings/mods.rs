//! Which OneClient mod stands in for each element and feature, and the
//! OneConfig keys it reads
//!
//! HUD elements are EvergreenHUD's (FPS, CPS, keystrokes, armour, ...),
//! VanillaHUD's (scoreboard, boss bar, ...) and PolySprint's status line.
//! Every mapping writes all the keys it manages, defaults included, so each
//! profile holds a complete file and switching profiles in game never mixes
//! one profile's values into another

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use super::crosshair::polycrosshair_image;
use super::model::{
    Anchor, Argb, Features, FixedScale, Hud, HudKind, KeyName, Placement, PotionLook,
    SettingsProfile, SprintTexts, TabListLook, TextStyle,
};
use super::oneconfig::{Global, ProfileFiles};

const SECTION: &str = "org.polyfrost.oneconfig.api.hud.v1.Section";
const HUD_ANCHOR: &str = "org.polyfrost.oneconfig.api.hud.v1.HudAnchor";

const EVERGREEN: &str = "org.polyfrost.evergreenhud.client.hud";
const VANILLA: &str = "org.polyfrost.vanillahud.hud";
const SPRINT_HUD: &str = "org.polyfrost.polysprint.client.PolySprintHud";

pub(super) fn hud_class_name(kind: &HudKind) -> String {
    hud_class(kind).0
}

/// The OneConfig HUD class an element becomes, and whether OneConfig keeps
/// a single copy of it under a fixed file name
fn hud_class(kind: &HudKind) -> (String, Option<&'static str>) {
    let evergreen = |name: &str| (format!("{EVERGREEN}.{name}"), None);
    let vanilla = |name: &str, file: &'static str| (format!("{VANILLA}.{name}"), Some(file));
    match kind {
        HudKind::Fps => evergreen("FpsHud"),
        HudKind::Cps { .. } => evergreen("CpsHud"),
        HudKind::Keystrokes { .. } => evergreen("keystrokes.KeystrokesHud"),
        HudKind::Armor { .. } => evergreen("ArmorHud"),
        HudKind::Coordinates { .. } => evergreen("PositionHud"),
        HudKind::Direction => evergreen("direction.DirectionHud"),
        HudKind::Ping => evergreen("PingHud"),
        HudKind::Memory { .. } => evergreen("MemoryHud"),
        HudKind::Clock { .. } => evergreen("clock.DigitalClockHud"),
        HudKind::Reach => evergreen("ReachHud"),
        HudKind::Combo => evergreen("ComboHud"),
        HudKind::Playtime => evergreen("PlayTimeHud"),
        HudKind::ServerAddress => evergreen("ServerAddressHud"),
        HudKind::Saturation => evergreen("SaturationHud"),
        HudKind::Speed => evergreen("SpeedHud"),
        HudKind::DayCounter => evergreen("DayHud"),
        HudKind::ItemCounter => evergreen("ItemCounterHud"),
        HudKind::ItemTracker => evergreen("ItemTrackerHud"),
        HudKind::PotionEffects { .. } => evergreen("potion.PotionEffectsHud"),
        HudKind::Scoreboard { .. } => vanilla("ScoreboardHud", "vanillahud-scoreboard.json"),
        HudKind::BossBar => vanilla("BossBarHud", "vanillahud-bossbar.json"),
        HudKind::TabList(_) => vanilla("TabListHud", "vanillahud-tab.json"),
        HudKind::ActionBar => vanilla("ActionBarHud", "vanillahud-actionbar.json"),
        HudKind::Title => vanilla("TitleHud", "vanillahud-title.json"),
        HudKind::SprintStatus(_) => (SPRINT_HUD.to_string(), None),
    }
}

/// Elements drawn as one line of text, the only ones brackets go around
fn draws_text(kind: &HudKind) -> bool {
    !matches!(
        kind,
        HudKind::Keystrokes { .. }
            | HudKind::Armor { .. }
            | HudKind::Direction
            | HudKind::ItemCounter
            | HudKind::ItemTracker
            | HudKind::PotionEffects { .. }
            | HudKind::Scoreboard { .. }
            | HudKind::BossBar
            | HudKind::TabList(_)
    )
}

/// VanillaHUD's elements live under fixed names and are merged into rather
/// than replaced
pub(super) fn is_fixed_hud_file(name: &str) -> bool {
    name.starts_with("vanillahud-")
}

pub(super) fn replaceable_hud_classes() -> Vec<String> {
    MANAGED
        .iter()
        .filter_map(|kind| {
            let (class, fixed) = hud_class(kind);
            fixed.is_none().then_some(class)
        })
        .collect()
}

/// Elements OneConfig adds by default that neither Lunar nor Dawn had
const UNASKED_DEFAULTS: &[&str] = &["org.polyfrost.evergreenhud.client.hud.media.MediaHud"];

/// One of each kind, for the registry and for [`is_replaceable_hud`]
const MANAGED: &[HudKind] = &[
    HudKind::Fps,
    HudKind::Cps { right_click: None },
    HudKind::Keystrokes {
        mouse: None,
        space: None,
        cps: None,
        pressed_color: None,
        pressed_background: None,
    },
    HudKind::Armor {
        held_item: None,
        percent: None,
        durability_left: None,
        durability: None,
        spacing: None,
        offhand: None,
    },
    HudKind::Coordinates {
        biome: None,
        direction: None,
        decimals: None,
    },
    HudKind::Direction,
    HudKind::Ping,
    HudKind::Memory { percent: None },
    HudKind::Clock { twenty_four: None },
    HudKind::Reach,
    HudKind::Combo,
    HudKind::Playtime,
    HudKind::ServerAddress,
    HudKind::Saturation,
    HudKind::Speed,
    HudKind::DayCounter,
    HudKind::ItemCounter,
    HudKind::ItemTracker,
    HudKind::PotionEffects {
        names: None,
        look: PotionLook::UNSET,
    },
    HudKind::Scoreboard {
        numbers: None,
        header_color: None,
    },
    HudKind::BossBar,
    HudKind::TabList(TabListLook::UNSET),
    HudKind::ActionBar,
    HudKind::Title,
    HudKind::SprintStatus(SprintTexts::UNSET),
];

/// OneConfig saves colours as signed 32-bit ARGB
pub(super) fn signed(color: Argb) -> i64 {
    i64::from(color as i32)
}

/// `{"class": "...PolyColor", "value": [r, g, b, a]}`
pub(super) fn poly_color(color: Argb) -> Value {
    json!({
        "class": "org.polyfrost.compose.render.PolyColor",
        "value": [(color >> 16) & 0xFF, (color >> 8) & 0xFF, color & 0xFF, color >> 24],
    })
}

fn section_name(anchor: Anchor) -> &'static str {
    match anchor {
        Anchor::TopLeft => "TopLeft",
        Anchor::TopCenter => "TopCenter",
        Anchor::TopRight => "TopRight",
        Anchor::CenterLeft => "CenterLeft",
        Anchor::Center => "Center",
        Anchor::CenterRight => "CenterRight",
        Anchor::BottomLeft => "BottomLeft",
        Anchor::BottomCenter => "BottomCenter",
        Anchor::BottomRight => "BottomRight",
    }
}

fn hud_anchor_name(anchor: Anchor) -> &'static str {
    match anchor {
        Anchor::TopLeft => "TopLeft",
        Anchor::TopCenter => "Top",
        Anchor::TopRight => "TopRight",
        Anchor::CenterLeft => "Left",
        Anchor::Center => "Center",
        Anchor::CenterRight => "Right",
        Anchor::BottomLeft => "BottomLeft",
        Anchor::BottomCenter => "Bottom",
        Anchor::BottomRight => "BottomRight",
    }
}

/// OneConfig measures `relativeX`/`relativeY` inward from the section's
/// edge (and from the middle for centred sections); the element's point
/// that sits there is the growth anchor, the section's own unless set
pub(super) fn position(placement: &Placement) -> Map<String, Value> {
    let rel_x = if placement.anchor.fx() == 1.0 {
        -placement.x
    } else {
        placement.x
    };
    let rel_y = if placement.anchor.fy() == 1.0 {
        -placement.y
    } else {
        placement.y
    };
    let growth = if placement.align == placement.anchor {
        "Auto"
    } else {
        hud_anchor_name(placement.align)
    };
    let round = |n: f64| (n * 100.0).round() / 100.0;
    let mut out = Map::new();
    out.insert(
        "section".into(),
        json!({"class": SECTION, "value": section_name(placement.anchor)}),
    );
    out.insert(
        "growthAnchor".into(),
        json!({"class": HUD_ANCHOR, "value": growth}),
    );
    out.insert("relativeX".into(), json!(round(rel_x)));
    out.insert("relativeY".into(), json!(round(rel_y)));
    out.insert("posSchema".into(), json!(1));
    out.insert(
        "customScale".into(),
        json!(round(placement.scale.clamp(0.2, 5.0))),
    );
    out.insert("useGuiScale".into(), json!(true));
    out.insert("movedByPlayer".into(), json!(true));
    // Touching elements would otherwise fuse and pull together, moving
    // them off the spots the player chose
    out.insert("mergeBackground".into(), json!(false));
    out
}

/// OneConfig draws an element that stopped following the GUI scale at
/// `customScale × fixedGuiScale / guiScale`, the way Lunar sizes its HUD
pub(super) fn fixed_scale(size: &FixedScale) -> Map<String, Value> {
    let round = |n: f64| (n * 100.0).round() / 100.0;
    let mut out = Map::new();
    out.insert(
        "customScale".into(),
        json!(round(size.scale.clamp(0.2, 5.0))),
    );
    out.insert("useGuiScale".into(), json!(false));
    out.insert("fixedGuiScale".into(), json!(size.gui_scale));
    out
}

/// Lunar and Dawn draw their boxes square and tight; OneClient's own style
/// is rounded with more room
fn style(style: &TextStyle, out: &mut Map<String, Value>) {
    if let Some(color) = style.text_color {
        out.insert("textColor".into(), json!(signed(color)));
    }
    if let Some(chroma) = style.text_chroma {
        out.insert("textChroma".into(), json!(chroma));
    }
    if let Some(shadow) = style.shadow {
        out.insert("showShadow".into(), json!(shadow));
    }
    if let Some(background) = style.background {
        out.insert("showBackground".into(), json!(background));
    }
    if let Some(color) = style.background_color {
        out.insert("bgColor".into(), json!(signed(color)));
    }
    if let Some(border) = style.border {
        out.insert("borderEnabled".into(), json!(border));
    }
    if let Some(color) = style.border_color {
        out.insert("borderColor".into(), json!(signed(color)));
    }
    if let Some(size) = style.border_size {
        out.insert("borderSize".into(), json!(size));
    }
    if let Some(brackets) = style.brackets {
        out.insert("brackets".into(), json!(brackets));
    }
    if let Some((width, height)) = style.fixed_box {
        out.insert("staticWidth".into(), json!(true));
        out.insert("staticW".into(), json!(width.max(1.0)));
        out.insert("staticH".into(), json!(height.max(1.0)));
        out.insert("textAlign".into(), json!(1));
    }
}

/// The element's own options, under the field names its mod reads. Lunar
/// and Dawn put the number first ("144 FPS"), EvergreenHUD a label first
fn options(hud: &Hud, out: &mut Map<String, Value>) {
    let mut put = |key: &str, value: Value| {
        out.insert(key.to_string(), value);
    };
    let label_after = |put: &mut dyn FnMut(&str, Value), suffix: &str| {
        put("prefix", json!(""));
        put("suffix", json!(suffix));
        // EvergreenHUD would otherwise add its own spacing back once
        put("spacingMigrated", json!(true));
    };
    match &hud.kind {
        HudKind::Fps => label_after(&mut put, " FPS"),
        HudKind::Cps { right_click } => {
            label_after(&mut put, " CPS");
            // 0 left only, 2 both buttons
            put(
                "mode",
                json!(if right_click.unwrap_or(false) { 2 } else { 0 }),
            );
        }
        HudKind::Ping => {
            label_after(&mut put, "");
            put("formatString", json!("#ping ms"));
        }
        HudKind::Keystrokes {
            mouse,
            space,
            cps,
            pressed_color,
            pressed_background,
        } => {
            let mut rows = vec!["Movement"];
            if space.unwrap_or(true) {
                rows.push("Spacebar");
            }
            if mouse.unwrap_or(true) {
                rows.push("Mouse");
            }
            put("rows", json!(rows));
            put("cpsMode", json!(if cps.unwrap_or(false) { 1 } else { 0 }));
            put("showBackground", json!(false));
            put("keyRadius", json!(0.0));
            if let Some(color) = hud.style.background_color {
                put("unpressedBg", poly_color(color));
            }
            if let Some(color) = hud.style.text_color {
                put("unpressedText", poly_color(color));
            }
            if let Some(color) = pressed_background {
                put("pressedBg", poly_color(*color));
            }
            if let Some(color) = pressed_color {
                put("pressedText", poly_color(*color));
            }
        }
        HudKind::Armor {
            held_item,
            percent,
            durability_left,
            durability,
            spacing,
            offhand,
        } => {
            put("direction", json!(1));
            put("style", json!(0));
            if let Some(held) = held_item {
                put("showMainHand", json!(held));
            }
            if let Some(offhand) = offhand {
                put("showOffhand", json!(offhand));
            }
            if let Some(spacing) = spacing {
                put("padding", json!(spacing.clamp(0.0, 20.0)));
            }
            // 0 nothing, 1 points left, 2 percent
            let info = match (durability.unwrap_or(true), percent.unwrap_or(false)) {
                (false, _) => 0,
                (true, false) => 1,
                (true, true) => 2,
            };
            put("extraInfo", json!(info));
            let right_side = hud.placement.is_some_and(|p| p.anchor.fx() == 1.0);
            let left = durability_left.unwrap_or(right_side);
            // 0 left of the item, 1 right of it
            put("textPosition", json!(if left { 0 } else { 1 }));
        }
        HudKind::Coordinates {
            direction,
            decimals,
            ..
        } => {
            if let Some(direction) = direction {
                put("showDirection", json!(direction));
            }
            if let Some(decimals) = decimals {
                put("accuracy", json!(decimals));
                put("trailingZeros", json!(*decimals > 0));
            }
        }
        HudKind::PotionEffects { names, look } => {
            // Settings shared by every effect live under `global`
            let mut global = Map::new();
            let shared = [
                ("nameEnabled", names.map(Value::from)),
                ("iconBlink", look.icon_blink.map(Value::from)),
                ("nameBlink", look.name_blink.map(Value::from)),
                (
                    "blinkThreshold",
                    look.blink_seconds.map(|s| json!(s.clamp(0.0, 60.0))),
                ),
            ];
            for (key, value) in shared {
                if let Some(value) = value {
                    global.insert(key.into(), value);
                }
            }
            if !global.is_empty() {
                put("global", Value::Object(global));
            }
            if let Some(hide) = look.hide_vanilla {
                put("hideVanillaEffects", json!(hide));
            }
            if let Some(align) = look.text_align {
                // 0 follows the side, 1 left, 2 centre, 3 right
                put("textAlignment", json!(align.min(3)));
            }
        }
        HudKind::Clock { twenty_four } => {
            label_after(&mut put, "");
            put("twentyFourHour", json!(twenty_four.unwrap_or(false)));
            put("showSeconds", json!(false));
        }
        HudKind::Memory {
            percent: Some(percent),
        } => {
            put("displayType", json!(if *percent { 1 } else { 0 }));
            if *percent {
                put("suffix", json!("%"));
            }
        }
        HudKind::Scoreboard {
            numbers,
            header_color,
        } => {
            if let Some(numbers) = numbers {
                // 0 hide, 2 always show
                put("scoreboardPoints", json!(if *numbers { 2 } else { 0 }));
            }
            if let Some(color) = header_color {
                put("titleColor", poly_color(*color));
            }
        }
        HudKind::TabList(look) => {
            // Neither Lunar's nor Dawn's player list slides open
            put("animation", json!(false));
            let colors = [
                ("headerBgColor", look.header_color),
                ("footerBgColor", look.footer_color),
                ("tabWidgetColor", look.row_color),
            ];
            for (key, color) in colors {
                if let Some(color) = color {
                    put(key, poly_color(color));
                }
            }
            let flags = [
                ("showHeader", look.header),
                ("showFooter", look.footer),
                ("showHead", look.heads),
                ("betterHatLayer", look.hat_layer),
                ("showPing", look.ping),
                ("numberPing", look.number_ping),
                ("hideFalsePing", look.hide_false_ping),
                ("selfAtTop", look.self_at_top),
            ];
            for (key, flag) in flags {
                if let Some(flag) = flag {
                    put(key, json!(flag));
                }
            }
            if let Some(toggle) = look.toggle {
                // 0 while the key is held, 1 toggled by it
                put("displayMode", json!(if toggle { 1 } else { 0 }));
            }
        }
        HudKind::SprintStatus(texts) => {
            // PolySprint shows the element unless this says it was set up
            put("hiddenMigrated", json!(true));
            let texts = [
                ("sprintToggle", &texts.sprint_toggled),
                ("sprintHeld", &texts.sprint_held),
                ("sprint", &texts.sprint),
                ("sneakToggle", &texts.sneak_toggled),
                ("sneakHeld", &texts.sneak_held),
                ("flying", &texts.flying),
            ];
            for (key, text) in texts {
                if let Some(text) = text {
                    put(key, json!(text));
                }
            }
        }
        _ => {}
    }
}

fn hud_file(hud: &Hud) -> Option<(String, Map<String, Value>)> {
    let (class, fixed) = hud_class(&hud.kind);
    let mut out = Map::new();
    out.insert("hudClass".into(), json!(class));
    if let Some(placement) = &hud.placement {
        out.extend(position(placement));
    } else if fixed.is_none() {
        // A new element with no spot of its own would land in the corner
        return None;
    }
    if let Some(size) = &hud.fixed_scale {
        out.extend(fixed_scale(size));
    }
    out.insert("hidden".into(), json!(!hud.shown));
    style(&hud.style, &mut out);
    if !draws_text(&hud.kind) {
        out.remove("brackets");
    }
    // Without a box the content sits right at its spot, as in Lunar and Dawn
    if hud.style.background == Some(false) {
        for pad in ["padTop", "padBottom", "padLeft", "padRight"] {
            out.insert(pad.into(), json!(0.0));
        }
    }
    // Lunar and Dawn draw square boxes
    out.insert("bgRadius".into(), json!(0.0));
    options(hud, &mut out);
    let name = match fixed {
        Some(file) => file.to_string(),
        None => format!("{}.json", hud.kind.slug()),
    };
    Some((name, out))
}

/// Every file `profile` needs, relative to its OneConfig profile folder
pub(super) fn render(profile: &SettingsProfile, legacy: bool) -> ProfileFiles {
    let mut files = ProfileFiles::default();
    let mut seen: BTreeSet<&'static str> = BTreeSet::new();
    for hud in &profile.huds {
        // Several copies of a kind only happen with child elements; the
        // first one read is the main element
        if !seen.insert(hud.kind.slug()) {
            continue;
        }
        // Elements a player never turned on stay out, as in the other
        // client's editor; VanillaHUD's always exist and only hide
        let (_, fixed) = hud_class(&hud.kind);
        if !hud.shown && fixed.is_none() {
            continue;
        }
        if let Some(file) = hud_file(hud) {
            if fixed.is_some() && hud.placement.is_some() {
                files.vanilla_moved.push(file.0.clone());
            }
            files.huds.push(file);
        }
    }
    files.known_huds = MANAGED.iter().map(|kind| hud_class(kind).0).collect();
    // OneClient's own extras that would otherwise land in a corner the
    // imported layout may already use
    files
        .known_huds
        .extend(UNASKED_DEFAULTS.iter().map(|class| (*class).to_string()));
    features(&profile.features, &mut files, legacy);
    files
}

const BIND_NOT_IN_SCREEN: &str = "org.polyfrost.oneconfig.api.ui.v1.keybind.BindNotInScreen";

/// A OneConfig keybind; no key leaves it unbound
fn keybind(key: Option<&KeyName>) -> Value {
    match key {
        Some(key) => json!({"class": BIND_NOT_IN_SCREEN, "keyCodes": [key]}),
        None => json!({"class": BIND_NOT_IN_SCREEN}),
    }
}

fn set(files: &mut ProfileFiles, file: &str, key: &str, value: Value) {
    files
        .configs
        .entry(file.to_string())
        .or_default()
        .insert(key.to_string(), value);
}

fn set_global(global: &mut Global, file: &str, key: &str, value: Value) {
    global
        .json
        .entry(file.to_string())
        .or_default()
        .insert(key.to_string(), value);
}

/// PolyTime keeps clock hours (noon = 12); the game's day starts at 6:00
pub(super) fn ticks_to_hours(ticks: i64) -> f64 {
    let ticks = (ticks + 6000).rem_euclid(24000);
    (ticks as f64 / 1000.0 * 100.0).round() / 100.0
}

/// Each feature writes every key it manages, OneClient's default where the
/// other client said nothing, so all profiles hold the same keys
fn features(f: &Features, files: &mut ProfileFiles, legacy: bool) {
    if let Some(macros) = &f.auto_text {
        files.auto_text = macros.clone();
    }
    // Toggle sprint: PolySprint on 1.8.9, the game's own option on newer
    // versions (what PolyPlus's setup sets too)
    let sprint = f.toggle_sprint.unwrap_or(false);
    let sneak = f.toggle_sneak.unwrap_or(false);
    let boost = f.fly_boost.filter(|b| *b > 1.0);
    set(files, "polysprint.json", "toggleSprint", json!(sprint));
    set(files, "polysprint.json", "toggleSprintState", json!(sprint));
    set(files, "polysprint.json", "toggleSneak", json!(sneak));
    set(
        files,
        "polysprint.json",
        "toggleFlyBoost",
        json!(boost.is_some()),
    );
    set(
        files,
        "polysprint.json",
        "flyBoostAmount",
        json!(boost.unwrap_or(4.0).clamp(1.0, 8.0)),
    );
    files
        .global
        .options
        .push(("toggleSprint".into(), sprint.to_string()));
    files
        .global
        .options
        .push(("toggleCrouch".into(), sneak.to_string()));
    files
        .global
        .polyplus
        .insert("onboardingToggleSprint".into(), json!(sprint));

    // Zoom: PolyZoom on 1.8.9 reads Zoomify's file and keys inside
    // OneConfig, Zoomify on newer versions reads the same file outside it
    let scroll = f.zoom_scroll.unwrap_or(true);
    let cinematic = if f.zoom_smooth.unwrap_or(false) {
        100
    } else {
        0
    };
    let zoom = f.zoom.unwrap_or(true);
    set(files, "zoomify.json", "modEnabled", json!(zoom));
    files.disabled_mods.insert("zoomify".into(), !zoom);
    for (key, value) in [
        ("scrollZoom", json!(scroll)),
        ("cinematicCamera", json!(cinematic)),
    ] {
        set(files, "zoomify.json", key, value.clone());
        if !legacy {
            set_global(&mut files.global, "zoomify.json", key, value);
        }
    }
    let zoom_key = f
        .zoom_key
        .clone()
        .unwrap_or_else(|| "key.keyboard.c".to_string());
    set(
        files,
        "polyzoom-keybinds.json",
        "zoomKey",
        keybind(Some(&zoom_key)),
    );
    files
        .global
        .options
        .push(("key_zoomify.key.zoom".into(), zoom_key));

    // Motion blur: PolyBlur's strength runs 1-10
    let blur = f.motion_blur.unwrap_or(false);
    let strength = f
        .motion_blur_strength
        .map_or(3.0, |s| (1.0 + s * 9.0).round().clamp(1.0, 10.0));
    set(files, "polyblur.json", "isEnabled", json!(blur));
    set(files, "polyblur.json", "strength", json!(strength));
    // PolyPlus's setup: 0 off, 2 its quality blur
    files.global.polyplus.insert(
        "onboardingMotionBlurMode".into(),
        json!(if blur { 2 } else { 0 }),
    );
    files
        .global
        .polyplus
        .insert("onboardingMotionBlur".into(), json!(strength as i64));

    set(
        files,
        "polytime.json",
        "isEnabled",
        json!(f.time_changer.unwrap_or(false)),
    );
    set(
        files,
        "polytime.json",
        "time",
        json!(f.time.map_or(12.0, ticks_to_hours)),
    );

    // Crosshair: PolyCrosshair's normal crosshair, drawn as the other
    // client drew it
    match &f.crosshair {
        Some(cross) => {
            set(files, "polycrosshair.json", "enabled", json!(cross.enabled));
            if let Some((index, png)) = cross
                .grid
                .as_ref()
                .filter(|grid| grid.pixels.iter().any(|on| *on))
                .and_then(|grid| polycrosshair_image(grid, cross.color.unwrap_or(0xFFFF_FFFF)))
            {
                set(files, "polycrosshair.json", "normal_enabled", json!(true));
                set(
                    files,
                    "polycrosshair.json",
                    "normal_grid_size",
                    json!(index),
                );
                set(files, "polycrosshair.json", "normal_image", json!(png));
                set(files, "polycrosshair.json", "normal_circles", json!(""));
                // A chosen colour replaces the game's inverted look
                set(
                    files,
                    "polycrosshair.json",
                    "normal_blending",
                    json!({ "enabled": cross.color.is_none() }),
                );
            }
        }
        None => set(files, "polycrosshair.json", "enabled", json!(false)),
    }

    // Block outline: Custom Block Highlight, its own file outside OneConfig
    if let Some(outline) = &f.block_outline {
        let cbh = files
            .global
            .json
            .entry("custom-block-highlight.json".to_string())
            .or_default();
        cbh.insert("enableModRendering".into(), json!(outline.enabled));
        let mut primary = Map::new();
        primary.insert("enabled".into(), json!(true));
        if let Some(width) = outline.width {
            primary.insert("lineWidth".into(), json!(width.clamp(0.5, 15.0)));
        }
        if let Some(color) = outline.color {
            let opaque = signed(color | 0xFF00_0000);
            primary.insert(
                "color".into(),
                json!({"col1": opaque, "col2": opaque, "alpha": color >> 24}),
            );
        }
        cbh.insert("primary".into(), Value::Object(primary));
        if let Some(fill) = outline.fill {
            cbh.insert("fillEnabled".into(), json!(fill));
        }
        // PolyPlus puts its own look on at a first start unless the mod
        // was already set up
        files.global.markers.push(".cbh_info".to_string());
    }

    // Hurt camera shake: BetterHurtCam on 1.8.9, ShakeTweaks on newer
    let hurt_cam = f.hurt_cam.unwrap_or(true);
    // Both, as 1.8.9 and a newer version can share this folder
    files.toml.insert(
        "betterhurtcam.toml".to_string(),
        vec![
            ("configVersion".into(), "1".into()),
            (
                "multiplier".into(),
                if hurt_cam { "1.0" } else { "0.0" }.into(),
            ),
        ],
    );
    set_global(
        &mut files.global,
        "shaketweaks.json",
        "disableScreenDamage",
        json!(!hurt_cam),
    );

    files
        .disabled_mods
        .insert("freelook".into(), !f.freelook.unwrap_or(true));
    set(
        files,
        "freelook.json",
        "activationKey",
        keybind(f.freelook_key.as_ref()),
    );

    // Mods that only need switching on or off: (file, key, value, default)
    let toggles = [
        ("damagetint.json", "enabled", f.hit_color, false),
        ("glintcolorizer.json", "enabled", f.glint_colorizer, false),
        (
            "colorsaturation.json",
            "isEnabled",
            f.color_saturation,
            false,
        ),
        ("countdown.json", "enabled", f.tnt_countdown, false),
        ("polyweather.json", "isEnabled", f.weather_changer, false),
        ("polyhitbox.json", "enabled", f.hitboxes, false),
        ("fullbright.json", "enable", f.fullbright, false),
        ("fovchanger.json", "enabled", f.fov_changer, false),
        ("nametag.json", "isShowOwnNametag", f.nametags_own, true),
    ];
    for (file, key, value, default) in toggles {
        set(files, file, key, json!(value.unwrap_or(default)));
    }
    let item_physics = f.item_physics.unwrap_or(false);
    // Versions can share a game folder, and the first to open takes the
    // settings in for all: what 1.8.9's mods and the newer ones' read is
    // written side by side. O-ItemPhysicLite (1.8.9) uses the OSL JSON
    // serializer and a global config; later it is a OneConfig mod
    files.global.json.insert(
        "oitemphysic.json".into(),
        Map::from_iter([
            ("config".into(), json!("ItemPhysicLite")),
            ("version".into(), json!(0)),
            (
                "options".into(),
                json!({"ItemPhysicConfig": {"Toggle mod": item_physics}}),
            ),
        ]),
    );
    set(
        files,
        "itemphysicliteconfig.mixins.json",
        "enabled",
        json!(item_physics),
    );

    // Old animations: OverflowAnimations as a whole; off, items and the
    // tab list move the way the game's own do
    set(
        files,
        "overflowanimations.json",
        "modEnabled",
        json!(f.old_animations.unwrap_or(true)),
    );
    // Chat: Chatting's slide-in and smooth scrolling, ChatTweaks' stacking
    let chat_moves = f.chat_animations.unwrap_or(true);
    set(files, "chatting.json", "smoothChat", json!(chat_moves));
    set(files, "chatting.json", "smoothScrolling", json!(chat_moves));
    if let Some(ms) = f.chat_animation_ms.filter(|_| chat_moves) {
        set(
            files,
            "chatting.json",
            "smoothChatMs",
            json!(ms.clamp(50.0, 1000.0)),
        );
    }
    set(
        files,
        "chattweaks.json",
        "compactChat",
        json!(f.chat_stacking.unwrap_or(true)),
    );
    if let Some(opacity) = f.chat_background {
        // Written the way the game writes it, `0.0` rather than `0`
        let opacity = (opacity * 100.0).round() / 100.0;
        files
            .global
            .options
            .push(("textBackgroundOpacity".into(), format!("{opacity:?}")));
    }
    // Menu blur: Blur+ behind inventories, the game's own behind menus
    // (`menuBackgroundBlurriness`, which Blur+ also reads for its strength)
    if f.menu_blur == Some(false) {
        let blur = &mut files.global;
        for key in [
            "blurContainers",
            "blurBooks",
            "blurSigns",
            "blurCommandBlocks",
        ] {
            set_global(blur, "blur.json", key, json!(false));
        }
        // No darkening fading in behind screens either; 1 ms is Blur+'s least
        set_global(blur, "blur.json", "useGradient", json!(false));
        set_global(blur, "blur.json", "fadeTimeMillis", json!(1));
        set_global(blur, "blur.json", "fadeOutTimeMillis", json!(1));
        files
            .global
            .options
            .push(("menuBackgroundBlurriness".into(), "0".into()));
    }
    if let Some(animate) = f.menu_animations {
        set(
            files,
            "polyplus-pause.json",
            "classicOpenAnimation",
            json!(animate),
        );
    }
    if let Some(skies) = f.custom_skies {
        set_global(&mut files.global, "skyboxify.json", "enabled", json!(skies));
    }
    if let Some(vanilla) = f.vanilla_main_menu {
        set(
            files,
            "polyplus-mainmenu.json",
            "mainMenu",
            json!({
                "class": "org.polyfrost.polyplus.client.MainMenuChoice",
                "value": if vanilla { "VANILLA" } else { "LOBBY" },
            }),
        );
        if vanilla {
            // The Screens card substitutes Lobby for an unconfirmed Vanilla choice.
            set(
                files,
                "polyplus-screens.json",
                "onboardingAsked",
                json!(true),
            );
        }
    }
    if let Some(auras) = f.auras {
        set(
            files,
            "polyplus-cosmetics.json",
            "aurasVisibility",
            json!({
                "class": "org.polyfrost.polyplus.client.CosmeticVisibility",
                "value": if auras { "EVERYONE" } else { "NOBODY" },
            }),
        );
    }
    if let Some(cloth) = f.cloth_capes {
        // PolyPlus also keeps a per-profile mod toggle for WaveyCapes.
        for id in ["legacy-waveycapes", "waveycapes"] {
            files.disabled_mods.insert(id.into(), !cloth);
        }
        files
            .global
            .polyplus
            .insert("onboardingWaveyCapes".into(), json!(cloth));
        let capes = &mut files.global;
        let movement = if cloth {
            "BASIC_SIMULATION_3D"
        } else {
            "VANILLA"
        };
        let style = if cloth { "SMOOTH" } else { "BLOCKY" };
        set_global(capes, "waveycapes.json", "capeMovement", json!(movement));
        set_global(capes, "waveycapes.json", "capeStyle", json!(style));
    }
    // Shield colours: ShieldStatus keeps its options under the menu's
    // category, group and option titles
    if let Some(fade) = f.shield_color_fade {
        set_global(
            &mut files.global,
            "shieldstatus.json",
            "categories",
            json!({"General": {"groups": {"Appearance": {"options": {
                "Interpolate Shield Color": fade
            }}}}}),
        );
    }
    // Terrain fog: Sodium Extra's distance, -1 turning it off (0 is the
    // game's own)
    if f.terrain_fog == Some(false) {
        set_global(
            &mut files.global,
            "sodium-extra-options.json",
            "render_settings",
            json!({"fog_settings": {"atmospheric": {"distance_chunks": -1}}}),
        );
    }
    if let Some(layers) = f.skin_layers_3d {
        for id in ["legacy-skin-layers", "skinlayers3d"] {
            files.disabled_mods.insert(id.into(), !layers);
        }
        files
            .global
            .polyplus
            .insert("onboardingSkinLayers".into(), json!(layers));
        for key in [
            "enableHat",
            "enableJacket",
            "enableLeftSleeve",
            "enableRightSleeve",
            "enableLeftPants",
            "enableRightPants",
        ] {
            set_global(&mut files.global, "skinlayers.json", key, json!(layers));
        }
    }
    if let Some(hide) = f.hide_own_particles {
        set(files, "overflowparticles.json", "isCleanView", json!(hide));
    }
    let food = [
        ("showFoodValuesInTooltip", f.food_tooltip),
        ("showFoodValuesInTooltipAlways", f.food_tooltip_always),
        ("showFoodValuesHudOverlay", f.food_overlay),
    ];
    for (key, value) in food {
        if let Some(value) = value {
            set_global(&mut files.global, "appleskin.json5", key, json!(value));
        }
    }
}
