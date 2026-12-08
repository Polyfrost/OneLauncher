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
    Anchor, Argb, Features, Hud, HudKind, KeyName, Placement, SettingsProfile, TextStyle,
};
use super::oneconfig::{Global, ProfileFiles};

const SECTION: &str = "org.polyfrost.oneconfig.api.hud.v1.Section";
const HUD_ANCHOR: &str = "org.polyfrost.oneconfig.api.hud.v1.HudAnchor";

const EVERGREEN: &str = "org.polyfrost.evergreenhud.client.hud";
const VANILLA: &str = "org.polyfrost.vanillahud.hud";
const SPRINT_HUD: &str = "org.polyfrost.polysprint.client.PolySprintHud";

/// The OneConfig HUD class an element becomes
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
        HudKind::TabList => vanilla("TabListHud", "vanillahud-tab.json"),
        HudKind::ActionBar => vanilla("ActionBarHud", "vanillahud-actionbar.json"),
        HudKind::Title => vanilla("TitleHud", "vanillahud-title.json"),
        HudKind::SprintStatus => (SPRINT_HUD.to_string(), None),
    }
}

/// VanillaHUD's elements live under fixed names and are merged into rather
/// than replaced
pub(super) fn is_fixed_hud_file(name: &str) -> bool {
    name.starts_with("vanillahud-")
}

/// HUDs an import replaces in a profile it writes to: the ones it manages
/// that a profile can hold many of
#[cfg(test)]
pub(super) fn is_replaceable_hud(class: &str) -> bool {
    MANAGED.iter().any(|kind| {
        let (managed, fixed) = hud_class(kind);
        fixed.is_none() && managed == class
    })
}

