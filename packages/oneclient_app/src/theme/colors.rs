use std::cell::{Cell, RefCell};
use std::rc::Rc;

use freya::prelude::{Color, State};
use polyfrost_design::{self as design, Contrast, Scheme, Style};
use serde::{Deserialize, Serialize};

use super::shared::for_display;
use super::{Theme, counterpart, resolve_theme};

pub const MODRINTH_COLOR: Color = Color::from_rgb(27, 217, 106);
pub const CURSEFORGE_COLOR: Color = Color::from_rgb(241, 100, 54);

const GHOST_ALPHA: [u8; 3] = [12, 26, 38];

thread_local! {
    static REVISION: Cell<Option<State<u32>>> = const { Cell::new(None) };
    static ACTIVE: RefCell<Option<Rc<Theme>>> = const { RefCell::new(None) };
    static PREVIEW: RefCell<Option<Rc<Theme>>> = const { RefCell::new(None) };
    static DISPLAY: Cell<Display> = const { Cell::new(Display { high_contrast: false, opaque: false }) };
    static ACCENT: Cell<Option<Rgb>> = const { Cell::new(None) };
    /// The other variant's text once looked up, until the theme changes
    static OTHER_TEXT: Cell<Option<Option<Rgb>>> = const { Cell::new(None) };
}

type Rgb = (u8, u8, u8);

#[derive(Clone, Copy, Default, PartialEq)]
pub struct Display {
    pub high_contrast: bool,
    pub opaque: bool,
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub struct Hex(pub Color);

impl TryFrom<String> for Hex {
    type Error = String;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if let Some(rgb) = parse_hex(&value) {
            return Ok(Hex(color(rgb)));
        }
        let digits = value.trim().trim_start_matches('#');
        match u32::from_str_radix(digits, 16) {
            Ok(packed) if digits.len() == 8 && digits.is_ascii() => {
                let (r, g, b) = unpack(packed >> 8);
                Ok(Hex(Color::from_argb(packed as u8, r, g, b)))
            }
            _ => Err(format!("'{value}' is not a #RRGGBB or #RRGGBBAA color")),
        }
    }
}

impl From<Hex> for String {
    fn from(Hex(color): Hex) -> Self {
        match color.a() {
            255 => format_hex(color),
            alpha => format!("{}{alpha:02X}", format_hex(color)),
        }
    }
}

impl From<design::Color> for Hex {
    fn from(color: design::Color) -> Self {
        Hex(Color::from(color.argb()))
    }
}

impl From<Hex> for design::Color {
    fn from(Hex(color): Hex) -> Self {
        design::Color::rgba(color.r(), color.g(), color.b(), color.a())
    }
}

impl Hex {
    fn rgb(self) -> Rgb {
        (self.0.r(), self.0.g(), self.0.b())
    }
}

#[derive(Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct Palette {
    #[serde(default)]
    pub light: bool,
    pub page: Hex,
    pub page_elevated: Hex,
    pub card: Hex,
    pub component: Hex,
    pub border: Hex,
    pub text: Hex,
    pub text_secondary: Hex,
    pub accent: Hex,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub danger: Option<Hex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success: Option<Hex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<Hex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub info: Option<Hex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub border_control: Option<Hex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_accent: Option<Hex>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_ring: Option<Hex>,
}

impl From<design::Palette> for Palette {
    fn from(palette: design::Palette) -> Self {
        Self {
            light: palette.light,
            page: palette.page.into(),
            page_elevated: palette.page_elevated.into(),
            card: palette.card.into(),
            component: palette.component.into(),
            border: palette.border.into(),
            text: palette.text.into(),
            text_secondary: palette.text_secondary.into(),
            accent: palette.accent.into(),
            danger: palette.danger.map(Hex::from),
            success: palette.success.map(Hex::from),
            warning: palette.warning.map(Hex::from),
            info: palette.info.map(Hex::from),
            border_control: palette.border_control.map(Hex::from),
            on_accent: palette.on_accent.map(Hex::from),
            focus_ring: palette.focus_ring.map(Hex::from),
        }
    }
}

pub fn parse_hex(value: &str) -> Option<Rgb> {
    let digits = value.trim().trim_start_matches('#');
    if digits.len() != 6 || !digits.is_ascii() {
        return None;
    }
    let packed = u32::from_str_radix(digits, 16).ok()?;
    Some(unpack(packed))
}

