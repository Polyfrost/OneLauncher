use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use bytes::Bytes;
use oneclient_polyplus::api;
use oneclient_polyplus::colors::Palette as Colors;
use plusrenderer::asset::{self, CosmeticAsset};
use plusrenderer::container::{CAPABILITIES, ENGINE_CAPABILITIES, MANIFEST, Source};
use plusrenderer::issues::{Issue, Mode};
use plusrenderer::nameplate;
use plusrenderer::nameplate::NameplateAsset;
use plusrenderer::nameplate::geom::BlockInput;
use plusrenderer::nameplate::raster::{RasterOptions, raster};
use plusrenderer::palette::{Palette, base_tone, custom_tones};
use plusrenderer::texture::resolve_texture;
use plusrenderer::{bundle, container};

/// About how wide an eight letter name is
const NAMEPLATE_NAME_WIDTH: i32 = 48;
const NAMEPLATE_SCALE: u8 = 4;

/// Straight-alpha RGBA
#[derive(Clone, Debug, PartialEq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Bytes,
}

impl Pixels {
    fn png(self) -> Option<Bytes> {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_raw(self.width, self.height, self.rgba.into())?
            .write_to(&mut png, image::ImageFormat::Png)
            .ok()?;
        Some(png.into_inner().into())
    }
}

/// A bundle with a `manifest.json`, which only plusrenderer's engine can read
#[derive(Debug)]
pub enum EngineAsset {
    Cosmetic {
        asset: Arc<CosmeticAsset>,
        colorway: Option<usize>,
        effect_textures: Vec<Pixels>,
    },
    Nameplate {
        asset: Arc<NameplateAsset>,
        variant: u16,
    },
}

pub struct NameplateImage {
    pub image: Pixels,
    /// Nameplate pixels per image pixel, and where the image starts from the name's top center
    pub pixel: f32,
    pub origin: (f32, f32),
}

/// A palette slot players may recolor
#[derive(Clone, Debug, PartialEq)]
pub struct ColorSlot {
    pub id: String,
    pub name: String,
    /// Its color in this variant
    pub rgb: u32,
}

impl EngineAsset {
    fn palette(&self) -> (&Palette, Option<usize>) {
        match self {
            Self::Cosmetic {
                asset, colorway, ..
            } => (&asset.palette, *colorway),
            Self::Nameplate { asset, variant } => {
                let variant = asset.variants.get(usize::from(*variant));
                let colorway = variant.and_then(|variant| variant.colorway);
                (&asset.palette, colorway.map(usize::from))
            }
        }
    }

    pub fn color_slots(&self) -> Vec<ColorSlot> {
        let (palette, colorway) = self.palette();
        let slots = palette.slots.iter().enumerate();
        slots
            .filter(|(_, slot)| slot.customizable)
            .filter_map(|(index, slot)| {
                let tones = palette.tones(index, colorway);
                Some(ColorSlot {
                    id: slot.id.clone(),
                    name: slot.name.clone(),
                    rgb: tones.get(base_tone(tones.len()))? & 0x00ff_ffff,
                })
            })
            .collect()
    }

    /// `colors` by slot index, as the engine takes them
    pub fn custom(&self, colors: &Colors) -> Vec<(u8, u32)> {
        let (palette, _) = self.palette();
        colors
            .iter()
            .filter_map(|(id, rgb)| {
                Some((
                    u8::try_from(palette.slot(id)?).ok()?,
                    *rgb as u32 & 0x00ff_ffff,
                ))
            })
            .collect()
    }

    pub fn texture(&self, colors: &Colors) -> Option<Pixels> {
        let Self::Cosmetic {
            asset, colorway, ..
        } = self
        else {
            return None;
        };
        let texture = asset.textures.first()?;
        let authored = asset.palette.resolve(None);
        let tones = custom_tones(&asset.palette, *colorway, &self.custom(colors));
        Some(Pixels {
            width: texture.width,
            height: texture.height,
            rgba: resolve_texture(texture, &authored, &tones).into(),
        })
    }

    // ponytail: a still of the first frame around an empty name. Raster each frame to animate it.
    pub fn nameplate(&self, colors: &Colors) -> Option<NameplateImage> {
        let Self::Nameplate { asset, variant } = self else {
            return None;
        };
        let block = BlockInput {
            line_widths: [NAMEPLATE_NAME_WIDTH, 0, 0],
            line_count: 1,
            name_width: NAMEPLATE_NAME_WIDTH,
            ..BlockInput::default()
        };
        let options = RasterOptions {
            variant: *variant,
            block,
            scale: NAMEPLATE_SCALE,
            custom: self.custom(colors),
            ..RasterOptions::default()
        };
        let drawn = raster(asset, &options)?;
        Some(NameplateImage {
            pixel: 1. / f32::from(NAMEPLATE_SCALE),
            origin: (
                (drawn.origin.0 - NAMEPLATE_NAME_WIDTH / 2) as f32,
                drawn.origin.1 as f32,
            ),
            image: Pixels {
                width: drawn.image.width,
                height: drawn.image.height,
                rgba: drawn.image.rgba.into(),
            },
        })
    }