/// Every class [`is_replaceable_hud`] says yes to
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
    HudKind::PotionEffects { names: None },
    HudKind::Scoreboard { numbers: None },
    HudKind::BossBar,
    HudKind::TabList,
    HudKind::ActionBar,
    HudKind::Title,
    HudKind::SprintStatus,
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
            // Each key draws its own box; the element itself has none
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
        } => {
            // Lunar lists the pieces top to bottom with their durability
            put("direction", json!(1));
            put("style", json!(0));
            if let Some(held) = held_item {
                put("showMainHand", json!(held));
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
        HudKind::PotionEffects { names: Some(names) } => {
            put("global", json!({ "nameEnabled": names }));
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
            numbers: Some(numbers),
        } => {
            // 0 hide, 2 always show
            put("scoreboardPoints", json!(if *numbers { 2 } else { 0 }));
        }
        HudKind::SprintStatus => {
            // PolySprint shows the element unless this says it was set up
            put("hiddenMigrated", json!(true));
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
    out.insert("hidden".into(), json!(!hud.shown));
    style(&hud.style, &mut out);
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
pub(super) fn render(profile: &SettingsProfile) -> ProfileFiles {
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
                files.global.vanilla_moved.push(file.0.clone());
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
    features(&profile.features, &mut files);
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
fn features(f: &Features, files: &mut ProfileFiles) {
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
        set_global(&mut files.global, "zoomify.json", key, value);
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

    // Time changer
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
    files.global.toml.insert(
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

    // Freelook: OneConfig switches it through disabled-mods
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
    let toggles: [(&str, &str, Option<bool>, bool); 9] = [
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
        set(files, "chatting.json", "smoothChatMs", json!(ms.clamp(50.0, 1000.0)));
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
    if f.menu_blur == Some(false) {
        set_global(&mut files.global, "blur.json", "blurContainers", json!(false));
        // Blur+ keeps the game's menu blur too, and puts its own back over options.txt
        set_global(&mut files.global, "blur.json", "radius", json!(0));
        files
            .global
            .options
            .push(("menuBackgroundBlurriness".into(), "0".into()));
    }
    // Food values: AppleSkin's tooltips and hunger bar preview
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_measure_inward_from_the_section_edge() {
        let right = position(&Placement::at(Anchor::TopRight, -3.0, 5.0));
        assert_eq!(right["section"]["value"], "TopRight");
        assert_eq!(right["relativeX"], json!(3.0));
        assert_eq!(right["relativeY"], json!(5.0));
        assert_eq!(right["posSchema"], json!(1));

        let bottom = position(&Placement::at(Anchor::BottomCenter, -20.0, -40.0));
        assert_eq!(bottom["relativeX"], json!(-20.0));
        assert_eq!(bottom["relativeY"], json!(40.0));
        assert_eq!(bottom["growthAnchor"]["value"], "Auto");

        let mut split = Placement::at(Anchor::BottomCenter, -124.0, 0.0);
        split.align = Anchor::BottomRight;
        let split = position(&split);
        assert_eq!(split["growthAnchor"]["value"], "BottomRight");
        assert_eq!(split["relativeX"], json!(-124.0));
    }

    #[test]
    fn elements_carry_their_own_options() {
        let hud = |kind: HudKind, anchor: Anchor| Hud {
            kind,
            shown: true,
            placement: Some(Placement::at(anchor, 0.0, 0.0)),
            style: TextStyle {
                background_color: Some(0x6F00_0000),
                ..TextStyle::default()
            },
        };
        let (name, keys) = hud_file(&hud(
            HudKind::Keystrokes {
                mouse: Some(false),
                space: Some(true),
                cps: Some(false),
                pressed_color: Some(0xFF00_0000),
                pressed_background: None,
            },
            Anchor::TopLeft,
        ))
        .unwrap();
        assert_eq!(name, "keystrokes.json");
        assert_eq!(keys["rows"], json!(["Movement", "Spacebar"]));
        assert_eq!(keys["showBackground"], json!(false));
        assert_eq!(keys["unpressedBg"]["value"], json!([0, 0, 0, 111]));

        let (_, armor) = hud_file(&hud(
            HudKind::Armor {
                held_item: Some(false),
                percent: None,
                durability_left: None,
                durability: None,
            },
            Anchor::BottomRight,
        ))
        .unwrap();
        assert_eq!(armor["showMainHand"], json!(false));
        assert_eq!(
            armor["textPosition"],
            json!(0),
            "right-side armour reads leftwards"
        );
        assert_eq!(armor["direction"], json!(1));

        let (_, fps) = hud_file(&hud(HudKind::Fps, Anchor::TopRight)).unwrap();
        assert_eq!(
            (fps["prefix"].clone(), fps["suffix"].clone()),
            (json!(""), json!(" FPS"))
        );
        assert_eq!(fps["bgRadius"], json!(0.0));
        assert_eq!(
            fps["hudClass"],
            json!("org.polyfrost.evergreenhud.client.hud.FpsHud")
        );
    }

    #[test]
    fn polytime_hours_follow_the_game_clock() {
        assert_eq!(ticks_to_hours(6000), 12.0);
        assert_eq!(ticks_to_hours(18000), 0.0);
        assert_eq!(ticks_to_hours(19855), 1.86);
        assert_eq!(ticks_to_hours(0), 6.0);
    }

    fn profile(features: Features) -> SettingsProfile {
        SettingsProfile {
            name: "Test".into(),
            is_default: false,
            active: true,
            huds: Vec::new(),
            features,
            unmatched: Vec::new(),
        }
    }

    #[test]
    fn every_profile_writes_the_same_feature_keys() {
        let quiet = render(&profile(Features::default()));
        let busy = render(&profile(Features {
            toggle_sprint: Some(true),
            zoom_key: Some("key.keyboard.v".into()),
            motion_blur: Some(true),
            motion_blur_strength: Some(0.4),
            time_changer: Some(true),
            time: Some(19855),
            ..Features::default()
        }));
        let keys = |files: &ProfileFiles| -> Vec<(String, Vec<String>)> {
            files
                .configs
                .iter()
                .filter(|(file, _)| *file != "polycrosshair.json")
                .map(|(file, map)| (file.clone(), map.keys().cloned().collect()))
                .collect()
        };
        assert_eq!(keys(&quiet), keys(&busy));
        assert_eq!(busy.configs["polysprint.json"]["toggleSprint"], json!(true));
        assert_eq!(busy.configs["polyblur.json"]["strength"], json!(5.0));
        assert_eq!(busy.configs["polytime.json"]["time"], json!(1.86));
        assert_eq!(
            busy.configs["polyzoom-keybinds.json"]["zoomKey"]["keyCodes"],
            json!(["key.keyboard.v"])
        );
        assert!(
            busy.global
                .options
                .contains(&("key_zoomify.key.zoom".into(), "key.keyboard.v".into()))
        );
        assert_eq!(busy.global.polyplus["onboardingMotionBlurMode"], json!(2));
    }

    #[test]
    fn a_drawn_crosshair_becomes_polycrosshairs_normal_one() {
        let grid = super::super::crosshair::decode_lunar("LCCH-9-EKxJgvAfgiRrEAA=");
        let files = render(&profile(Features {
            crosshair: Some(super::super::model::Crosshair {
                enabled: true,
                grid,
                color: None,
                scale: None,
            }),
            ..Features::default()
        }));
        let cross = &files.configs["polycrosshair.json"];
        assert_eq!(cross["enabled"], json!(true));
        assert_eq!(cross["normal_grid_size"], json!(1));
        assert!(cross["normal_image"].as_str().unwrap().starts_with("iVBOR"));
    }

    #[test]
    fn colours_are_signed_argb_or_rgba_lists() {
        assert_eq!(signed(0xFFFF_FFFF), -1);
        assert_eq!(signed(0x8000_0000), -2_147_483_648);
        assert_eq!(poly_color(0x80FF_0010)["value"], json!([255, 0, 16, 128]));
    }

    #[test]
    fn single_copy_huds_keep_their_file_and_others_are_replaced() {
        assert!(is_fixed_hud_file("vanillahud-scoreboard.json"));
        assert!(!is_fixed_hud_file("fps.json"));
        assert!(is_replaceable_hud(
            "org.polyfrost.evergreenhud.client.hud.FpsHud"
        ));
        assert!(!is_replaceable_hud(
            "org.polyfrost.vanillahud.hud.ScoreboardHud"
        ));
        assert!(!is_replaceable_hud(
            "org.polyfrost.chatting.hud.ChatWindowHud"
        ));
    }
}
