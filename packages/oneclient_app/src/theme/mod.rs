use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::OnceLock;

use bytes::Bytes;
use freya::prelude::*;
use serde::{Deserialize, Serialize};

use crate::AppAssets;
use colors::Palette;

pub mod colors;
pub mod glass;

pub const NAVBAR_HEIGHT_PX: f32 = 80.;
pub const HOME_PADDING_PX: f32 = 48.;
pub const DEFAULT_FONT: &str = "Poppins";
pub const MONO_FONT: &str = "JetBrains Mono";
pub const MINECRAFT_FONT: &str = "Minecraft";
const PIXEL_BOOST_MAX: f32 = 2.5;
const PIXEL_BOOST_END: f32 = 17.;
const PIXEL_BOOST_RANGE: f32 = 8.;

const BUILTIN_THEMES: [&str; 6] = [
    "dark",
    "light",
    "polyglass-dark",
    "polyglass-light",
    "minecraft-dark",
    "minecraft-light",
];

thread_local! {
    static THEMES: RefCell<Vec<Rc<Theme>>> =
        RefCell::new(load_themes().into_iter().map(Rc::new).collect());
    static SCALE_FACTOR: Cell<f32> = const { Cell::new(1.) };
}

#[derive(Clone, PartialEq, Deserialize, Serialize)]
pub struct Theme {
    #[serde(skip)]
    pub id: String,
    pub name: String,
    #[serde(default = "default_radius_scale")]
    pub radius_scale: f32,
    #[serde(default = "default_font")]
    pub font: String,
    #[serde(default = "default_mono_font")]
    pub mono_font: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pixel_font_size: Option<f32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pixel_icons: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub liquid_glass: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub font_files: BTreeMap<String, Vec<PathBuf>>,
    pub colors: Palette,
    #[serde(skip)]
    dir: Option<PathBuf>,
}

fn default_radius_scale() -> f32 {
    1.
}

fn default_font() -> String {
    DEFAULT_FONT.to_string()
}

fn default_mono_font() -> String {
    MONO_FONT.to_string()
}

impl Theme {
    pub fn is_builtin(&self) -> bool {
        self.dir.is_none()
    }
}

pub fn themes() -> Vec<Rc<Theme>> {
    THEMES.with_borrow(Clone::clone)
}

pub const SYSTEM_THEME: &str = "system";

pub fn system_theme_id(dark: &str) -> String {
    format!("{SYSTEM_THEME}:{dark}")
}