    pub fn effect_texture(&self, path: &str) -> Option<&Pixels> {
        let Self::Cosmetic {
            asset,
            effect_textures,
            ..
        } = self
        else {
            return None;
        };
        let textures = &asset.media.textures;
        effect_textures.get(textures.iter().position(|texture| texture.name == path)?)
    }
}

#[derive(Clone, Debug, Default)]
pub struct CosmeticBundle {
    pub geometry: Option<Bytes>,
    pub animation: Option<Bytes>,
    pub controllers: Vec<(String, Bytes)>,
    pub texture: Option<Bytes>,
    pub glow: Option<Bytes>,
    pub sheet: Option<Bytes>,
    pub pet: Option<Bytes>,
    pub engine: Option<Arc<EngineAsset>>,
    /// The player's own colors, which only engine bundles take
    pub colors: Colors,
}

impl PartialEq for CosmeticBundle {
    fn eq(&self, other: &Self) -> bool {
        let engines = match (&self.engine, &other.engine) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        engines
            && self.colors == other.colors
            && self.geometry == other.geometry
            && self.animation == other.animation
            && self.controllers == other.controllers
            && self.texture == other.texture
            && self.glow == other.glow
            && self.sheet == other.sheet
            && self.pet == other.pet
    }
}

impl CosmeticBundle {
    /// The variant's look as a PNG, in its own colors
    pub fn swatch(&self) -> Option<Bytes> {
        let Some(engine) = &self.engine else {
            return self.texture.clone();
        };
        let plain = Colors::new();
        engine
            .texture(&plain)
            .or_else(|| Some(engine.nameplate(&plain)?.image))?
            .png()
    }

    pub fn cape(&self) -> Option<Bytes> {
        let engine = self.engine.as_deref();
        let recolored = engine.and_then(|engine| engine.texture(&self.colors)?.png());
        self.sheet
            .clone()
            .or(recolored)
            .or_else(|| self.texture.clone())
    }

    pub fn read(files: Vec<(String, Bytes)>, variant: Option<&str>) -> Result<Self, String> {
        let mut names: Vec<&str> = files
            .iter()
            .map(|(name, _)| name.as_str())
            .filter(|name| !name.to_ascii_lowercase().ends_with(".idx.png"))
            .collect();
        let cape = bundle::parts(&names).geometry.is_none();
        let has_base = names.iter().any(|name| {
            name.to_ascii_lowercase().ends_with(".png") && api::cape_glow_stem(name).is_none()
        });
        if cape && has_base {
            names.retain(|name| api::cape_glow_stem(name).is_none());
        }
        let parts = bundle::parts(&names);
        let file = |name: &str| {
            files
                .iter()
                .find(|(other, _)| other == name)
                .map(|(_, data)| data.clone())
        };
        let pick = |index: Option<usize>| index.and_then(|index| file(names[index]));
        let texture = variant_texture(&names, variant)
            .or_else(|| cape.then(|| api::cape_base(&names)).flatten())
            .or_else(|| parts.texture.map(|index| names[index]));
        let mut bundle = Self {
            texture: texture.and_then(&file),
            sheet: pick(parts.sheet),
            ..Self::default()
        };

        if let Some(manifest) = file(MANIFEST) {
            bundle.engine = Some(Arc::new(load_engine(&files, &manifest, variant)?));
            return Ok(bundle);
        }
        let all: Vec<&str> = files
            .iter()
            .map(|(name, _)| name.as_str())
            .filter(|name| {
                let file = name.rsplit('/').next().unwrap_or(name);
                !name.contains("__MACOSX") && !file.starts_with("._")
            })
            .collect();
        bundle.glow = texture
            .filter(|_| cape)
            .and_then(|texture| api::cape_glow(&all, texture))
            .and_then(&file);
        bundle.geometry = pick(parts.geometry);
        bundle.animation = pick(parts.animation);
        bundle.pet = file("pet.json");
        bundle.controllers = parts
            .controllers
            .iter()
            .filter_map(|&index| Some((names[index].to_string(), file(names[index])?)))
            .collect();
        Ok(bundle)
    }
}

