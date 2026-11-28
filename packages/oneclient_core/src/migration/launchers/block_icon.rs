//! The Minecraft Launcher names a block for each installation's icon
//! (`Grass`, `Furnace`) or carries a picture of the player's own. The block
//! is drawn here the way the launcher shows it, from the textures of the
//! game installed beside it, so no art has to be shipped

use std::path::{Path, PathBuf};

use base64::Engine;
use image::{Rgba, RgbaImage};
use sha2::{Digest, Sha256};

const TEXTURES: &str = "assets/minecraft/textures/block/";
/// The picture's edge, and half the block's width in it
const EDGE: u32 = 144;
const HALF: f32 = 62.;
/// How many game versions are looked through for textures
const JARS_TRIED: usize = 6;
/// A player's own icon larger than this is not read
const MAX_CUSTOM_BYTES: usize = 4 * 1024 * 1024;
/// The launcher's grass, and how it lights a block's top, left and right
const GRASS: [f32; 3] = [0.76, 1.14, 0.55];
const LIGHT: [f32; 3] = [1.39, 1.0, 0.42];

/// The icon `key` names, as a picture in OneClient's caches; `None` when it
/// can't be drawn here
pub(super) async fn icon(root: &Path, key: &str, cache: &Path) -> Option<PathBuf> {
    if key.starts_with("data:") {
        return custom(key, cache).await;
    }
    let faces = faces(key)?;
    // `faces` only answers for plain names, so this is a safe file name
    let out = cache.join(format!("{}.png", key.to_ascii_lowercase()));
    if out.is_file() {
        return Some(out);
    }
    for jar in jars(root) {
        let Some([top, left, right]) = textures(&jar, &faces).await else {
            continue;
        };
        let png = tokio::task::spawn_blocking(move || draw(&top, &left, &right))
            .await
            .ok()
            .flatten()?;
        super::art::keep(&out, png).await?;
        return Some(out);
    }
    None
}

/// `data:image/png;base64,...`
async fn custom(uri: &str, cache: &Path) -> Option<PathBuf> {
    let data = uri.split_once(";base64,")?.1;
    if data.len() > MAX_CUSTOM_BYTES {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    image::guess_format(&bytes).ok()?;
    let name: String = Sha256::digest(&bytes)
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect();
    let out = cache.join(format!("own-{name}.png"));
    if !out.is_file() {
        super::art::keep(&out, bytes).await?;
    }
    Some(out)
}

/// The game jars in `versions`, newest first
fn jars(root: &Path) -> Vec<PathBuf> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(root.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let jar = entry.path().join(format!("{name}.jar"));
            let modified = std::fs::metadata(&jar).ok()?.modified().ok()?;
            Some((modified, jar))
        })
        .collect();
    found.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    found
        .into_iter()
        .take(JARS_TRIED)
        .map(|(_, jar)| jar)
        .collect()
}

/// A face's texture, and one laid over it in the grass's colour
#[derive(Debug, Clone, PartialEq, Eq)]
struct Face {
    texture: String,
    tinted: bool,
    overlay: Option<&'static str>,
}

impl Face {
    fn plain(texture: &str) -> Self {
        Self {
            texture: texture.to_string(),
            tinted: false,
            overlay: None,
        }
    }
}

