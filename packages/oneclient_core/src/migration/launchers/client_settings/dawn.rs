//! Dawn (and Feather before it) keeps every in-game setting of a sync group
//! in `feather/configuration/profiles/<name>.json`, the active one named in
//! `feather/configuration/current.profile`
//!
//! Each mod is an object of strings: `"enabled": "true"`, `"hudAnchor":
//! "top_left"`, `"hudRelativeX": "1.0"`, colours as `"R/G/B/A"` or, for text,
//! `"<chroma>/R/G/B/A"`. Every key is written out, defaults included

use std::path::Path;

use serde_json::{Map, Value};

use super::model::{
    Anchor, Argb, BlockOutline, Crosshair, Features, Hud, HudKind, Placement, SettingsProfile,
    TextStyle,
};

/// Mods with nothing in OneClient yet, by Dawn's id, with the name players
/// know them by. Only ones a player can notice are listed; Dawn's own
/// performance, account and launcher toggles are left out
const UNMATCHED: &[(&str, &str)] = &[
    ("attackIndicator", "Attack Indicator"),
    ("autohidehud", "Auto Hide HUD"),
    ("autoperspective", "Auto Perspective"),
    ("autoText", "Auto Text"),
    ("blockIndicator", "Block Indicator"),
    ("customf3", "Custom F3"),
    ("damageIndicator", "Damage Indicator"),
    ("deathInfo", "Death Info"),
    ("elytras", "Elytra Tweaks"),
    ("hitindicator", "Hit Indicator"),
    ("horses", "Horse Stats"),
    ("itemCounter", "Item Counter"),
    ("itemdespawn", "Item Despawn Timer"),
    ("itemInfo1", "Item Info"),
    ("jumpreset", "Jump Reset"),
    ("lightleveloverlay", "Light Level Overlay"),
    ("lootBeams", "Loot Beams"),
    ("mobOverlay", "Mob Overlay"),
    ("mousestrokes", "Mouse Strokes"),
    ("packdisplay", "Pack Display"),
    ("shieldstatus", "Shield Status"),
    ("snaplook", "Snaplook"),
    ("stopwatch1", "Stopwatch"),
    ("teamtracker", "Team Tracker"),
    ("totem", "Totem Counter"),
    ("tps", "TPS"),
    ("uhcoverlay", "UHC Overlay"),
    ("waypoints", "Waypoints"),
];

fn get<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key).and_then(Value::as_str).map(str::trim)
}