pub fn family_name(name: &str) -> String {
    name.split_whitespace()
        .filter(|word| !matches!(*word, "Dark" | "Light"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn counterpart(id: &str) -> Option<String> {
    THEMES.with_borrow(|themes| counterpart_in(themes.iter().map(|theme| &**theme), id))
}

/// The id a theme's other variant would have: `x-dark` pairs with `x-light`, and the built-in
/// `dark` with `light`
fn sibling_id(id: &str) -> Option<String> {
    match id {
        "dark" => Some("light".into()),
        "light" => Some("dark".into()),
        id => id
            .strip_suffix("-dark")
            .map(|stem| format!("{stem}-light"))
            .or_else(|| id.strip_suffix("-light").map(|stem| format!("{stem}-dark"))),
    }
}

/// File names that would mark the other variant of `theme`, most specific first: the swapped
/// `-dark`/`-light` suffix, then for a theme without one the derived `<id>-light`/`<id>-dark`, and
/// for a suffixed theme its bare stem, which is how a single-file theme and its derived variant pair
fn filename_candidates(theme: &Theme) -> Vec<String> {
    let mut candidates: Vec<String> = sibling_id(&theme.id).into_iter().collect();
    match ["-dark", "-light"]
        .iter()
        .find_map(|suffix| theme.id.strip_suffix(suffix))
    {
        Some(stem) => candidates.push(stem.to_string()),
        None => {
            let other = if theme.colors.light { "dark" } else { "light" };
            candidates.push(format!("{}-{other}", theme.id));
        }
    }
    candidates
}

/// Generated ids retain their source so a saved derived variant can still find its original.
fn derived_source(id: &str) -> Option<&str> {
    let (source, suffix) = id.rsplit_once("--derived-")?;
    let (side, number) = suffix
        .split_once('-')
        .map_or((suffix, None), |(side, n)| (side, Some(n)));
    if !matches!(side, "dark" | "light")
        || number.is_some_and(|n| !n.parse::<u32>().is_ok_and(|n| n >= 2))
    {
        return None;
    }
    Some(source)
}

fn legacy_variant_base(theme: &Theme) -> String {
    let stem = ["-dark", "-light"]
        .iter()
        .find_map(|suffix| theme.id.strip_suffix(suffix))
        .unwrap_or(&theme.id);
    let other = if theme.colors.light { "dark" } else { "light" };
    format!("{stem}-{other}")
}

fn variant_number(id: &str, base: &str) -> Option<u32> {
    id.strip_prefix(base)?
        .strip_prefix('-')?
        .parse()
        .ok()
        .filter(|number| *number >= 2)
}

/// Reserve generated and filename pairs before matching the remaining variants by name.
/// Assign pairs once for the whole family so every lookup is reciprocal.
fn counterpart_in<'a>(themes: impl Iterator<Item = &'a Theme> + Clone, id: &str) -> Option<String> {
    let theme = themes.clone().find(|theme| theme.id == id)?;
    let family_label = family_name(&theme.name);
    let mut family: Vec<_> = themes
        .clone()
        .filter(|other| {
            other.is_builtin() == theme.is_builtin() && family_name(&other.name) == family_label
        })
        .collect();
    family.sort_by(|a, b| a.id.cmp(&b.id));
    let mut pairs = vec![None; family.len()];

    for (i, derived) in family.iter().enumerate() {
        let Some(source) = derived_source(&derived.id) else {
            continue;
        };
        if let Some(j) = family.iter().position(|original| {
            original.id == source && original.colors.light != derived.colors.light
        }) && pairs[i].is_none()
            && pairs[j].is_none()
        {
            pairs[i] = Some(j);
            pairs[j] = Some(i);
        }
    }

    for (i, variant) in family.iter().enumerate() {
        if pairs[i].is_some() {
            continue;
        }
        let other = filename_candidates(variant)
            .into_iter()
            .find_map(|candidate| {
                family.iter().enumerate().find_map(|(j, other)| {
                    (pairs[j].is_none()
                        && other.id == candidate
                        && other.colors.light != variant.colors.light)
                        .then_some(j)
                })
            });
        if let Some(j) = other {
            pairs[i] = Some(j);
            pairs[j] = Some(i);
        }
    }

    // Legacy loading visited custom themes in name order and used numbered filenames
    // when an unrelated file already occupied the expected name.
    let mut legacy_order: Vec<_> = (0..family.len()).collect();
    legacy_order.sort_by_key(|&index| (&family[index].name, &family[index].id));
    for i in legacy_order {
        let original = family[i];
        if pairs[i].is_some() || original.is_builtin() {
            continue;
        }
        let base = legacy_variant_base(original);
        if !themes.clone().any(|theme| theme.id == base) {
            continue;
        }
        let partner = family
            .iter()
            .enumerate()
            .filter(|(j, variant)| {
                pairs[*j].is_none() && original.colors.light != variant.colors.light
            })
            .filter_map(|(j, variant)| variant_number(&variant.id, &base).map(|number| (number, j)))
            .min();
        if let Some((_, j)) = partner {
            pairs[i] = Some(j);
            pairs[j] = Some(i);
        }
    }

    let remaining: Vec<_> = pairs
        .iter()
        .enumerate()
        .filter_map(|(index, pair)| pair.is_none().then_some(index))
        .collect();
    if let [a, b] = remaining.as_slice()
        && family[*a].colors.light != family[*b].colors.light
    {
        pairs[*a] = Some(*b);
        pairs[*b] = Some(*a);
    }
    let index = family.iter().position(|variant| variant.id == id)?;
    pairs[index].map(|other| family[other].id.clone())
}

pub fn light_variant(dark: &str) -> Option<String> {
    counterpart(dark).filter(|_| !resolve_theme(dark).colors.light)
}

pub fn system_pair(id: &str) -> Option<(String, String)> {
    let dark = match id {
        SYSTEM_THEME => "dark",
        id => id.strip_prefix(SYSTEM_THEME)?.strip_prefix(':')?,
    };
    Some((dark.to_string(), light_variant(dark)?))
}

pub fn system_aware(id: &str, system_dark: bool) -> String {
    match system_pair(id) {
        Some((dark, _)) if system_dark => dark,
        Some((_, light)) => light,
        None => id.to_string(),
    }
}

pub fn theme_display_name(id: &str) -> String {
    match system_pair(id) {
        Some((dark, _)) => format!("{} System", family_name(&resolve_theme(&dark).name)),
        None => resolve_theme(id).name.clone(),
    }
}

/// Whether `id` names an installed theme or a system pairing of one, so outside requests (the
/// in-game client) can't leave the launcher on a theme it would silently swap for the default
pub fn is_known(id: &str) -> bool {
    let id = system_pair(id).map_or_else(|| id.to_string(), |(dark, _)| dark);
    THEMES.with_borrow(|themes| themes.iter().any(|theme| theme.id == id))
}

pub fn resolve_theme(id: &str) -> Rc<Theme> {
    let id = match id {
        "amoled" | "grey" => "dark",
        "white" => "light",
        id => id,
    };
    THEMES.with_borrow(|themes| {
        themes
            .iter()
            .find(|theme| theme.id == id)
            .unwrap_or(&themes[0])
            .clone()
    })
}

fn unique(base: &str, sep: char, taken: impl Fn(&str) -> bool) -> String {
    (1..)
        .map(|n| match n {
            1 => base.to_string(),
            n => format!("{base}{sep}{n}"),
        })
        .find(|candidate| !taken(candidate))
        .unwrap_or_default()
}

/// Theme names end in Dark or Light; `family_name` strips that back off
pub fn variant_name(family: &str, light: bool) -> String {
    let variant = if light { "Light" } else { "Dark" };
    format!("{family} {variant}").trim().to_string()
}

/// Whether a family name is in use by any theme outside `except`
pub fn family_taken(family: &str, except: &[&str]) -> bool {
    THEMES.with_borrow(|themes| {
        themes
            .iter()
            .any(|theme| !except.contains(&theme.id.as_str()) && family_name(&theme.name) == family)
    })
}

/// The dark and light variants of the family `id` belongs to, dark first
pub fn family_variants(id: &str) -> Vec<Rc<Theme>> {
    let theme = resolve_theme(id);
    let mut family: Vec<_> = counterpart(&theme.id)
        .map(|other| resolve_theme(&other))
        .into_iter()
        .chain([theme])
        .collect();
    family.sort_by_key(|theme| theme.colors.light);
    family
}

/// Writes a theme variant to its own file; a theme without a file gets a fresh id from its name
pub async fn save_theme(mut theme: Theme) -> anyhow::Result<String> {
    let dir = oneclient_common::paths::themes_dir()?;

    if theme.is_builtin() {
        let slug: String = theme
            .name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let slug = slug.trim_matches('-');
        let base = if slug.is_empty() { "custom" } else { slug };
        theme.id = unique(base, '-', |id| {
            THEMES.with_borrow(|themes| themes.iter().any(|t| t.id == id))
        });
        theme.dir = Some(dir.clone());
    }

    let json = serde_json::to_vec_pretty(&theme)?;
    polyio::create_dir_all(&dir).await?;
    polyio::write(dir.join(format!("{}.json", theme.id)), json).await?;

    let id = theme.id.clone();
    THEMES.with_borrow_mut(
        |themes| match themes.iter_mut().find(|existing| existing.id == id) {
            Some(existing) => *existing = Rc::new(theme),
            None => themes.push(Rc::new(theme)),
        },
    );
    colors::refresh_active();
    Ok(id)
}

/// Saves `variants` as a new family under a free name based on `family`; returns the dark id
async fn add_family(variants: Vec<Theme>, family: &str) -> anyhow::Result<String> {
    let family = unique(family.trim(), ' ', |name| family_taken(name, &[]));
    let mut dark = None;
    for mut theme in variants {
        theme.name = variant_name(&family, theme.colors.light);
        theme.dir = None;
        let light = theme.colors.light;
        let id = save_theme(theme).await?;
        if !light {
            dark = Some(id);
        }
    }
    reload();
    dark.ok_or_else(|| anyhow::anyhow!("theme has no dark variant"))
}

/// Copies the family `id` belongs to into a new custom family named after `family`
pub async fn copy_family(id: &str, family: &str) -> anyhow::Result<String> {
    let variants = family_variants(id)
        .iter()
        .map(|theme| (**theme).clone())
        .collect();
    add_family(variants, family).await
}

pub async fn duplicate_theme(id: &str) -> anyhow::Result<String> {
    let family = family_name(&resolve_theme(id).name);
    copy_family(id, &format!("{family} Copy")).await
}

/// Writes the whole family (dark then light) as a JSON array
pub async fn export_theme(id: &str, path: &Path) -> anyhow::Result<()> {
    let family: Vec<Theme> = family_variants(id)
        .iter()
        .map(|theme| (**theme).clone())
        .collect();
    polyio::write(path, serde_json::to_vec_pretty(&family)?).await?;
    Ok(())
}

/// Accepts what `export_theme` writes, or a single variant from older exports
pub fn parse_theme_file(json: &[u8]) -> anyhow::Result<Vec<Theme>> {
    let variants = match serde_json::from_slice::<serde_json::Value>(json)? {
        serde_json::Value::Array(items) => items
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<Theme>, _>>()?,
        value => vec![serde_json::from_value(value)?],
    };
    anyhow::ensure!(
        matches!(variants.as_slice(), [_] | [_, _])
            && variants
                .windows(2)
                .all(|w| w[0].colors.light != w[1].colors.light),
        "a theme file holds one dark and/or one light variant"
    );
    Ok(variants)
}

/// Imports a theme file as a new family, filling in a missing variant; returns the dark id
pub async fn import_theme(path: &Path) -> anyhow::Result<String> {
    let mut variants = parse_theme_file(&polyio::read(path).await?)?;
    let family = family_name(&variants[0].name);
    let family = if family.is_empty() {
        crate::i18n::t("oneclient.settings.appearance.theme.new_name").to_string()
    } else {
        family
    };
    if let [only] = variants.as_slice() {
        let light = !only.colors.light;
        let base = THEMES.with_borrow(|themes| builtin_colors(themes.iter().map(|t| &**t), light));
        variants.push(derived_variant(only, base, |_| false));
    }
    add_family(variants, &family).await
}

/// Removes every custom file of the family `id` belongs to
pub async fn delete_theme(id: &str) -> anyhow::Result<()> {
    let dir = oneclient_common::paths::themes_dir()?;
    for theme in deletable_family_variants(id) {
        let path = dir.join(format!("{}.json", theme.id));
        // A variant derived from a built-in has no file until it is saved
        if path.exists() {
            polyio::remove_file(path).await?;
        }
    }
    reload();
    Ok(())
}

fn deletable_family_variants(id: &str) -> impl Iterator<Item = Rc<Theme>> + '_ {
    family_variants(id).into_iter().filter(move |theme| {
        !theme.is_builtin() && (theme.id == id || counterpart(&theme.id).as_deref() == Some(id))
    })
}

fn reload() {
    THEMES.set(load_themes().into_iter().map(Rc::new).collect());
    colors::refresh_active();
}

pub fn pixel_font_size_of(family: &str) -> Option<f32> {
    themes()
        .iter()
        .filter(|theme| theme.font == family)
        .find_map(|theme| theme.pixel_font_size)
}

pub fn font_families() -> Vec<String> {
    let mut families: Vec<String> = [DEFAULT_FONT, MONO_FONT, MINECRAFT_FONT]
        .into_iter()
        .map(str::to_string)
        .chain(
            themes()
                .iter()
                .flat_map(|theme| theme.font_files.keys().cloned().collect::<Vec<_>>()),
        )
        .collect();
    families.sort();
    families.dedup();
    families
}

fn parse_theme(id: &str, json: &[u8], dir: Option<&Path>) -> Option<Theme> {
    let mut theme = serde_json::from_slice::<Theme>(json)
        .inspect_err(|err| tracing::error!("Failed to load theme '{id}': {err}"))
        .ok()?;
    theme.id = id.to_string();
    theme.dir = dir.map(Path::to_path_buf);
    Some(theme)
}

fn load_themes() -> Vec<Theme> {
    let mut themes: Vec<Theme> = BUILTIN_THEMES
        .iter()
        .filter_map(|id| {
            let json = AppAssets::get_bytes(&format!("themes/{id}.json"))?;
            parse_theme(id, &json, None)
        })
        .collect();
    assert!(!themes.is_empty(), "built-in themes failed to load");

    let Ok(dir) = oneclient_common::paths::themes_dir() else {
        return themes;
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return themes;
    };

    let mut custom: Vec<Theme> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .filter_map(|path| {
            let id = path.file_stem()?.to_str()?;
            let json = std::fs::read(&path)
                .inspect_err(|err| tracing::error!("Failed to read theme '{id}': {err}"))
                .ok()?;
            parse_theme(id, &json, Some(&dir))
        })
        .collect();
    custom.sort_by(|a, b| a.name.cmp(&b.name));

    for theme in custom {
        match themes.iter_mut().find(|existing| existing.id == theme.id) {
            Some(existing) => *existing = theme,
            None => themes.push(theme),
        }
    }

    fill_missing_variants(&mut themes);
    themes
}

/// Every family has a dark and a light variant. Older custom themes are a single file, so
/// the missing side is derived in memory from the matching built-in and only written once
/// it is saved from the editor
fn fill_missing_variants(themes: &mut Vec<Theme>) {
    let mut index = 0;
    while index < themes.len() {
        let theme = &themes[index];
        // the same pairing rules the picker uses, so a theme that can't pair gets its own variant
        // instead of disappearing from the picker
        let paired = counterpart_in(themes.iter(), &theme.id).is_some();
        if !theme.is_builtin() && !paired {
            let base = builtin_colors(themes.iter(), !theme.colors.light);
            let mut derived = derived_variant(theme, base, |id| themes.iter().any(|t| t.id == id));
            let original_id = theme.id.clone();
            let legacy_id = unique(&legacy_variant_base(theme), '-', |id| {
                themes.iter().any(|theme| theme.id == id)
            });
            let family = family_name(&theme.name);
            let existing: Vec<_> = themes
                .iter()
                .filter(|other| {
                    other.is_builtin() == theme.is_builtin() && family_name(&other.name) == family
                })
                .filter_map(|theme| {
                    counterpart_in(themes.iter(), &theme.id).map(|other| (theme.id.clone(), other))
                })
                .collect();
            let mut candidate = derived.clone();
            candidate.id = legacy_id.clone();
            themes.push(candidate);
            let safe = counterpart_in(themes.iter(), &original_id).as_deref()
                == Some(legacy_id.as_str())
                && existing.iter().all(|(id, other)| {
                    counterpart_in(themes.iter(), id).as_deref() == Some(other.as_str())
                });
            themes.pop();
            if safe {
                derived.id = legacy_id;
            }
            themes.push(derived);
        }
        index += 1;
    }
}

/// The first built-in palette for the light or dark side (Polyfrost)
fn builtin_colors<'a>(mut themes: impl Iterator<Item = &'a Theme>, light: bool) -> Palette {
    themes
        .find(|theme| theme.is_builtin() && theme.colors.light == light)
        .expect("built-in themes cover both sides")
        .colors
}