/// Top, left and right of the block an icon names
fn faces(key: &str) -> Option<[Face; 3]> {
    let name = key.to_ascii_lowercase();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let sides = |top: &str, left: &str, right: &str| {
        Some([Face::plain(top), Face::plain(left), Face::plain(right)])
    };
    match name.as_str() {
        "grass" => {
            let side = Face {
                overlay: Some("grass_block_side_overlay"),
                ..Face::plain("grass_block_side")
            };
            let top = Face {
                tinted: true,
                ..Face::plain("grass_block_top")
            };
            Some([top, side.clone(), side])
        }
        "dirt_snow" => sides("snow", "grass_block_snow", "grass_block_snow"),
        "dirt_podzol" => sides("podzol_top", "podzol_side", "podzol_side"),
        "mycelium" => sides("mycelium_top", "mycelium_side", "mycelium_side"),
        "farmland" => sides("farmland_moist", "dirt", "dirt"),
        "crafting_table" => sides(
            "crafting_table_top",
            "crafting_table_front",
            "crafting_table_side",
        ),
        "furnace" => sides("furnace_top", "furnace_front", "furnace_side"),
        "furnace_on" => sides("furnace_top", "furnace_front_on", "furnace_side"),
        "bookshelf" => sides("oak_planks", "bookshelf", "bookshelf"),
        "tnt" => sides("tnt_top", "tnt_side", "tnt_side"),
        "carved_pumpkin" => sides("pumpkin_top", "carved_pumpkin", "pumpkin_side"),
        "sandstone" => sides("sandstone_top", "sandstone", "sandstone"),
        "red_sandstone" => sides("red_sandstone_top", "red_sandstone", "red_sandstone"),
        "brick" => sides("bricks", "bricks", "bricks"),
        "nether_brick" => sides("nether_bricks", "nether_bricks", "nether_bricks"),
        "hardened_clay" => sides("terracotta", "terracotta", "terracotta"),
        "ice_packed" => sides("packed_ice", "packed_ice", "packed_ice"),
        "quartz_ore" => sides(
            "nether_quartz_ore",
            "nether_quartz_ore",
            "nether_quartz_ore",
        ),
        "stone_andesite" => sides("andesite", "andesite", "andesite"),
        "stone_diorite" => sides("diorite", "diorite", "diorite"),
        "stone_granite" => sides("granite", "granite", "granite"),
        // Not whole blocks, or tinted ones: the launcher's own logo stands in
        "cake" | "chest" | "creeper_head" | "skeleton_skull" | "lectern_book"
        | "enchanting_table" | "water" | "glass" => None,
        _ if name.starts_with("leaves_") => None,
        _ => {
            // `Log_Oak`, `Planks_Oak`, `Wool_Red`: the kind goes last now
            for kind in ["planks", "wool", "glazed_terracotta"] {
                if let Some(of) = name.strip_prefix(&format!("{kind}_")) {
                    let texture = format!("{}_{kind}", wood_or_colour(of));
                    return sides(&texture, &texture, &texture);
                }
            }
            if let Some(of) = name.strip_prefix("log_") {
                let side = format!("{}_log", wood_or_colour(of));
                return sides(&format!("{side}_top"), &side, &side);
            }
            sides(&name, &name, &name)
        }
    }
}

/// The names that changed since the icons were named
fn wood_or_colour(name: &str) -> &str {
    match name {
        "darkoak" => "dark_oak",
        "silver" => "light_gray",
        name => name,
    }
}

async fn textures(jar: &Path, faces: &[Face; 3]) -> Option<[RgbaImage; 3]> {
    let mut zip = polyio::ZipEntryCursor::open(jar, |name| name.starts_with(TEXTURES))
        .await
        .ok()?;
    let mut out = Vec::with_capacity(3);
    for face in faces {
        let mut picture = texture(&mut zip, &face.texture).await?;
        if face.tinted {
            tint(&mut picture);
        }
        if let Some(overlay) = face.overlay
            && let Some(mut over) = texture(&mut zip, overlay).await
        {
            tint(&mut over);
            image::imageops::overlay(&mut picture, &over, 0, 0);
        }
        out.push(picture);
    }
    out.try_into().ok()
}

async fn texture(zip: &mut polyio::ZipEntryCursor, name: &str) -> Option<RgbaImage> {
    let bytes = zip.read(&format!("{TEXTURES}{name}.png")).await.ok()?;
    let picture = image::load_from_memory(&bytes).ok()?.to_rgba8();
    let edge = picture.width();
    // An animated texture is a strip of frames: the first one
    (edge > 0 && picture.height() >= edge)
        .then(|| image::imageops::crop_imm(&picture, 0, 0, edge, edge).to_image())
}

fn tint(picture: &mut RgbaImage) {
    for pixel in picture.pixels_mut() {
        for (channel, by) in pixel.0.iter_mut().zip(GRASS) {
            *channel = (f32::from(*channel) * by) as u8;
        }
    }
}

