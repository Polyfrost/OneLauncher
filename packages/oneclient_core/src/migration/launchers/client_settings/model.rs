//! What a client's in-game settings say, in terms neither Lunar's nor
//! Dawn's: which HUD elements are on, where they sit and how they look, and
//! the feature mods that have a OneClient counterpart

use serde::{Deserialize, Serialize};

/// One of the nine points of the screen a HUD element is pinned to; the
/// element's own matching point sits there
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Anchor {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl Anchor {
    /// `0.0`, `0.5` or `1.0` across the screen (and the element)
    pub fn fx(self) -> f64 {
        match self {
            Self::TopLeft | Self::CenterLeft | Self::BottomLeft => 0.0,
            Self::TopCenter | Self::Center | Self::BottomCenter => 0.5,
            Self::TopRight | Self::CenterRight | Self::BottomRight => 1.0,
        }
    }

    /// `0.0`, `0.5` or `1.0` down the screen (and the element)
    pub fn fy(self) -> f64 {
        match self {
            Self::TopLeft | Self::TopCenter | Self::TopRight => 0.0,
            Self::CenterLeft | Self::Center | Self::CenterRight => 0.5,
            Self::BottomLeft | Self::BottomCenter | Self::BottomRight => 1.0,
        }
    }
}

/// A packed `0xAARRGGBB` colour
pub type Argb = u32;

/// Where an element sits: the element's `align` point is `x`/`y` scaled GUI
/// pixels (right and down) from the screen's `anchor` point
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Placement {
    pub anchor: Anchor,
    pub align: Anchor,
    pub x: f64,
    pub y: f64,
    pub scale: f64,
}

impl Placement {
    pub fn at(anchor: Anchor, x: f64, y: f64) -> Self {
        Self {
            anchor,
            align: anchor,
            x,
            y,
            scale: 1.0,
        }
    }
}

/// How a text element looks. `None` keeps OneClient's own default
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TextStyle {
    pub text_color: Option<Argb>,
    pub text_chroma: Option<bool>,
    pub shadow: Option<bool>,
    pub background: Option<bool>,
    pub background_color: Option<Argb>,
    pub border: Option<bool>,
    pub border_color: Option<Argb>,
    pub border_size: Option<f64>,
    pub brackets: Option<bool>,
    /// A box of this size (width, height, in unscaled GUI pixels) with the
    /// text centred in it, instead of one sized to the text
    #[serde(default)]
    pub fixed_box: Option<(f64, f64)>,
}

/// The HUD elements that have a OneClient counterpart
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum HudKind {
    Fps,
    Cps {
        right_click: Option<bool>,
    },
    Keystrokes {
        mouse: Option<bool>,
        space: Option<bool>,
        cps: Option<bool>,
        pressed_color: Option<Argb>,
        pressed_background: Option<Argb>,
    },
    Armor {
        held_item: Option<bool>,
        /// Durability as a percentage rather than points
        percent: Option<bool>,
        durability_left: Option<bool>,
        /// Durability written next to the pieces at all
        durability: Option<bool>,
        /// The gap between pieces, in GUI pixels
        spacing: Option<f64>,
        offhand: Option<bool>,
    },
    Coordinates {
        biome: Option<bool>,
        direction: Option<bool>,
        decimals: Option<u32>,
    },
    Direction,
    Ping,
    Memory {
        percent: Option<bool>,
    },
    Clock {
        twenty_four: Option<bool>,
    },
    Reach,
    Combo,
    Playtime,
    ServerAddress,
    Saturation,
    Speed,
    DayCounter,
    ItemCounter,
    ItemTracker,
    PotionEffects {
        names: Option<bool>,
        #[serde(default)]
        look: PotionLook,
    },
    Scoreboard {
        numbers: Option<bool>,
        /// The title row's background
        header_color: Option<Argb>,
    },
    BossBar,
    TabList(TabListLook),
    ActionBar,
    Title,
    /// The toggle sprint/sneak status line
    SprintStatus(SprintTexts),
}

/// How the player list looks. `None` keeps OneClient's own default
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TabListLook {
    pub header_color: Option<Argb>,
    pub footer_color: Option<Argb>,
    /// Drawn behind each player's row
    pub row_color: Option<Argb>,
    pub header: Option<bool>,
    pub footer: Option<bool>,
    pub heads: Option<bool>,
    /// Heads with their hat layer raised off the face
    pub hat_layer: Option<bool>,
    pub ping: Option<bool>,
    pub number_ping: Option<bool>,
    pub hide_false_ping: Option<bool>,
    pub self_at_top: Option<bool>,
    /// Opened and closed by its key rather than shown while held
    pub toggle: Option<bool>,
}

impl TabListLook {
    pub const UNSET: Self = Self {
        header_color: None,
        footer_color: None,
        row_color: None,
        header: None,
        footer: None,
        heads: None,
        hat_layer: None,
        ping: None,
        number_ping: None,
        hide_false_ping: None,
        self_at_top: None,
        toggle: None,
    };
}

/// How the potion effect list looks. `None` keeps OneClient's own default
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PotionLook {
    /// The game's own effect icons in the top right hidden
    pub hide_vanilla: Option<bool>,
    /// 1 left, 2 centred, 3 right; `None` follows the element's side
    pub text_align: Option<u8>,
    pub icon_blink: Option<bool>,
    pub name_blink: Option<bool>,
    /// Seconds left when an effect starts blinking
    pub blink_seconds: Option<f64>,
}

impl PotionLook {
    pub const UNSET: Self = Self {
        hide_vanilla: None,
        text_align: None,
        icon_blink: None,
        name_blink: None,
        blink_seconds: None,
    };
}

/// What the sprint status line says in each state. `None` keeps OneClient's
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SprintTexts {
    pub sprint_toggled: Option<String>,
    pub sprint_held: Option<String>,
    pub sprint: Option<String>,
    pub sneak_toggled: Option<String>,
    pub sneak_held: Option<String>,
    pub flying: Option<String>,
}

impl SprintTexts {
    pub const UNSET: Self = Self {
        sprint_toggled: None,
        sprint_held: None,
        sprint: None,
        sneak_toggled: None,
        sneak_held: None,
        flying: None,
    };
}

impl HudKind {
    /// A short stable name, used for file names and tests
    pub fn slug(&self) -> &'static str {
        match self {
            Self::Fps => "fps",
            Self::Cps { .. } => "cps",
            Self::Keystrokes { .. } => "keystrokes",
            Self::Armor { .. } => "armor",
            Self::Coordinates { .. } => "coordinates",
            Self::Direction => "direction",
            Self::Ping => "ping",
            Self::Memory { .. } => "memory",
            Self::Clock { .. } => "clock",
            Self::Reach => "reach",
            Self::Combo => "combo",
            Self::Playtime => "playtime",
            Self::ServerAddress => "server",
            Self::Saturation => "saturation",
            Self::Speed => "speed",
            Self::DayCounter => "day",
            Self::ItemCounter => "itemcounter",
            Self::ItemTracker => "itemtracker",
            Self::PotionEffects { .. } => "potions",
            Self::Scoreboard { .. } => "scoreboard",
            Self::BossBar => "bossbar",
            Self::TabList(_) => "tab",
            Self::ActionBar => "actionbar",
            Self::Title => "title",
            Self::SprintStatus(_) => "togglesprint",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hud {
    pub kind: HudKind,
    pub shown: bool,
    /// `None` leaves OneClient's own spot (elements the other client only
    /// restyled)
    pub placement: Option<Placement>,
    pub style: TextStyle,
    /// Sized against a set GUI scale instead of following the game's; `None`
    /// takes the placement's scale at the game's GUI scale
    #[serde(default)]
    pub fixed_scale: Option<FixedScale>,
}

impl Hud {
    /// The game's own player list, which VanillaHUD draws the same way once
    /// told to: no slide, flat heads, ping as bars
    pub fn vanilla_tab_list() -> Self {
        Self {
            kind: HudKind::TabList(TabListLook {
                header_color: Some(0x8000_0000),
                footer_color: Some(0x8000_0000),
                row_color: Some(0x20FF_FFFF),
                header: Some(true),
                footer: Some(true),
                heads: Some(true),
                hat_layer: Some(false),
                ping: Some(true),
                number_ping: Some(false),
                self_at_top: Some(false),
                toggle: Some(false),
                ..TabListLook::default()
            }),
            shown: true,
            placement: None,
            style: TextStyle {
                shadow: Some(true),
                background: Some(true),
                background_color: Some(0x8000_0000),
                ..TextStyle::default()
            },
            fixed_scale: None,
        }
    }
}

/// An element drawn at `scale` times `gui_scale` screen pixels per unit,
/// whatever the game's GUI scale (Lunar draws its HUD this way)
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct FixedScale {
    pub scale: f64,
    pub gui_scale: f64,
    /// `gui_scale` divided by Minecraft's effective GUI scale
    pub factor: f64,
}

/// A key as `key.keyboard.<name>` / `key.mouse.<n>`, the way OneConfig
/// writes keybinds on every version
pub type KeyName = String;

/// Feature mods with a OneClient counterpart. `None` keeps OneClient's own
/// default
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Features {
    pub toggle_sprint: Option<bool>,
    pub toggle_sneak: Option<bool>,
    pub fly_boost: Option<f64>,
    pub zoom: Option<bool>,
    pub zoom_key: Option<KeyName>,
    pub zoom_smooth: Option<bool>,
    pub zoom_scroll: Option<bool>,
    pub motion_blur: Option<bool>,
    /// The other client's strength, `0.0..=1.0`
    pub motion_blur_strength: Option<f64>,
    pub crosshair: Option<Crosshair>,
    pub block_outline: Option<BlockOutline>,
    pub time_changer: Option<bool>,
    /// Ticks, `0..24000`
    pub time: Option<i64>,
    pub freelook: Option<bool>,
    pub freelook_key: Option<KeyName>,
    pub nametags_own: Option<bool>,
    pub hurt_cam: Option<bool>,
    pub hit_color: Option<bool>,
    pub glint_colorizer: Option<bool>,
    pub color_saturation: Option<bool>,
    pub tnt_countdown: Option<bool>,
    pub weather_changer: Option<bool>,
    pub hitboxes: Option<bool>,
    pub fullbright: Option<bool>,
    pub item_physics: Option<bool>,
    pub chat_stacking: Option<bool>,
    pub fov_changer: Option<bool>,
    /// Resource-pack skies
    pub custom_skies: Option<bool>,
    /// The pause menu fading and rising in as it opens
    pub menu_animations: Option<bool>,
    /// The game's own title screen rather than OneClient's
    pub vanilla_main_menu: Option<bool>,
    /// Other players' aura cosmetics
    pub auras: Option<bool>,
    /// Capes that move like cloth
    pub cloth_capes: Option<bool>,
    /// Old (1.7-style) animations; `false` keeps the game's own
    pub old_animations: Option<bool>,
    /// Blur behind menus and inventories
    pub menu_blur: Option<bool>,
    /// Chat's background opacity, `0.0..=1.0`
    pub chat_background: Option<f64>,
    /// Chat messages sliding in and scrolling smoothly
    pub chat_animations: Option<bool>,
    /// How long a chat message takes to slide in, in milliseconds
    pub chat_animation_ms: Option<f64>,
    /// Food values in item tooltips, at least while shift is held
    pub food_tooltip: Option<bool>,
    /// Food values in item tooltips without holding shift
    pub food_tooltip_always: Option<bool>,
    /// What the held food would fill, shown on the hunger bar
    pub food_overlay: Option<bool>,
    /// Chat messages sent with a key, in the order the other client lists them
    pub auto_text: Option<Vec<AutoTextMacro>>,
    /// A shield's colour fading between its states rather than switching
    pub shield_color_fade: Option<bool>,
    /// Fog over distant terrain; `false` clears it
    pub terrain_fog: Option<bool>,
    /// Skin layers drawn in 3D
    pub skin_layers_3d: Option<bool>,
    /// Your own potion particles hidden in first person
    pub hide_own_particles: Option<bool>,
}

/// One message the other client sends when a key is pressed
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AutoTextMacro {
    pub text: String,
    /// `None` when the other client had no key for it
    pub key: Option<KeyName>,
    /// Held with the key, as AutoText keeps them: shift 1, control 2, alt 4
    pub modifiers: u8,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crosshair {
    pub enabled: bool,
    /// A square grid of pixels, row by row, when the other client drew one
    pub grid: Option<CrosshairGrid>,
    pub color: Option<Argb>,
    pub scale: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CrosshairGrid {
    pub size: usize,
    pub pixels: Vec<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockOutline {
    pub enabled: bool,
    pub color: Option<Argb>,
    pub width: Option<f64>,
    pub fill: Option<bool>,
    pub fill_color: Option<Argb>,
}

/// One settings profile of the other client
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SettingsProfile {
    /// What the player called it, shown as the OneConfig profile's name
    pub name: String,
    /// The profile the other client falls back to; it becomes OneConfig's
    /// own default profile
    pub is_default: bool,
    pub active: bool,
    pub huds: Vec<Hud>,
    pub features: Features,
    /// Mods turned on there that OneClient has nothing for, by their name
    /// in the other client
    pub unmatched: Vec<String>,
}