/// The other variant of `theme`: its fonts and corners with the `base` colors
fn derived_variant(theme: &Theme, base: Palette, taken: impl Fn(&str) -> bool) -> Theme {
    let light = base.light;
    let suffix = if light { "light" } else { "dark" };
    Theme {
        id: unique(&format!("{}--derived-{suffix}", theme.id), '-', taken),
        name: variant_name(&family_name(&theme.name), light),
        colors: base,
        ..theme.clone()
    }
}

pub fn font() -> String {
    colors::active_theme().font.clone()
}

pub fn mono_font() -> String {
    colors::active_theme().mono_font.clone()
}

pub fn set_scale_factor(scale: f32) {
    SCALE_FACTOR.set(scale);
}

pub fn text_size(size: f32) -> f32 {
    if !colors::active_theme()
        .pixel_font_size
        .is_some_and(|step| step > 0.)
    {
        return size;
    }
    let t = ((PIXEL_BOOST_END - size) / PIXEL_BOOST_RANGE).clamp(0., 1.);
    size + PIXEL_BOOST_MAX * t * t
}

pub fn pixel_icon(path: &str) -> Option<(String, f32)> {
    if !colors::active_theme().pixel_icons {
        return None;
    }
    let pixel = format!("icons/pixel/{}", path.strip_prefix("icons/")?);
    let svg = AppAssets::get(&pixel)?;
    let view_box = std::str::from_utf8(&svg.data)
        .ok()?
        .split("viewBox=\"")
        .nth(1)?;
    let cells = view_box.split_whitespace().nth(2)?.parse().ok()?;
    Some((pixel, cells))
}