/// Bundles without a manifest name a variant's texture `*_<variant>.png`
fn variant_texture<'a>(names: &[&'a str], variant: Option<&str>) -> Option<&'a str> {
    let suffix = format!("_{}.png", variant?.to_ascii_lowercase());
    names
        .iter()
        .copied()
        .filter(|name| !name.contains("__MACOSX") && name.to_ascii_lowercase().ends_with(&suffix))
        .min()
}

fn load_engine(
    files: &[(String, Bytes)],
    manifest: &[u8],
    variant: Option<&str>,
) -> Result<EngineAsset, String> {
    let files: Vec<(String, Vec<u8>)> = files
        .iter()
        .map(|(name, data)| (name.clone(), data.to_vec()))
        .collect();
    let manifest: serde_json::Value =
        serde_json::from_slice(manifest).map_err(|err| err.to_string())?;
    if manifest["kind"] == container::Kind::Nameplate.as_str() {
        return load_nameplate(&files, variant);
    }

    let mut hasher = DefaultHasher::new();
    files.hash(&mut hasher);
    let capabilities: Vec<&str> = CAPABILITIES
        .iter()
        .chain(ENGINE_CAPABILITIES)
        .copied()
        .collect();
    let options = asset::LoadOptions {
        mode: Mode::Client,
        identity: hasher.finish(),
        capabilities: &capabilities,
    };
    let asset = match asset::load(Source::Files(&files), &options) {
        asset::Loaded::Asset { asset, .. } => asset,
        asset::Loaded::Draft { issues, .. } | asset::Loaded::Invalid(issues) => {
            return Err(describe(&issues));
        }
        asset::Loaded::Skipped(skip) => return Err(format!("unsupported bundle: {skip:?}")),
        asset::Loaded::Legacy(_) => return Err("the bundle has no manifest".into()),
    };

    let colorway = variant.and_then(|key| {
        let palette = match &manifest["variants"][key] {
            serde_json::Value::Null => Some(key),
            declared => declared["palette"].as_str(),
        };
        asset.palette.colorway(palette?)
    });
    let effect_textures = asset
        .media
        .textures
        .iter()
        .map(|texture| Pixels {
            width: texture.width,
            height: texture.height,
            rgba: texture.rgba.clone().into(),
        })
        .collect();
    Ok(EngineAsset::Cosmetic {
        asset,
        colorway,
        effect_textures,
    })
}

fn load_nameplate(
    files: &[(String, Vec<u8>)],
    variant: Option<&str>,
) -> Result<EngineAsset, String> {
    let options = nameplate::LoadOptions::default();
    let asset = match nameplate::load(Source::Files(files), &options) {
        nameplate::Loaded::Asset { asset, .. } => asset,
        nameplate::Loaded::Draft { issues, .. } | nameplate::Loaded::Invalid(issues) => {
            return Err(describe(&issues));
        }
        nameplate::Loaded::Skipped(skip) => return Err(format!("unsupported bundle: {skip:?}")),
    };
    let variant = variant
        .and_then(|key| asset.variants.iter().position(|v| v.key == key))
        .unwrap_or(0);
    Ok(EngineAsset::Nameplate {
        asset,
        variant: variant as u16,
    })
}