pub fn format_hex(color: Color) -> String {
    format!("#{:02X}{:02X}{:02X}", color.r(), color.g(), color.b())
}

fn unpack(packed: u32) -> Rgb {
    ((packed >> 16) as u8, (packed >> 8) as u8, packed as u8)
}

fn color((r, g, b): Rgb) -> Color {
    Color::from_rgb(r, g, b)
}

fn blend(from: u8, to: u8, amount: f32) -> u8 {
    (f32::from(from) + (f32::from(to) - f32::from(from)) * amount).round() as u8
}

pub(crate) fn interpolate(from: Color, to: Color, amount: f32) -> Color {
    Color::from_argb(
        blend(from.a(), to.a(), amount),
        blend(from.r(), to.r(), amount),
        blend(from.g(), to.g(), amount),
        blend(from.b(), to.b(), amount),
    )
}

fn mix((ar, ag, ab): Rgb, (br, bg, bb): Rgb, amount: f32) -> Rgb {
    (
        blend(ar, br, amount),
        blend(ag, bg, amount),
        blend(ab, bb, amount),
    )
}

pub fn bind_revision(revision: State<u32>) {
    REVISION.with(|slot| slot.set(Some(revision)));
}

fn bump_revision() {
    REVISION.with(|slot| {
        if let Some(mut revision) = slot.get() {
            *revision.write() += 1;
        }
    });
}

fn shown(id: &str) -> Rc<Theme> {
    for_display(resolve_theme(id), DISPLAY.get())
}

pub fn apply(theme: &str, accent: Option<&str>, display: Display) {
    DISPLAY.set(display);
    let theme = shown(theme);
    let page = theme.colors.page.rgb();
    let custom = !theme.is_builtin();
    ACTIVE.set(Some(theme));
    OTHER_TEXT.set(None);
    ACCENT.set(accent.and_then(parse_hex).filter(|accent| {
        !display.high_contrast || (custom && contrast(*accent, page) >= MIN_ACCENT_CONTRAST)
    }));
}

pub(super) fn refresh_active() {
    ACTIVE.set(ACTIVE.with_borrow(|theme| theme.as_ref().map(|theme| shown(&theme.id))));
    OTHER_TEXT.set(None);
    bump_revision();
}

pub fn preview(theme: Option<Theme>) {
    PREVIEW.set(theme.map(|theme| for_display(Rc::new(theme), DISPLAY.get())));
    OTHER_TEXT.set(None);
    bump_revision();
}

pub fn active_theme() -> Rc<Theme> {
    REVISION.with(|slot| {
        if let Some(revision) = slot.get() {
            let _ = revision.try_read();
        }
    });
    PREVIEW
        .with_borrow(Clone::clone)
        .or_else(|| ACTIVE.with_borrow(Clone::clone))
        .unwrap_or_else(|| resolve_theme(""))
}

fn palette() -> Palette {
    active_theme().colors
}

fn shared() -> &'static design::Theme {
    let scheme = if is_light() {
        Scheme::Light
    } else {
        Scheme::Dark
    };
    let contrast = if DISPLAY.get().high_contrast {
        Contrast::High
    } else {
        Contrast::Normal
    };
    design::Theme::of(scheme, Style::Flat, contrast)
}

fn token(own: Option<Hex>, fallback: design::Color) -> Color {
    own.unwrap_or(fallback.into()).0
}

pub fn prompt_palette() -> design::Palette {
    let palette = palette();
    design::Palette {
        component: palette.component.into(),
        border: palette.border.into(),
        border_control: palette.border_control.map(design::Color::from),
        text: palette.text.into(),
        text_secondary: palette.text_secondary.into(),
        ..design::Palette::from(shared())
    }
}

fn strong_rgb() -> Rgb {
    if is_light() {
        (0, 0, 0)
    } else {
        (255, 255, 255)
    }
}

fn brand_rgb() -> Rgb {
    ACCENT.get().unwrap_or_else(|| palette().accent.rgb())
}

pub fn page() -> Color {
    palette().page.0
}

pub fn page_elevated() -> Color {
    palette().page_elevated.0
}

pub fn card() -> Color {
    palette().card.0
}

pub fn fg_primary() -> Color {
    palette().text.0
}

pub fn fg_primary_hover() -> Color {
    color(mix(palette().text.rgb(), strong_rgb(), 0.12))
}

pub fn fg_primary_pressed() -> Color {
    color(mix(palette().text.rgb(), strong_rgb(), 0.25))
}

