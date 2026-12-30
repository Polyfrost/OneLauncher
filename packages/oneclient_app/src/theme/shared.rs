use std::collections::BTreeMap;
use std::rc::Rc;

use polyfrost_design::theme::{
    FontSlot, FontSlotName, ResolvedTheme, SeedColor, ThemeFile, ThemeStyle,
};
use polyfrost_design::{self as design, Contrast, Scheme, Style};
use serde_json::{Map, Value, json};

use super::colors::{Display, Hex, Palette, with_alpha};
use super::{Theme, pixel_font_size_of, resolve_theme, slug};

const APP: &str = "oneclient";
const PIXEL_ICONS: &str = "pixel-icons";
const MAX_RADIUS_SCALE: f32 = 1.5;

fn scheme(light: bool) -> Scheme {
    if light { Scheme::Light } else { Scheme::Dark }
}

pub(super) fn style_of(theme: &Theme) -> ThemeStyle {
    if theme.liquid_glass {
        ThemeStyle::Polyglass
    } else if theme.pixel_font_size.is_some_and(|step| step > 0.) {
        ThemeStyle::Pixel
    } else {
        ThemeStyle::Polyfrost
    }
}

fn base_theme(style: ThemeStyle, light: bool) -> Rc<Theme> {
    resolve_theme(match (style, light) {
        (ThemeStyle::Polyfrost, false) => "dark",
        (ThemeStyle::Polyfrost, true) => "light",
        (ThemeStyle::Polyglass, false) => "polyglass-dark",
        (ThemeStyle::Polyglass, true) => "polyglass-light",
        (ThemeStyle::Pixel, false) => "minecraft-dark",
        (ThemeStyle::Pixel, true) => "minecraft-light",
    })
}

fn text_slot(style: ThemeStyle) -> FontSlotName {
    match style {
        ThemeStyle::Pixel => FontSlotName::Pixel,
        ThemeStyle::Polyfrost | ThemeStyle::Polyglass => FontSlotName::Sans,
    }
}

pub fn to_shared(theme: &Theme) -> ThemeFile {
    let palette = theme.colors;
    let style = style_of(theme);
    let base = base_theme(style, palette.light);
    let glass = design::Theme::of(scheme(palette.light), Style::Glass, Contrast::Normal).colors;
    let background = |color: Hex, glass: design::Color| {
        let color = design::Color::from(color);
        if style == ThemeStyle::Polyglass {
            color.with_alpha(glass.a)
        } else {
            color
        }
    };

    let seeds = [
        ("background", Hex(with_alpha(palette.page.0, 255))),
        ("surface", Hex(with_alpha(palette.card.0, 255))),
        ("text", palette.text),
        ("text-secondary", palette.text_secondary),
        ("border", palette.border),
        ("accent", palette.accent),
    ]
    .into_iter()
    .map(|(seed, color)| (seed.to_string(), SeedColor::from(design::Color::from(color))))
    .collect();

    let exact = [
        ("bg.page", background(palette.page, glass.bg_page)),
        ("bg.chrome", background(palette.page_elevated, glass.bg_chrome)),
        ("bg.surface", palette.card.into()),
        ("bg.control", background(palette.component, glass.bg_control)),
        ("border.subtle", palette.border.into()),
        ("text.primary", palette.text.into()),
        ("text.secondary", palette.text_secondary.into()),
        ("accent.solid", palette.accent.into()),
    ];
    let own = [
        ("status.danger.text", palette.danger),
        ("status.success.text", palette.success),
        ("status.warning.text", palette.warning),
        ("status.info.text", palette.info),
        ("border.control", palette.border_control),
        ("accent.on-solid", palette.on_accent),
        ("accent.ring", palette.focus_ring),
    ];
    let tokens = exact
        .into_iter()
        .chain(
            own.into_iter()
                .filter_map(|(token, color)| Some((token, color?.into()))),
        )
        .map(|(token, color)| (token.to_string(), color))
        .collect();

    let fonts = [
        (text_slot(style), &theme.font, &base.font),
        (FontSlotName::Mono, &theme.mono_font, &base.mono_font),
    ]
    .into_iter()
    .filter(|(_, font, default)| font != default)
    .map(|(slot, font, _)| {
        let font = FontSlot {
            family: font.clone(),
            ..FontSlot::default()
        };
        (slot, font)
    })
    .collect();

    let mut apps = Map::new();
    if theme.pixel_icons != base.pixel_icons {
        apps.insert(APP.into(), json!({ PIXEL_ICONS: theme.pixel_icons }));
    }

    let radius = f64::from(theme.radius_scale.clamp(0., MAX_RADIUS_SCALE));
    ThemeFile {
        schema: None,
        id: format!("{APP}-{}", slug(&theme.name)),
        name: theme.name.clone(),
        author: theme.author.clone(),
        style,
        mode: scheme(palette.light),
        seeds,
        tokens,
        high_contrast: theme
            .high_contrast
            .iter()
            .map(|(token, color)| (token.clone(), (*color).into()))
            .collect(),
        radius_scale: Some((radius * 1000.).round() / 1000.),
        glass: None,
        fonts,
        apps,
    }
}