fn describe(issues: &[Issue]) -> String {
    let issues: Vec<String> = issues
        .iter()
        .map(|issue| format!("{} at {}", issue.code.as_str(), issue.path))
        .collect();
    format!("invalid bundle: {}", issues.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(shade: u8) -> Bytes {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(1, 1, image::Rgba([shade, shade, shade, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        png.into_inner().into()
    }

    fn file(name: &str, data: impl Into<Bytes>) -> (String, Bytes) {
        (name.to_string(), data.into())
    }

    #[test]
    fn variants_recolor_engine_textures() {
        let files = || {
            vec![
                file(
                    "manifest.json",
                    r#"{"format":1,"kind":"item","id":"hat","requires":["palettes","custom_colors"],
                    "geometry":"hat","textures":[{"id":"hat","palette":true}],"palettes":true,
                    "attach":{"rig":"player","bone":"head"}}"#,
                ),
                file(
                    "models/hat.geo.json",
                    r#"{"format_version":"1.12.0","minecraft:geometry":[{
                    "description":{"identifier":"geometry.hat","texture_width":1,"texture_height":1},
                    "bones":[{"name":"hat","pivot":[0,24,0],"cubes":[{"origin":[0,32,0],"size":[1,1,1],"uv":[0,0]}]}]}]}"#,
                ),
                file(
                    "palettes.json",
                    r##"{"slots":[{"id":"felt","name":"Felt","ramp":["#ff101010","#ff808080"],"customizable":true}],
                    "colorways":{"storm":{"felt":["#ff0000ff","#ff0000ff"]}}}"##,
                ),
                file("textures/hat.png", png(0x10)),
                file("textures/hat.idx.png", png(1)),
            ]
        };
        let rgba = |variant, colors: &[(&str, i32)]| match CosmeticBundle::read(files(), variant)
            .unwrap()
            .engine
            .as_deref()
        {
            Some(engine) => {
                let colors = colors
                    .iter()
                    .map(|(id, rgb)| (id.to_string(), *rgb))
                    .collect();
                engine.texture(&colors).unwrap().rgba.to_vec()
            }
            None => panic!("no engine asset"),
        };
        assert_eq!(rgba(None, &[]), [0x10, 0x10, 0x10, 255]);
        assert_eq!(rgba(Some("storm"), &[]), [0, 0, 255, 255]);
        assert_eq!(rgba(None, &[("felt", 0xff_0000)]), [255, 0, 0, 255]);
        assert_eq!(rgba(None, &[("other", 0xff_0000)]), [0x10, 0x10, 0x10, 255]);

        let engine = CosmeticBundle::read(files(), Some("storm"))
            .unwrap()
            .engine
            .unwrap();
        let slot = ColorSlot {
            id: "felt".into(),
            name: "Felt".into(),
            rgb: 0x00_00ff,
        };
        assert_eq!(engine.color_slots(), [slot]);
    }

    #[test]
    fn legacy_variants_pick_their_texture() {
        let read = |variant| {
            let files = vec![
                file("cat_black.png", "black"),
                file("cat_tabby.png", "tabby"),
            ];
            CosmeticBundle::read(files, variant)
                .unwrap()
                .texture
                .unwrap()
        };
        assert_eq!(read(Some("tabby")), "tabby");
        assert_eq!(read(None), "black");
        assert_eq!(read(Some("gone")), "black");
    }

    #[test]
    fn capes_keep_their_glow_apart() {
        let files = vec![file("cape.png", "cape"), file("cape_glow.png", "glow")];
        let bundle = CosmeticBundle::read(files, None).unwrap();
        assert_eq!(bundle.texture.unwrap(), "cape");
        assert_eq!(bundle.glow.unwrap(), "glow");

        let files = vec![file("a_glow.png", "glow"), file("b.png", "cape")];
        let bundle = CosmeticBundle::read(files, None).unwrap();
        assert_eq!(bundle.texture.unwrap(), "cape");
        assert_eq!(bundle.glow.unwrap(), "glow");

        let files = vec![
            file("cape.png", "cape"),
            file("cape_glow.png", "glow"),
            file("textures/icon.png", "icon"),
            file("__MACOSX/._cape.geo.json", "resource fork"),
        ];
        let bundle = CosmeticBundle::read(files, None).unwrap();
        assert_eq!(bundle.texture.unwrap(), "cape");
        assert_eq!(bundle.glow.unwrap(), "glow");
    }

    #[test]
    fn a_lone_glow_texture_stays_the_texture() {
        let bundle = CosmeticBundle::read(vec![file("halo_glow.png", "halo")], None).unwrap();
        assert_eq!(bundle.texture.unwrap(), "halo");
        assert!(bundle.glow.is_none());
    }

    #[test]
    fn other_cosmetics_keep_a_glow_named_texture() {
        let files = vec![
            file("hat.geo.json", "{}"),
            file("icon.png", "icon"),
            file("textures/hat_glow.png", "hat"),
        ];
        let bundle = CosmeticBundle::read(files, None).unwrap();
        assert_eq!(bundle.texture.unwrap(), "hat");
        assert!(bundle.glow.is_none());
    }

    #[test]
    fn variant_swatches_include_the_glow() {
        let png = |pixel: [u8; 4]| {
            let mut png = std::io::Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(64, 32, image::Rgba(pixel))
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            Bytes::from(png.into_inner())
        };
        let files = vec![
            file("cape_blue.png", png([0, 0, 0, 0])),
            file("cape_red.png", png([0, 0, 0, 0])),
            file("cape_red_glow.png", png([200, 20, 20, 255])),
            file("__MACOSX/._cape_red_glow.png", "resource fork"),
        ];
        let bundle = CosmeticBundle::read(files, Some("red")).unwrap();
        let texture = bundle.swatch().unwrap();

        let swatch = api::build_swatch(&texture, bundle.glow.as_deref(), true).unwrap();
        let api::SwatchArt::Picture(front) = swatch else {
            panic!("expected a picture");
        };
        let front = image::load_from_memory(&front).unwrap().to_rgba8();
        assert_eq!(front.get_pixel(0, 0).0, [200, 20, 20, 255]);
    }

    #[test]
    fn a_broken_manifest_is_an_error() {
        let files = vec![file("manifest.json", "{"), file("hat.geo.json", "{}")];
        assert!(CosmeticBundle::read(files, None).is_err());
    }
}