pub fn fg_primary_disabled() -> Color {
    let palette = palette();
    color(mix(palette.text.rgb(), palette.page.rgb(), 0.3))
}

pub fn fg_secondary() -> Color {
    palette().text_secondary.0
}

fn secondary_shift() -> Rgb {
    if DISPLAY.get().high_contrast {
        strong_rgb()
    } else {
        (0, 0, 0)
    }
}

pub fn fg_secondary_hover() -> Color {
    color(mix(palette().text_secondary.rgb(), secondary_shift(), 0.2))
}

pub fn fg_secondary_pressed() -> Color {
    color(mix(palette().text_secondary.rgb(), secondary_shift(), 0.4))
}

pub fn fg_strong() -> Color {
    color(strong_rgb())
}

/// The text colour of the active theme family's dark or light variant, so text drawn on top of
/// art, media or the accent follows custom themes instead of the built-in palette
fn variant_text(light: bool, fallback: Rgb) -> Rgb {
    let theme = active_theme();
    if theme.colors.light == light {
        return theme.colors.text.rgb();
    }
    OTHER_TEXT
        .get()
        .unwrap_or_else(|| {
            let text = counterpart(&theme.id)
                .map(|id| shown(&id))
                .filter(|other| other.colors.light == light)
                .map(|other| other.colors.text.rgb());
            OTHER_TEXT.set(Some(text));
            text
        })
        .unwrap_or(fallback)
}

/// Light text for dark backgrounds
fn light_text_rgb() -> Rgb {
    variant_text(false, ON_DARK_BG)
}

/// Dark text for light backgrounds
fn dark_text_rgb() -> Rgb {
    variant_text(true, ON_LIGHT_BG)
}

pub fn on_media() -> Color {
    color(light_text_rgb())
}

pub fn is_light() -> bool {
    palette().light
}

pub fn on_art() -> Color {
    if is_light() { on_media() } else { fg_primary() }
}

pub fn on_art_secondary() -> Color {
    // The muted grey would sink into bright artwork
    on_art().with_a(if is_light() { 215 } else { 205 })
}

pub fn art_backdrop() -> Color {
    if is_light() { Color::BLACK } else { page() }
}

pub fn shade() -> Color {
    if is_light() { page() } else { Color::BLACK }
}

const ON_LIGHT_BG: Rgb = (22, 30, 54);
const ON_DARK_BG: Rgb = (213, 219, 255);

const MIN_LIGHT_TEXT_CONTRAST: f32 = 3.;
const MIN_ACCENT_CONTRAST: f32 = 3.;
const MIN_TEXT_CONTRAST: f32 = 4.5;