pub fn pixel_icon_size(size: f32, cells: f32) -> f32 {
    let scale = SCALE_FACTOR.get().max(1.);
    (size * scale / cells).round().max(1.) * cells / scale
}

pub fn wordmark(width: f32, height: f32, color: Color) -> Element {
    if colors::active_theme().pixel_icons {
        return label()
            .text("ONECLIENT")
            .font_family(font())
            .font_weight(FontWeight::BOLD)
            .font_size(text_size(height * 0.83))
            .color(color)
            .into_element();
    }
    static LOGO: OnceLock<Bytes> = OnceLock::new();
    let bytes = LOGO.get_or_init(|| AppAssets::get_bytes("logo.svg").unwrap_or_default());
    SvgViewer::new(("logo.svg", bytes.clone()))
        .show_loader(false)
        .width(Size::px(width))
        .height(Size::px(height))
        .color(color)
        .into_element()
}

pub fn rounded_px(radius: f32) -> f32 {
    radius * colors::active_theme().radius_scale
}

pub fn rounded(radius: f32) -> CornerRadius {
    CornerRadius::new_all(rounded_px(radius))
}

pub fn load_fonts() -> Vec<(Cow<'static, str>, Bytes)> {
    const FONTS: [(&str, &str); 13] = [
        (DEFAULT_FONT, "fonts/Poppins/Poppins-Bold.ttf"),
        (DEFAULT_FONT, "fonts/Poppins/Poppins-BoldItalic.ttf"),
        (DEFAULT_FONT, "fonts/Poppins/Poppins-SemiBold.ttf"),
        (DEFAULT_FONT, "fonts/Poppins/Poppins-SemiBoldItalic.ttf"),
        (DEFAULT_FONT, "fonts/Poppins/Poppins-Medium.ttf"),
        (DEFAULT_FONT, "fonts/Poppins/Poppins-MediumItalic.ttf"),
        (DEFAULT_FONT, "fonts/Poppins/Poppins-Regular.ttf"),
        (DEFAULT_FONT, "fonts/Poppins/Poppins-Italic.ttf"),
        (DEFAULT_FONT, "fonts/Poppins/Poppins-Light.ttf"),
        (DEFAULT_FONT, "fonts/Poppins/Poppins-LightItalic.ttf"),
        (MONO_FONT, "fonts/JetBrainsMono/JetBrainsMonoVariable.ttf"),
        (MINECRAFT_FONT, "fonts/Minecraft/Minecraft-Regular.otf"),
        (MINECRAFT_FONT, "fonts/Minecraft/Minecraft-Bold.otf"),
    ];

    let mut fonts: Vec<(Cow<'static, str>, Bytes)> = FONTS
        .iter()
        .filter_map(|&(family, file)| {
            let bytes = AppAssets::get_bytes(file).or_else(|| {
                tracing::error!("Failed to load embedded font '{file}'");
                None
            })?;

            Some((Cow::Borrowed(family), bytes))
        })
        .collect();

    for theme in themes() {
        for (family, files) in &theme.font_files {
            for file in files {
                let Some(path) = theme.dir.as_deref().map(|dir| dir.join(file)) else {
                    continue;
                };
                match std::fs::read(&path) {
                    Ok(bytes) => fonts.push((Cow::Owned(family.clone()), Bytes::from(bytes))),
                    Err(err) => {
                        tracing::error!("Failed to load theme font '{}': {err}", path.display())
                    }
                }
            }
        }
    }

    fonts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn builtin(id: &str) -> Theme {
        let json = AppAssets::get_bytes(&format!("themes/{id}.json")).unwrap();
        parse_theme(id, &json, None).unwrap()
    }

    fn custom(id: &str, name: &str, base: &str) -> Theme {
        Theme {
            id: id.into(),
            name: name.into(),
            radius_scale: 0.5,
            dir: Some(PathBuf::from("themes")),
            ..builtin(base)
        }
    }

    #[test]
    fn a_copied_theme_with_a_taken_name_still_gets_a_pair() {
        // Two hand-copied single files share the name "Ocean": neither can pair by name, so each
        // gets its own derived variant and pairs with it by file name instead of vanishing
        let mut themes = vec![
            builtin("dark"),
            builtin("light"),
            custom("ocean", "Ocean", "dark"),
            custom("ocean-2", "Ocean", "dark"),
        ];
        fill_missing_variants(&mut themes);
        let ids: Vec<_> = themes[4..].iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, ["ocean-light", "ocean-2-light"]);
        assert_eq!(
            counterpart_in(themes.iter(), "ocean").as_deref(),
            Some("ocean-light")
        );
        assert_eq!(
            counterpart_in(themes.iter(), "ocean-2").as_deref(),
            Some("ocean-2-light")
        );
        assert_eq!(
            counterpart_in(themes.iter(), "ocean-2-light").as_deref(),
            Some("ocean-2")
        );
    }

    #[test]
    fn colliding_originals_keep_distinct_reciprocal_pairs_after_reload() {
        let originals = [
            custom("ocean", "Ocean Dark", "dark"),
            custom("ocean-dark", "Ocean Dark", "dark"),
            custom("ocean-light", "Amber Light", "light"),
        ];
        let mut themes = vec![builtin("dark"), builtin("light")];
        themes.extend(originals.clone());
        fill_missing_variants(&mut themes);
        assert_eq!(themes.len(), 8);
        let mut partners = std::collections::HashSet::new();
        for original in &originals {
            let partner = counterpart_in(themes.iter(), &original.id).unwrap();
            assert!(partners.insert(partner.clone()));
            assert_eq!(
                counterpart_in(themes.iter(), &partner).as_deref(),
                Some(original.id.as_str())
            );
        }
        // Saving then loading variants restores their ids and names, not any in-memory links.
        let mut reloaded: Vec<_> = themes
            .iter()
            .map(|theme| {
                parse_theme(
                    &theme.id,
                    &serde_json::to_vec(theme).unwrap(),
                    theme.dir.as_deref(),
                )
                .unwrap()
            })
            .collect();
        fill_missing_variants(&mut reloaded);
        assert_eq!(reloaded.len(), themes.len());
        for original in &originals {
            let partner = counterpart_in(reloaded.iter(), &original.id).unwrap();
            assert_eq!(
                counterpart_in(reloaded.iter(), &partner).as_deref(),
                Some(original.id.as_str())
            );
        }
    }

    #[test]
    fn a_legacy_numbered_variant_keeps_its_saved_id() {
        let mut themes = vec![
            builtin("dark"),
            builtin("light"),
            custom("ocean-light", "Amber Light", "light"),
            custom("ocean", "Ocean", "dark"),
            custom("ocean-dark", "Ocean Dark", "dark"),
        ];
        fill_missing_variants(&mut themes);
        assert_eq!(
            counterpart_in(themes.iter(), "ocean").as_deref(),
            Some("ocean-light-2")
        );
        assert_eq!(
            counterpart_in(themes.iter(), "ocean-light-2").as_deref(),
            Some("ocean")
        );
    }

    #[test]
    fn single_variant_custom_theme_loads_as_a_family() {
        let mut themes = vec![
            builtin("dark"),
            builtin("light"),
            custom("ocean", "Ocean", "dark"),
            custom("sand-light", "Sand Light", "light"),
        ];
        fill_missing_variants(&mut themes);

        let derived: Vec<_> = themes[4..]
            .iter()
            .map(|t| (t.id.as_str(), t.name.as_str()))
            .collect();
        assert_eq!(
            derived,
            [("ocean-light", "Ocean Light"), ("sand-dark", "Sand Dark")]
        );
        // Colors come from the built-in side, everything else from the original file
        assert!(themes[4].colors == builtin("light").colors && themes[4].radius_scale == 0.5);
        assert!(themes[5].colors == builtin("dark").colors && !themes[5].is_builtin());

        // A complete family gets nothing new
        fill_missing_variants(&mut themes);
        assert_eq!(themes.len(), 6);
    }

    #[test]
    fn modes_resolve_for_a_custom_family() {
        THEMES.with_borrow_mut(|themes| {
            themes.push(Rc::new(custom("test-reef-dark", "Test Reef Dark", "dark")));
            themes.push(Rc::new(custom(
                "test-reef-light",
                "Test Reef Light",
                "light",
            )));
        });
        let system = system_theme_id("test-reef-dark");
        assert_eq!(system_aware(&system, true), "test-reef-dark");
        assert_eq!(system_aware(&system, false), "test-reef-light");
        assert_eq!(
            counterpart("test-reef-light").as_deref(),
            Some("test-reef-dark")
        );
        let family: Vec<_> = family_variants("test-reef-light")
            .iter()
            .map(|t| t.id.clone())
            .collect();
        assert_eq!(family, ["test-reef-dark", "test-reef-light"]);
        assert!(
            family_taken("Test Reef", &[])
                && !family_taken("Test Reef", &["test-reef-dark", "test-reef-light"])
        );
    }

    #[test]
    fn theme_files_must_hold_one_dark_and_or_one_light_variant() {
        let dark = serde_json::to_value(builtin("dark")).unwrap();
        let light = serde_json::to_value(builtin("light")).unwrap();
        let file = |value: serde_json::Value| serde_json::to_vec(&value).unwrap();

        assert_eq!(parse_theme_file(&file(dark.clone())).unwrap().len(), 1);
        assert_eq!(
            parse_theme_file(&file(serde_json::json!([dark, light])))
                .unwrap()
                .len(),
            2
        );
        assert!(parse_theme_file(b"not json").is_err());
        assert!(parse_theme_file(b"{\"name\": \"Broken\"}").is_err());
        assert!(parse_theme_file(b"[]").is_err());
        assert!(parse_theme_file(&file(serde_json::json!([dark, dark]))).is_err());
    }
    #[test]
    fn a_custom_family_named_like_a_built_in_pairs_with_its_own_variant() {
        let mut themes = vec![builtin("dark"), builtin("light")];
        themes.push(custom("polyfrost-dark", "Polyfrost Dark", "dark"));
        themes.push(custom("polyfrost-light", "Polyfrost Light", "light"));
        let pair = |id| counterpart_in(themes.iter(), id);
        assert_eq!(pair("polyfrost-dark").as_deref(), Some("polyfrost-light"));
        assert_eq!(pair("polyfrost-light").as_deref(), Some("polyfrost-dark"));
        assert_eq!(pair("dark").as_deref(), Some("light"));
        assert_eq!(pair("light").as_deref(), Some("dark"));

        // An id without the usual suffix still pairs by name, never across built-in and custom
        let mut themes = vec![builtin("dark"), builtin("light")];
        themes.push(custom("polyfrost", "Polyfrost Dark", "dark"));
        themes.push(custom("polyfrost-2", "Polyfrost Light", "light"));
        let pair = |id| counterpart_in(themes.iter(), id);
        assert_eq!(pair("polyfrost").as_deref(), Some("polyfrost-2"));
        assert_eq!(pair("dark").as_deref(), Some("light"));
    }

    #[test]
    fn matching_file_names_never_pair_two_families() {
        // reef-dark.json holds family Reef, reef-light.json holds family Amber
        THEMES.with_borrow_mut(|themes| {
            themes.push(Rc::new(custom("test-cove-dark", "Reef Dark", "dark")));
            themes.push(Rc::new(custom("test-cove-light", "Amber Light", "light")));
        });
        assert_eq!(counterpart("test-cove-dark"), None);
        assert_eq!(counterpart("test-cove-light"), None);
        // So deleting Reef removes only Reef's own file
        let doomed: Vec<_> = deletable_family_variants("test-cove-dark")
            .map(|theme| theme.id.clone())
            .collect();
        assert_eq!(doomed, ["test-cove-dark"]);
    }

    #[test]
    fn a_filename_pair_is_reserved_before_matching_orphans_by_name() {
        THEMES.with_borrow_mut(|themes| {
            themes.extend(
                [
                    custom("test-a-dark", "Test Lagoon Dark", "dark"),
                    custom("test-a-light", "Test Amber Light", "light"),
                    custom("test-b-dark", "Test Lagoon Dark", "dark"),
                    custom("test-b-light", "Test Lagoon Light", "light"),
                ]
                .map(Rc::new),
            );
        });
        assert_eq!(counterpart("test-a-dark"), None);
        assert_eq!(counterpart("test-a-light"), None);
        assert_eq!(counterpart("test-b-dark").as_deref(), Some("test-b-light"));
        assert_eq!(counterpart("test-b-light").as_deref(), Some("test-b-dark"));
        let doomed: Vec<_> = deletable_family_variants("test-a-dark")
            .map(|theme| theme.id.clone())
            .collect();
        assert_eq!(doomed, ["test-a-dark"]);
    }

    #[test]
    fn name_fallback_pairs_only_a_single_remaining_dark_and_light() {
        let mut themes = vec![
            custom("one-dark", "Reef Dark", "dark"),
            custom("one-light", "Reef Light", "light"),
            custom("reef-night", "Reef Dark", "dark"),
            custom("reef-day", "Reef Light", "light"),
        ];
        assert_eq!(
            counterpart_in(themes.iter(), "reef-night").as_deref(),
            Some("reef-day")
        );
        assert_eq!(
            counterpart_in(themes.iter(), "reef-day").as_deref(),
            Some("reef-night")
        );
        themes.push(custom("other-night", "Reef Dark", "dark"));
        for id in ["reef-night", "reef-day", "other-night"] {
            assert_eq!(counterpart_in(themes.iter(), id), None);
        }
    }

    #[test]
    fn built_in_styles_keep_their_palette_and_system_pair() {
        for (dark, light, family, glass) in [
            ("dark", "light", "Polyfrost", false),
            ("polyglass-dark", "polyglass-light", "PolyGlass", true),
            ("minecraft-dark", "minecraft-light", "Minecraft", false),
        ] {
            let system = system_theme_id(dark);
            assert!(is_known(&system));
            assert_eq!(system_aware(&system, true), dark);
            assert_eq!(system_aware(&system, false), light);
            for id in [dark, light] {
                let theme = resolve_theme(id);
                assert_eq!(family_name(&theme.name), family);
                assert_eq!(theme.liquid_glass, glass);
            }
        }
        assert_eq!(system_aware("system", false), "light");
        assert_eq!(resolve_theme("amoled").id, "dark");
    }
}
