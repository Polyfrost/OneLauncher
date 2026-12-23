use std::cell::{Cell, RefCell};
use std::rc::Rc;

use freya::prelude::{Color, State};
use serde::{Deserialize, Serialize};

use super::{Theme, counterpart, resolve_theme};

pub const MODRINTH_COLOR: Color = Color::from_rgb(27, 217, 106);
pub const CURSEFORGE_COLOR: Color = Color::from_rgb(241, 100, 54);

const GHOST_ALPHA: [u8; 3] = [12, 26, 38];

thread_local! {
    static REVISION: Cell<Option<State<u32>>> = const { Cell::new(None) };
    static ACTIVE: RefCell<Option<Rc<Theme>>> = const { RefCell::new(None) };
    static PREVIEW: RefCell<Option<Rc<Theme>>> = const { RefCell::new(None) };
    static ACCENT: Cell<Option<Rgb>> = const { Cell::new(None) };
    /// The other variant's text once looked up, until the theme changes
    static OTHER_TEXT: Cell<Option<Option<Rgb>>> = const { Cell::new(None) };
}

type Rgb = (u8, u8, u8);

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

pub fn apply(theme: &str, accent: Option<&str>) {
    ACTIVE.set(Some(resolve_theme(theme)));
    OTHER_TEXT.set(None);
    ACCENT.set(accent.and_then(parse_hex));
}

pub(super) fn refresh_active() {
    ACTIVE.set(ACTIVE.with_borrow(|theme| theme.as_ref().map(|theme| resolve_theme(&theme.id))));
    OTHER_TEXT.set(None);
    bump_revision();
}