fn luminance((r, g, b): Rgb) -> f32 {
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.;
        if value <= 0.03928 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

pub(crate) fn contrast_ratio(a: Color, b: Color) -> f32 {
    let rgb = |color: Color| (color.r(), color.g(), color.b());
    contrast(rgb(a), rgb(b))
}

fn needs_dark_text(background: Rgb) -> bool {
    contrast(light_text_rgb(), background) < MIN_LIGHT_TEXT_CONTRAST
}

fn text_on(background: Rgb) -> Rgb {
    if needs_dark_text(background) {
        dark_text_rgb()
    } else {
        light_text_rgb()
    }
}

pub fn on_color(background: Color) -> Color {
    color(text_on((background.r(), background.g(), background.b())))
}

fn own_on_accent() -> Option<Color> {
    let palette = palette();
    palette
        .on_accent
        .filter(|text| {
            ACCENT.get().is_none()
                && contrast(text.rgb(), palette.accent.rgb()) >= MIN_TEXT_CONTRAST
        })
        .map(|text| text.0)
}

pub fn on_brand() -> Color {
    own_on_accent().unwrap_or_else(|| color(text_on(brand_rgb())))
}

pub fn high_contrast() -> bool {
    DISPLAY.get().high_contrast
}

pub fn focus_ring() -> Color {
    let palette = palette();
    match palette.focus_ring {
        Some(ring) if ACCENT.get().is_none() => ring.0,
        _ if contrast(brand_rgb(), palette.page.rgb()) >= MIN_ACCENT_CONTRAST => brand(),
        _ => fg_strong(),
    }
}

pub fn on_brand_strong() -> Color {
    if let Some(text) = own_on_accent() {
        text
    } else if needs_dark_text(brand_rgb()) {
        color(dark_text_rgb())
    } else {
        Color::WHITE
    }
}

pub fn on_brand_disabled() -> Color {
    let background = brand_disabled_rgb();
    if needs_dark_text(background) {
        color(mix(dark_text_rgb(), background, 0.35))
    } else {
        color(mix(light_text_rgb(), background, 0.06))
    }
}

pub fn brand() -> Color {
    color(brand_rgb())
}

pub fn brand_for(theme: &Theme) -> Color {
    color(ACCENT.get().unwrap_or_else(|| theme.colors.accent.rgb()))
}

pub fn brand_hover() -> Color {
    color(mix(brand_rgb(), (0, 0, 0), 0.13))
}

pub fn brand_pressed() -> Color {
    color(mix(brand_rgb(), (255, 255, 255), 0.06))
}

fn brand_disabled_rgb() -> Rgb {
    mix(brand_rgb(), palette().page.rgb(), 0.5)
}

pub fn brand_disabled() -> Color {
    color(brand_disabled_rgb())
}

pub fn disabled_opacity() -> f32 {
    if is_light() { 0.75 } else { 0.5 }
}

fn tinted(alpha: u8) -> Color {
    let (r, g, b) = strong_rgb();
    Color::from_argb(alpha, r, g, b)
}

pub fn ghost_overlay() -> Color {
    tinted(GHOST_ALPHA[0])
}

pub fn ghost_overlay_hover() -> Color {
    tinted(GHOST_ALPHA[1])
}

pub fn ghost_overlay_pressed() -> Color {
    tinted(GHOST_ALPHA[2])
}

pub fn component_bg() -> Color {
    palette().component.0
}

pub fn component_bg_hover() -> Color {
    color(mix(palette().component.rgb(), strong_rgb(), 0.04))
}

pub fn component_bg_pressed() -> Color {
    color(mix(palette().component.rgb(), strong_rgb(), 0.09))
}

pub fn component_bg_disabled() -> Color {
    let palette = palette();
    color(mix(palette.component.rgb(), palette.page.rgb(), 0.5))
}

pub fn with_alpha(color: Color, alpha: u8) -> Color {
    Color::from_argb(alpha, color.r(), color.g(), color.b())
}

fn border_scaled(scale: f32) -> Color {
    let border = palette().border.0;
    with_alpha(border, (f32::from(border.a()) * scale).min(255.) as u8)
}

pub fn component_border() -> Color {
    border_scaled(1.)
}

pub fn component_border_hover() -> Color {
    border_scaled(1.6)
}

pub fn component_border_pressed() -> Color {
    border_scaled(2.2)
}

pub fn control_off() -> Color {
    if is_light() {
        component_bg_pressed()
    } else {
        component_bg()
    }
}

pub fn control_border() -> Color {
    if let Some(border) = palette().border_control {
        border.0
    } else if is_light() {
        component_border_pressed()
    } else {
        component_border()
    }
}

pub fn danger() -> Color {
    token(palette().danger, shared().colors.status_danger_text)
}

/// Deeper than [`danger`] so [`on_danger`] stays readable on it
pub fn danger_fill() -> Color {
    Hex::from(shared().colors.status_danger_solid).0
}

pub fn on_danger() -> Color {
    Hex::from(shared().colors.status_danger_on_solid).0
}

pub fn danger_hover() -> Color {
    Hex::from(shared().colors.status_danger_hover).0
}

pub fn danger_pressed() -> Color {
    Hex::from(shared().colors.status_danger_pressed).0
}

pub fn warning_fill() -> Color {
    Hex::from(shared().colors.status_warning_solid).0
}

pub fn on_warning() -> Color {
    Hex::from(shared().colors.status_warning_on_solid).0
}

pub fn success() -> Color {
    token(palette().success, shared().colors.status_success_text)
}

pub fn code_info() -> Color {
    token(palette().info, shared().colors.status_info_text)
}

pub fn code_warn() -> Color {
    token(palette().warning, shared().colors.status_warning_text)
}

pub fn code_error() -> Color {
    danger()
}

pub fn code_debug() -> Color {
    success()
}

pub fn code_chat() -> Color {
    if DISPLAY.get().high_contrast {
        fg_primary()
    } else if is_light() {
        color((132, 40, 152))
    } else {
        color((198, 120, 221))
    }
}

pub fn code_muted() -> Color {
    fg_secondary()
}

pub fn selection_bg() -> Color {
    brand().with_a(60)
}