fn palette_of(resolved: &ResolvedTheme) -> Palette {
    let token = |name: &str| {
        Hex::from(
            resolved
                .colors
                .get(name)
                .unwrap_or(design::Color::TRANSPARENT),
        )
    };
    Palette {
        light: resolved.mode == Scheme::Light,
        page: token("bg.page"),
        page_elevated: token("bg.chrome"),
        card: token("bg.surface"),
        component: token("bg.control"),
        border: token("border.subtle"),
        text: token("text.primary"),
        text_secondary: token("text.secondary"),
        accent: token("accent.solid"),
        danger: Some(token("status.danger.text")),
        success: Some(token("status.success.text")),
        warning: Some(token("status.warning.text")),
        info: Some(token("status.info.text")),
        border_control: Some(token("border.control")),
        on_accent: Some(token("accent.on-solid")),
        focus_ring: Some(token("accent.ring")),
    }
}

pub fn from_shared(file: &ThemeFile) -> anyhow::Result<Theme> {
    let resolved = file.resolve(false)?;
    let base = base_theme(file.style, file.mode == Scheme::Light);
    let mut colors = palette_of(&resolved);
    for color in [
        &mut colors.page,
        &mut colors.page_elevated,
        &mut colors.component,
    ] {
        color.0 = with_alpha(color.0, 255);
    }

    let family = |slot: FontSlotName, default: &str| {
        file.fonts
            .get(&slot)
            .map_or_else(|| default.to_string(), |font| font.family.clone())
    };
    let text = text_slot(file.style);
    let font = family(text, &base.font);
    let pixel_font_size = pixel_font_size_of(&font).or_else(|| {
        file.fonts
            .get(&text)
            .and_then(|font| font.pixel_size)
            .map(|size| size as f32)
    });

    Ok(Theme {
        id: String::new(),
        name: file.name.clone(),
        radius_scale: file
            .radius_scale
            .map_or(base.radius_scale, |scale| scale as f32),
        mono_font: family(FontSlotName::Mono, &base.mono_font),
        font,
        pixel_font_size,
        pixel_icons: file
            .apps
            .get(APP)
            .and_then(|app| app.get(PIXEL_ICONS))
            .and_then(Value::as_bool)
            .unwrap_or(base.pixel_icons),
        liquid_glass: resolved.translucent,
        font_files: BTreeMap::new(),
        colors,
        author: file.author.clone(),
        high_contrast: file
            .high_contrast
            .iter()
            .map(|(token, color)| (token.clone(), Hex::from(*color)))
            .collect(),
        dir: None,
    })
}

pub fn from_code(code: &str) -> anyhow::Result<Theme> {
    let code = code.trim();
    let file = if code.starts_with("OC1.") {
        ThemeFile::from_oc1(code, "imported")?
    } else {
        ThemeFile::from_share_code(code)?
    };
    from_shared(&file)
}

pub fn share_code(id: &str) -> anyhow::Result<String> {
    Ok(to_shared(&resolve_theme(id)).to_share_code()?)
}