fn flag(obj: &Map<String, Value>, key: &str) -> Option<bool> {
    match get(obj, key)? {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn number(obj: &Map<String, Value>, key: &str) -> Option<f64> {
    get(obj, key)?.parse::<f64>().ok().filter(|n| n.is_finite())
}

/// `R/G/B/A` or `<chroma>/R/G/B/A`
pub(super) fn color(obj: &Map<String, Value>, key: &str) -> Option<(Argb, bool)> {
    let parts: Vec<&str> = get(obj, key)?.split('/').collect();
    let (chroma, rgba) = match parts.as_slice() {
        [chroma, rest @ ..] if rest.len() == 4 => (*chroma == "true", rest),
        rest if rest.len() == 4 => (false, rest),
        _ => return None,
    };
    let mut c = [0u32; 4];
    for (slot, part) in c.iter_mut().zip(rgba) {
        *slot = part.parse::<u32>().ok()?.min(255);
    }
    Some(((c[3] << 24) | (c[0] << 16) | (c[1] << 8) | c[2], chroma))
}

fn anchor(name: &str) -> Option<Anchor> {
    Some(match name {
        "top_left" => Anchor::TopLeft,
        "top_center" => Anchor::TopCenter,
        "top_right" => Anchor::TopRight,
        "center_left" => Anchor::CenterLeft,
        "center" => Anchor::Center,
        "center_right" => Anchor::CenterRight,
        "bottom_left" => Anchor::BottomLeft,
        "bottom_center" => Anchor::BottomCenter,
        "bottom_right" => Anchor::BottomRight,
        _ => return None,
    })
}

/// A sub-element's keys carry a `name:` prefix
fn placement(obj: &Map<String, Value>, prefix: &str) -> Option<Placement> {
    let key = |k: &str| format!("{prefix}{k}");
    let anchor = anchor(get(obj, &key("hudAnchor"))?)?;
    let mut placement = Placement::at(
        anchor,
        number(obj, &key("hudRelativeX")).unwrap_or(0.0),
        number(obj, &key("hudRelativeY")).unwrap_or(0.0),
    );
    placement.scale = number(obj, &key("hudScale"))
        .filter(|s| *s > 0.0)
        .unwrap_or(1.0);
    Some(placement)
}

fn style(obj: &Map<String, Value>, prefix: &str) -> TextStyle {
    let key = |k: &str| format!("{prefix}{k}");
    let text = color(obj, &key("textColor"));
    let background = flag(obj, &key("background")).or_else(|| {
        get(obj, &key("displayMode"))
            .filter(|mode| matches!(*mode, "background" | "brackets" | "none"))
            .map(|mode| mode == "background")
    });
    let brackets = get(obj, &key("displayMode"))
        .filter(|mode| matches!(*mode, "background" | "brackets" | "none"))
        .map(|mode| mode == "brackets");
    TextStyle {
        text_color: text.map(|(c, _)| c),
        text_chroma: text.map(|(_, chroma)| chroma),
        shadow: flag(obj, &key("textShadow")).or_else(|| flag(obj, &key("textShadow1"))),
        background,
        background_color: color(obj, &key("backgroundColor")).map(|(c, _)| c),
        border: flag(obj, &key("border")),
        border_color: color(obj, &key("borderColor")).map(|(c, _)| c),
        border_size: number(obj, &key("borderThickness1")),
        brackets,
    }
}

fn hud_kind(id: &str, obj: &Map<String, Value>) -> Option<HudKind> {
    Some(match id {
        "fps" => HudKind::Fps,
        "cps" => HudKind::Cps {
            right_click: flag(obj, "right"),
        },
        "keystrokes" => HudKind::Keystrokes {
            mouse: get(obj, "clicksDisplayMode").map(|m| m != "none"),
            space: get(obj, "jumpDisplayMode").map(|m| m != "none"),
            cps: get(obj, "cpsDisplayMode").map(|m| m != "none"),
            pressed_color: color(obj, "textActiveColor").map(|(c, _)| c),
            pressed_background: color(obj, "backgroundActiveColor").map(|(c, _)| c),
        },
        "armorStatus" => HudKind::Armor {
            held_item: flag(obj, "mainhand:hudEnabled1"),
            percent: get(obj, "durabilityDisplay").map(|d| d == "percent"),
            durability_left: None,
            durability: None,
        },
        "coordinates" => HudKind::Coordinates {
            biome: flag(obj, "showBiome"),
            direction: flag(obj, "showDirection"),
            decimals: flag(obj, "showCoordDecimals").map(|on| {
                if on {
                    number(obj, "decimalPlaces").map_or(1, |n| n.clamp(0., 4.) as u32)
                } else {
                    0
                }
            }),
        },
        "direction" => HudKind::Direction,
        "ping" => HudKind::Ping,
        "comboDisplay" => HudKind::Combo,
        "reachDisplay" => HudKind::Reach,
        "time" => HudKind::Clock {
            twenty_four: get(obj, "timeFormat").map(|f| f == "24"),
        },
        "playtime" => HudKind::Playtime,
        "serverAddress" => HudKind::ServerAddress,
        "speedMeter" => HudKind::Speed,
        "systemresources" => HudKind::Memory {
            percent: flag(obj, "ramPercent"),
        },
        "potionEffects" => HudKind::PotionEffects {
            names: flag(obj, "enableEffectName"),
        },
        "scoreboard" => HudKind::Scoreboard {
            numbers: flag(obj, "showNumbers"),
        },
        "bossBar" => HudKind::BossBar,
        "toggleSprint" => HudKind::SprintStatus,
        _ => return None,
    })
}

/// Mods that only toggle a feature, handled in [`features`]
#[cfg(test)]
const FEATURE_MODS: &[&str] = &[
    "zoom",
    "crosshair",
    "blockOverlay",
    "motionBlur",
    "timeChanger",
    "perspective",
    "nametags",
    "camera",
    "hitbox",
    "brightness",
    "glint",
    "colorSaturation",
    "tnttimer",
    "weatherchanger",
    "itemPhysic",
    "fovChanger",
    "customChat",
    "tablist",
    "saturation",
];

fn features(mods: &Map<String, Value>) -> Features {
    let m = |id: &str| mods.get(id).and_then(Value::as_object);
    let on = |id: &str| m(id).and_then(|o| flag(o, "enabled"));
    let mut f = Features::default();

    if let Some(sprint) = m("toggleSprint") {
        let enabled = flag(sprint, "enabled").unwrap_or(false);
        f.toggle_sprint = Some(enabled && flag(sprint, "toggleSprint").unwrap_or(true));
        f.toggle_sneak = Some(enabled && flag(sprint, "toggleSneak").unwrap_or(false));
        f.fly_boost = number(sprint, "flyBoostAmount")
            .filter(|_| flag(sprint, "flyBoostToggle").unwrap_or(false));
    }
    f.zoom = on("zoom");
    if let Some(zoom) = m("zoom").filter(|z| flag(z, "enabled") == Some(true)) {
        f.zoom_key = number(zoom, "keyZoom").and_then(|code| super::keys::from_glfw(code as i64));
        // Dawn's smooth zoom only eases the zoom itself; the camera drifts
        // like the cinematic one with smooth movement
        f.zoom_smooth = flag(zoom, "smoothMovement");
        f.zoom_scroll = flag(zoom, "scrollZoom");
    }
    if let Some(blur) = m("motionBlur") {
        f.motion_blur = flag(blur, "enabled");
        f.motion_blur_strength = number(blur, "blurAmount").map(|n| (n / 100.0).clamp(0.0, 1.0));
    }
    if let Some(cross) = m("crosshair") {
        f.crosshair = Some(Crosshair {
            enabled: flag(cross, "enabled").unwrap_or(false),
            grid: None,
            color: color(cross, "color").map(|(c, _)| c),
            scale: None,
        });
    }
    if let Some(outline) = m("blockOverlay") {
        f.block_outline = Some(BlockOutline {
            enabled: flag(outline, "enabled").unwrap_or(false),
            color: color(outline, "outlineColor").map(|(c, _)| c),
            // Dawn's thickness is in hundredths of a block pixel-ish unit,
            // 25 being its default and vanilla's look
            width: number(outline, "outlineThickness").map(|t| (t / 25.0).clamp(0.5, 10.0)),
            fill: flag(outline, "fill"),
            fill_color: color(outline, "fillColor").map(|(c, _)| c),
        });
    }
    if let Some(time) = m("timeChanger") {
        f.time_changer = flag(time, "enabled");
        f.time = number(time, "percentage").map(|p| ((p / 100.0) * 24000.0) as i64 % 24000);
    }
    f.freelook = on("perspective");
    // The shake on taking damage is part of Dawn's animations
    f.hurt_cam = Some(m("animations").is_none_or(|a| {
        flag(a, "enabled") != Some(true)
            || (number(a, "hurtMultiplier").is_none_or(|n| n > 0.0)
                && get(a, "hurtAnimationMode").is_none_or(|mode| mode != "none"))
    }));
    // Dawn's animations are the game's own unless asked for older ones
    f.old_animations = Some(false);
    // Off, Dawn's nametags leave the game's own: no name over yourself
    if on("nametags") == Some(false) {
        f.nametags_own = Some(false);
    }
    if let Some(chat) = m("customChat") {
        let smooth = flag(chat, "enabled") == Some(true) && flag(chat, "smoothChat") == Some(true);
        f.chat_animations = Some(smooth);
        f.chat_animation_ms = number(chat, "speed").filter(|_| smooth);
    }
    if let Some(food) = m("saturation") {
        let on = flag(food, "enabled") == Some(true);
        let tooltip = get(food, "tooltipFoodValues");
        f.food_tooltip = Some(on && tooltip != Some("never"));
        f.food_tooltip_always = Some(on && tooltip == Some("always"));
        f.food_overlay = Some(on && flag(food, "foodGainOverlay").unwrap_or(true));
    }
    f.hitboxes = on("hitbox");
    f.fullbright = on("brightness");
    f.glint_colorizer = on("glint");
    f.color_saturation = on("colorSaturation");
    f.tnt_countdown = on("tnttimer");
    f.weather_changer = on("weatherchanger");
    f.item_physics = on("itemPhysic");
    f.fov_changer = on("fovChanger");
    f
}

/// Reads one profile file's mods
pub(super) fn read_profile(
    name: &str,
    is_default: bool,
    active: bool,
    mods: &Map<String, Value>,
) -> SettingsProfile {
    let mut huds = Vec::new();
    for (id, value) in mods {
        let Some(obj) = value.as_object() else {
            continue;
        };
        let Some(kind) = hud_kind(id, obj) else {
            continue;
        };
        // A HUD shows when its mod is on and its element isn't hidden
        let shown =
            flag(obj, "enabled").unwrap_or(false) && flag(obj, "hudEnabled1").unwrap_or(true);
        huds.push(Hud {
            kind,
            shown,
            placement: placement(obj, ""),
            style: style(obj, ""),
        });
    }
    // The saturation readout is a sub-element of Dawn's hunger tweaks
    if let Some(obj) = mods.get("saturation").and_then(Value::as_object)
        && let Some(placement) = placement(obj, "saturation:")
    {
        huds.push(Hud {
            kind: HudKind::Saturation,
            shown: flag(obj, "enabled").unwrap_or(false)
                && flag(obj, "saturation:hudEnabled1").unwrap_or(false),
            placement: Some(placement),
            style: style(obj, "saturation:"),
        });
    }
    huds.sort_by(|a, b| a.kind.slug().cmp(b.kind.slug()));

    let mut unmatched: Vec<String> = UNMATCHED
        .iter()
        .filter(|(id, _)| {
            mods.get(*id)
                .and_then(Value::as_object)
                .and_then(|o| flag(o, "enabled"))
                == Some(true)
        })
        .map(|(_, name)| (*name).to_string())
        .collect();
    unmatched.sort();

    SettingsProfile {
        name: name.to_string(),
        is_default,
        active,
        huds,
        features: features(mods),
        unmatched,
    }
}

/// Every settings profile under a `feather` folder
pub(super) fn read_all(feather: &Path) -> Vec<SettingsProfile> {
    let config = feather.join("configuration");
    let current = std::fs::read_to_string(config.join("current.profile"))
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| "default".to_string());
    let Ok(entries) = std::fs::read_dir(config.join("profiles")) else {
        return Vec::new();
    };
    let mut profiles: Vec<SettingsProfile> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path
                .file_name()?
                .to_str()?
                .strip_suffix(".json")?
                .to_string();
            let text = std::fs::read_to_string(&path).ok()?;
            let json: Value = serde_json::from_str(&text).ok()?;
            let mods = json.as_object()?;
            let active = name == current;
            let display = if name == "default" {
                "Default".to_string()
            } else {
                name.clone()
            };
            Some(read_profile(&display, name == "default", active, mods))
        })
        .collect();
    profiles.sort_by(|a, b| b.active.cmp(&a.active).then(a.name.cmp(&b.name)));
    profiles
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mods(json: &str) -> Map<String, Value> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn colours_read_with_and_without_a_chroma_flag() {
        let obj =
            mods(r#"{"a":"7/7/7/146","b":"false/255/85/0/255","c":"true/1/2/3/4","d":"oops"}"#);
        assert_eq!(color(&obj, "a"), Some((0x9207_0707, false)));
        assert_eq!(color(&obj, "b"), Some((0xFFFF_5500, false)));
        assert_eq!(color(&obj, "c"), Some((0x0401_0203, true)));
        assert_eq!(color(&obj, "d"), None);
    }

    #[test]
    fn a_hud_reads_its_place_look_and_whether_it_shows() {
        let all = mods(
            r#"{
            "fps":{"enabled":"true","hudEnabled1":"true","hudAnchor":"top_right","hudRelativeX":"-2.0",
                   "hudRelativeY":"3.5","hudScale":"1.5","textColor":"false/255/0/0/255",
                   "displayMode":"background","backgroundColor":"7/7/7/146","textShadow":"true"},
            "ping":{"enabled":"true","hudEnabled1":"false","hudAnchor":"top_left"},
            "lootBeams":{"enabled":"true"},
            "mousestrokes":{"enabled":"false"}
        }"#,
        );
        let profile = read_profile("Default", true, true, &all);
        let fps = profile
            .huds
            .iter()
            .find(|h| h.kind == HudKind::Fps)
            .unwrap();
        assert!(fps.shown);
        let p = fps.placement.unwrap();
        assert_eq!(
            (p.anchor, p.x, p.y, p.scale),
            (Anchor::TopRight, -2.0, 3.5, 1.5)
        );
        assert_eq!(fps.style.text_color, Some(0xFFFF_0000));
        assert_eq!(fps.style.background, Some(true));
        assert_eq!(fps.style.shadow, Some(true));

        let ping = profile
            .huds
            .iter()
            .find(|h| h.kind == HudKind::Ping)
            .unwrap();
        assert!(!ping.shown, "a hidden element stays hidden");
        assert_eq!(profile.unmatched, vec!["Loot Beams".to_string()]);
    }

    #[test]
    fn toggle_sprint_and_motion_blur_come_across() {
        let all = mods(
            r#"{
            "toggleSprint":{"enabled":"true","toggleSprint":"true","toggleSneak":"false"},
            "motionBlur":{"enabled":"true","blurAmount":"50.0"},
            "timeChanger":{"enabled":"true","percentage":"50"}
        }"#,
        );
        let f = read_profile("Default", true, true, &all).features;
        assert_eq!(f.toggle_sprint, Some(true));
        assert_eq!(f.toggle_sneak, Some(false));
        assert_eq!(f.motion_blur, Some(true));
        assert_eq!(f.motion_blur_strength, Some(0.5));
        assert_eq!(f.time_changer, Some(true));
        assert_eq!(f.time, Some(12000));
    }

    #[test]
    fn animations_chat_and_food_follow_dawn() {
        let all = mods(
            r#"{
            "camera":{"enabled":"true"},
            "animations":{"enabled":"true","hurtMultiplier":"0.0","hurtAnimationMode":"default"},
            "zoom":{"enabled":"true","smoothZoom":"true","smoothMovement":"false"},
            "nametags":{"enabled":"false"},
            "customChat":{"enabled":"true","smoothChat":"true","speed":"200"},
            "saturation":{"enabled":"true","tooltipFoodValues":"shiftOnly","foodGainOverlay":"true"}
        }"#,
        );
        let f = features(&all);
        // The third-person camera mod has nothing to do with the hurt shake
        assert_eq!(f.hurt_cam, Some(false));
        assert_eq!(f.zoom_smooth, Some(false));
        assert_eq!(f.old_animations, Some(false));
        assert_eq!(f.nametags_own, Some(false));
        assert_eq!((f.chat_animations, f.chat_animation_ms), (Some(true), Some(200.0)));
        assert_eq!(
            (f.food_tooltip, f.food_tooltip_always, f.food_overlay),
            (Some(true), Some(false), Some(true))
        );
    }

    #[test]
    fn every_feature_mod_is_known() {
        for id in FEATURE_MODS {
            assert!(!UNMATCHED.iter().any(|(u, _)| u == id), "{id} is both");
        }
    }
}