/// The block as the launcher shows it: the top and two sides, the right one
/// in shade
fn draw(top: &RgbaImage, left: &RgbaImage, right: &RgbaImage) -> Option<Vec<u8>> {
    const SAMPLES: u32 = 3;
    let centre = EDGE as f32 / 2.;
    let (rise, tall) = (HALF / 2., HALF * 1.12);
    let start = (EDGE as f32 - (2. * rise + tall)) / 2.;

    // The colour at a point of the picture, when the block is there
    let at = |x: f32, y: f32| -> Option<Rgba<u8>> {
        let (dx, dy) = ((x - centre) / HALF, (y - start) / rise);
        let (picture, u, v, light) = if dx.abs() <= 1. && dy >= dx.abs() && dy <= 2. - dx.abs() {
            (top, (dy + dx) / 2., (dy - dx) / 2., LIGHT[0])
        } else {
            let edge = start + rise * (2. - dx.abs());
            let v = (y - edge) / tall;
            if dx.abs() > 1. || !(0. ..=1.).contains(&v) {
                return None;
            }
            if dx < 0. {
                (left, dx + 1., v, LIGHT[1])
            } else {
                (right, dx, v, LIGHT[2])
            }
        };
        let edge = picture.width();
        let texel = |t: f32| ((t * edge as f32) as u32).min(edge - 1);
        let mut pixel = *picture.get_pixel(texel(u), texel(v));
        for channel in &mut pixel.0[..3] {
            *channel = (f32::from(*channel) * light) as u8;
        }
        Some(pixel)
    };

    let mut out = RgbaImage::new(EDGE, EDGE);
    for (px, py, pixel) in out.enumerate_pixels_mut() {
        let mut sum = [0f32; 4];
        for i in 0..SAMPLES * SAMPLES {
            let step = |n: u32| (n as f32 + 0.5) / SAMPLES as f32;
            let (x, y) = (px as f32 + step(i % SAMPLES), py as f32 + step(i / SAMPLES));
            if let Some(Rgba([r, g, b, a])) = at(x, y) {
                let a = f32::from(a);
                for (total, channel) in sum.iter_mut().zip([r, g, b]) {
                    *total += f32::from(channel) * a;
                }
                sum[3] += a;
            }
        }
        if sum[3] > 0. {
            *pixel = Rgba([
                (sum[0] / sum[3]) as u8,
                (sum[1] / sum[3]) as u8,
                (sum[2] / sum[3]) as u8,
                (sum[3] / (SAMPLES * SAMPLES) as f32) as u8,
            ]);
        }
    }
    let mut png = std::io::Cursor::new(Vec::new());
    out.write_to(&mut png, image::ImageFormat::Png).ok()?;
    Some(png.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_name_their_blocks_textures() {
        let of = |key: &str| faces(key).map(|f| f.map(|f| f.texture));
        assert_eq!(of("Dirt").unwrap(), ["dirt", "dirt", "dirt"]);
        assert_eq!(
            of("Log_DarkOak").unwrap(),
            ["dark_oak_log_top", "dark_oak_log", "dark_oak_log"]
        );
        assert_eq!(of("Wool_Silver").unwrap()[0], "light_gray_wool");
        assert_eq!(of("Cake"), None);
        // Never a path
        assert_eq!(of("../../secret"), None);
        assert_eq!(of(""), None);
    }

    #[test]
    fn a_block_is_drawn_lit_from_the_left_on_nothing() {
        let white = RgbaImage::from_pixel(16, 16, Rgba([255, 255, 255, 255]));
        let png = draw(&white, &white, &white).unwrap();
        let drawn = image::load_from_memory(&png).unwrap().to_rgba8();
        let middle = EDGE / 2;
        assert_eq!(drawn.get_pixel(0, 0).0[3], 0);
        assert_eq!(drawn.get_pixel(middle, 30).0, [255, 255, 255, 255]);
        let (left, right) = (
            drawn.get_pixel(middle - 30, 100).0[0],
            drawn.get_pixel(middle + 30, 100).0[0],
        );
        assert!(left > right, "{left} {right}");
    }

    #[tokio::test]
    async fn the_players_own_icon_is_kept_only_when_it_is_a_picture() {
        let dir = polyio::tempdir().await.unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        RgbaImage::new(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let encode = |bytes: &[u8]| {
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(bytes)
            )
        };
        let own = icon(dir.dir_path(), &encode(png.get_ref()), dir.dir_path()).await;
        assert!(own.is_some_and(|path| path.is_file()));
        let text = icon(dir.dir_path(), &encode(b"hello"), dir.dir_path()).await;
        assert_eq!(text, None);
    }
}
