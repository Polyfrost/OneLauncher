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
    Anchor, Argb, BlockOutline, Crosshair, Features, Hud, HudKind, Placement, PotionLook,
    SettingsProfile, SprintTexts, TabListLook, TextStyle,
};

/// Mods with nothing in OneClient yet, by Dawn's id, with the name players
/// know them by. Only ones a player can notice are listed; Dawn's own
/// performance, account and launcher toggles are left out
const UNMATCHED: &[(&str, &str)] = &[
    ("armorBar", "Armor Bar"),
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
        // A box of a set size rather than one fitted to the text
        fixed_box: (get(obj, &key("backgroundType")) == Some("static"))
            .then(|| {
                Some((
                    number(obj, &key("backgroundWidth"))?,
                    number(obj, &key("backgroundHeight"))?,
                ))
            })
            .flatten()
            .filter(|(w, h)| *w > 0.0 && *h > 0.0),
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
            spacing: number(obj, "spacing"),
            offhand: flag(obj, "showOffhandItem").or_else(|| flag(obj, "offhand:hudEnabled1")),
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
            look: PotionLook {
                hide_vanilla: flag(obj, "hideVanillaEffects"),
                text_align: get(obj, "textAlignment").and_then(|a| match a {
                    "left" => Some(1),
                    "center" => Some(2),
                    "right" => Some(3),
                    _ => None,
                }),
                icon_blink: flag(obj, "enableIconBlink"),
                // Dawn only has a switch for the icon; its names stay still
                name_blink: flag(obj, "enableIconBlink").map(|_| false),
                blink_seconds: number(obj, "durationBlinkSeconds"),
            },
        },
        "scoreboard" => HudKind::Scoreboard {
            numbers: flag(obj, "showNumbers"),
            header_color: color(obj, "titleBackgroundColor").map(|(c, _)| c),
        },
        "bossBar" => HudKind::BossBar,
        "toggleSprint" => {
            let text = |key: &str| get(obj, key).filter(|t| !t.is_empty()).map(str::to_string);
            HudKind::SprintStatus(SprintTexts {
                sprint_toggled: text("sprintingToggledText"),
                sprint_held: text("sprintingKeyHeldText"),
                sprint: text("sprintingVanillaText"),
                sneak_toggled: text("sneakingToggledText"),
                sneak_held: text("sneakingKeyHeldText"),
                flying: text("flyingText"),
            })
        }
        _ => return None,
    })
}

/// The player list: off, Dawn leaves the game's own. Dawn colours the
/// header and footer like the rest of the list
fn tab_list(obj: &Map<String, Value>) -> Hud {
    let mut hud = Hud::vanilla_tab_list();
    if flag(obj, "enabled") != Some(true) {
        return hud;
    }
    let background = color(obj, "backgroundColor").map(|(c, _)| c);
    let off = |key: &str| flag(obj, key).map(|on| !on);
    let HudKind::TabList(vanilla) = &hud.kind else {
        unreachable!()
    };
    let vanilla = vanilla.clone();
    hud.kind = HudKind::TabList(TabListLook {
        header_color: background.or(vanilla.header_color),
        footer_color: background.or(vanilla.footer_color),
        row_color: color(obj, "rowColor").map(|(c, _)| c).or(vanilla.row_color),
        header: off("disableHeader").or(vanilla.header),
        footer: off("disableFooter").or(vanilla.footer),
        heads: off("disablePlayerHeads").or(vanilla.heads),
        hat_layer: flag(obj, "renderHatLayer").or(vanilla.hat_layer),
        number_ping: flag(obj, "displayPingAsNumber").or(vanilla.number_ping),
        self_at_top: flag(obj, "hoistSelf1").or(vanilla.self_at_top),
        toggle: flag(obj, "toggleTablist"),
        ..vanilla
    });
    if background.is_some() {
        hud.style.background_color = background;
    }
    hud
}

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
    // Dawn has no message stacking
    f.chat_stacking = Some(false);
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
            fixed_scale: None,
        });
    }
    // VanillaHUD's list always exists; only its look comes from Dawn
    if let Some(obj) = mods.get("tablist").and_then(Value::as_object) {
        huds.push(tab_list(obj));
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
            fixed_scale: None,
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
    // Parts of matched mods that OneClient has nothing for
    let on = |id: &str| {
        mods.get(id)
            .and_then(Value::as_object)
            .filter(|o| flag(o, "enabled") == Some(true))
    };
    let parts = [
        (
            "Tooltip Animations",
            on("tooltips").is_some_and(|o| {
                get(o, "tooltipAnimationEasing").is_some_and(|e| e != "none")
                    && number(o, "tooltipAnimationDuration").is_some_and(|d| d > 0.0)
            }),
        ),
        (
            "Subtitle Colours",
            on("subtitles").is_some_and(|o| flag(o, "subtitleColorsEnabled") == Some(true)),
        ),
        (
            "No Hit Direction Tilt",
            on("animations").is_some_and(|o| flag(o, "disableHitDirection") == Some(true)),
        ),
        (
            "Effects Hidden in Inventory",
            on("potionEffects").is_some_and(|o| flag(o, "hideInventoryStatus") == Some(true)),
        ),
    ];
    unmatched.extend(
        parts
            .into_iter()
            .filter(|(_, used)| *used)
            .map(|(name, _)| name.to_string()),
    );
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