pub fn preview(theme: Option<Theme>) {
    PREVIEW.set(theme.map(Rc::new));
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

/// The nearest colour to `rgb`, moving toward the theme's text colour, that
/// reads at 4.5:1 on cards as well as on the page
fn readable(rgb: Rgb) -> Rgb {
    let palette = palette();
    let grounds = [palette.page.rgb(), palette.component.rgb()];
    let text = palette.text.rgb();
    let mut step = 0.;
    loop {
        let candidate = mix(rgb, text, step);
        if step >= 1. || grounds.iter().all(|g| contrast(candidate, *g) >= 4.5) {
            return candidate;
        }
        step += 0.05;
    }
}

/// Secondary text that stays legible at small sizes on cards; the plain
/// secondary colour is kept for icons and rules
pub fn fg_secondary_readable() -> Color {
    color(readable(palette().text_secondary.rgb()))
}

/// The accent as text (links, "Edit", "Select all"): the accent itself
/// when it reads well, lightened or darkened toward the text otherwise
pub fn brand_text() -> Color {
    color(readable(brand_rgb()))
}

pub fn fg_secondary_hover() -> Color {
    color(mix(palette().text_secondary.rgb(), (0, 0, 0), 0.2))
}

pub fn fg_secondary_pressed() -> Color {
    color(mix(palette().text_secondary.rgb(), (0, 0, 0), 0.4))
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
                .map(|id| resolve_theme(&id))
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
    if is_light() {
        on_media().with_a(190)
    } else {
        fg_secondary()
    }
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
/// What labels on a filled control must reach against its fill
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
    pick_text(light_text_rgb(), dark_text_rgb(), background)
}

/// Light or dark text for `background`, whichever reaches 4.5:1 against it.
/// A tinted light text that falls just short on a mid-tone fill is lifted
/// toward white first; dark text is kept where light text never read well.
/// When neither reaches it, the one that reads better
fn pick_text(light: Rgb, dark: Rgb, background: Rgb) -> Rgb {
    let mut step = 0.;
    let lifted = loop {
        let candidate = mix(light, (255, 255, 255), step);
        if step >= 1. || contrast(candidate, background) >= MIN_TEXT_CONTRAST {
            break candidate;
        }
        step += 0.1;
    };
    let (on_light, on_dark) = (contrast(lifted, background), contrast(dark, background));
    let light_too_dim = contrast(light, background) < MIN_LIGHT_TEXT_CONTRAST;
    if light_too_dim && on_dark >= MIN_TEXT_CONTRAST {
        return dark;
    }
    if on_light >= MIN_TEXT_CONTRAST {
        lifted
    } else if on_dark >= MIN_TEXT_CONTRAST || on_dark > on_light {
        dark
    } else {
        lifted
    }
}

pub fn on_color(background: Color) -> Color {
    color(text_on((background.r(), background.g(), background.b())))
}

pub fn on_brand() -> Color {
    color(text_on(brand_rgb()))
}

pub fn on_brand_strong() -> Color {
    if needs_dark_text(brand_rgb()) {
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

/// The edge of an empty checkbox or radio: the only sign it can be ticked,
/// so it reaches 3:1 on cards and on the page, as non-text controls must
pub fn control_outline() -> Color {
    let palette = palette();
    let grounds = [
        palette.page.rgb(),
        palette.component.rgb(),
        palette.page_elevated.rgb(),
    ];
    let from = palette.text_secondary.rgb();
    let text = palette.text.rgb();
    let mut step = 0.;
    loop {
        let candidate = mix(from, text, step);
        if step >= 1. || grounds.iter().all(|g| contrast(candidate, *g) >= 3.) {
            return color(candidate);
        }
        step += 0.05;
    }
}

pub fn control_border() -> Color {
    if is_light() {
        component_border_pressed()
    } else {
        component_border()
    }
}

pub fn danger() -> Color {
    Color::from_rgb(255, 68, 68)
}

pub fn danger_hover() -> Color {
    Color::from_rgb(214, 52, 52)
}

pub fn danger_pressed() -> Color {
    Color::from_rgb(255, 86, 86)
}

pub fn danger_disabled() -> Color {
    Color::from_rgb(235, 48, 48)
}

pub fn success() -> Color {
    Color::from_rgb(35, 154, 96)
}

fn code(dark: Rgb, light: Rgb) -> Color {
    color(if is_light() { light } else { dark })
}

pub fn code_info() -> Color {
    code((97, 175, 239), (30, 100, 200))
}

pub fn code_warn() -> Color {
    code((229, 192, 123), (150, 95, 0))
}

pub fn code_error() -> Color {
    code((224, 108, 117), (200, 45, 55))
}

pub fn code_debug() -> Color {
    code((152, 195, 121), (55, 125, 45))
}

pub fn code_chat() -> Color {
    code((198, 120, 221), (150, 50, 170))
}

pub fn code_muted() -> Color {
    code((120, 128, 140), (95, 104, 118))
}

pub fn selection_bg() -> Color {
    brand().with_a(60)
}

pub fn toast_action() -> Color {
    Color::from_rgb(155, 161, 166)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIGHT: Rgb = ON_DARK_BG;
    const DARK: Rgb = ON_LIGHT_BG;

    #[test]
    fn text_on_a_fill_reads_at_4_5_in_every_state() {
        // The default accent, hovered (darker) and pressed (lighter), and
        // the danger fills
        let brand = (0x2B, 0x4B, 0xFF);
        let fills = [
            brand,
            mix(brand, (0, 0, 0), 0.13),
            mix(brand, (255, 255, 255), 0.06),
            (255, 68, 68),
            (214, 52, 52),
            (255, 86, 86),
            // Mid-tone accents where white falls short and dark text wins
            (0x3E, 0x8E, 0xF5),
            (0x9A, 0x6B, 0xFF),
            (0xE0, 0x8A, 0x1E),
        ];
        for fill in fills {
            let text = pick_text(LIGHT, DARK, fill);
            assert!(
                contrast(text, fill) >= MIN_TEXT_CONTRAST,
                "{fill:?}: {:.2}",
                contrast(text, fill)
            );
        }
    }

    #[test]
    fn the_pressed_accent_gets_its_own_text() {
        // The light label tuned for the accent falls short on the lighter
        // pressed fill; picked for that fill, it reads
        let brand = (0x2B, 0x4B, 0xFF);
        let pressed = mix(brand, (255, 255, 255), 0.06);
        let tuned = pick_text(LIGHT, DARK, brand);
        let own = pick_text(LIGHT, DARK, pressed);
        assert!(contrast(own, pressed) >= MIN_TEXT_CONTRAST);
        assert!(contrast(own, pressed) >= contrast(tuned, pressed));
    }

    #[test]
    fn light_fills_keep_dark_text_and_dark_fills_light_text() {
        assert_eq!(pick_text(LIGHT, DARK, (250, 250, 250)), DARK);
        let on_navy = pick_text(LIGHT, DARK, (20, 24, 60));
        assert!(contrast(on_navy, (20, 24, 60)) >= MIN_TEXT_CONTRAST);
        assert_ne!(on_navy, DARK);
    }
}