pub fn hard_to_read(theme: &Theme) -> bool {
    !theme.liquid_glass
        && to_shared(theme).resolve(false).is_ok_and(|resolved| {
            resolved.contrast_report().iter().any(|check| {
                matches!(
                    check.fg.as_str(),
                    "text.primary" | "text.secondary" | "accent.on-solid"
                ) && check.ratio < 4.5
            })
        })
}

fn high_contrast_palette(theme: &Theme) -> Palette {
    if !theme.is_builtin() {
        match to_shared(theme).resolve(true) {
            Ok(resolved) => return palette_of(&resolved),
            Err(err) => tracing::warn!(theme = theme.id, "no high contrast colors: {err}"),
        }
    }
    let style = match style_of(theme) {
        ThemeStyle::Polyfrost => Style::Flat,
        ThemeStyle::Polyglass => Style::Glass,
        ThemeStyle::Pixel => Style::Pixel,
    };
    let theme = design::Theme::of(scheme(theme.colors.light), style, Contrast::High);
    design::Palette::from(theme).into()
}

pub(super) fn for_display(theme: Rc<Theme>, display: Display) -> Rc<Theme> {
    let colors = if display.high_contrast {
        high_contrast_palette(&theme)
    } else if display.opaque && theme.liquid_glass {
        Palette {
            card: Hex(with_alpha(theme.colors.card.0, 255)),
            ..theme.colors
        }
    } else {
        return theme;
    };
    Rc::new(Theme {
        colors,
        liquid_glass: false,
        ..(*theme).clone()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::BUILTIN_THEMES;
    use crate::theme::colors::contrast_ratio;

    const HIGH_CONTRAST: Display = Display {
        high_contrast: true,
        opaque: false,
    };

    #[test]
    fn built_in_colors_match_the_design_system() {
        for (id, scheme, style) in [
            ("dark", Scheme::Dark, Style::Flat),
            ("light", Scheme::Light, Style::Flat),
            ("minecraft-dark", Scheme::Dark, Style::Pixel),
            ("minecraft-light", Scheme::Light, Style::Pixel),
        ] {
            let shared = design::Theme::of(scheme, style, Contrast::Normal);
            assert!(
                resolve_theme(id).colors == design::Palette::from(shared).into(),
                "{id}"
            );
        }
    }

    #[test]
    fn share_codes_keep_every_built_in_look() {
        for id in BUILTIN_THEMES {
            let theme = resolve_theme(id);
            let back = from_code(&share_code(id).unwrap()).unwrap();
            let (a, b) = (theme.colors, back.colors);
            assert!(
                a.light == b.light
                    && a.page == b.page
                    && a.page_elevated == b.page_elevated
                    && a.card == b.card
                    && a.component == b.component
                    && a.border == b.border
                    && a.text == b.text
                    && a.text_secondary == b.text_secondary
                    && a.accent == b.accent
                    && a.on_accent == b.on_accent,
                "{id} colors"
            );
            assert!(
                theme.name == back.name
                    && theme.radius_scale == back.radius_scale
                    && theme.font == back.font
                    && theme.mono_font == back.mono_font
                    && theme.pixel_font_size == back.pixel_font_size
                    && theme.pixel_icons == back.pixel_icons
                    && theme.liquid_glass == back.liquid_glass,
                "{id} shape"
            );
        }
    }

    #[test]
    fn high_contrast_makes_every_theme_readable_and_solid() {
        for id in BUILTIN_THEMES {
            let builtin = resolve_theme(id);
            let mut custom = (*builtin).clone();
            custom.dir = Some("themes".into());
            custom.colors.text_secondary = custom.colors.page;
            for theme in [builtin, Rc::new(custom)] {
                let shown = for_display(theme, HIGH_CONTRAST);
                let colors = shown.colors;
                assert!(!shown.liquid_glass);
                for background in [colors.page, colors.card, colors.component] {
                    assert_eq!(background.0.a(), 255, "{id}");
                    for text in [colors.text, colors.text_secondary] {
                        assert!(contrast_ratio(text.0, background.0) >= 6.95, "{id}");
                    }
                }
            }
        }
    }

    #[test]
    fn unreadable_codes_are_rejected() {
        for code in ["", "hello", "PT1.", "PT1.!!!", "OC1.{}"] {
            assert!(from_code(code).is_err(), "{code}");
        }
    }
}
