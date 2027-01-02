#[cfg(all(unix, not(target_os = "macos")))]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(all(unix, not(target_os = "macos")))]
use linux as imp;
#[cfg(target_os = "macos")]
use macos as imp;
#[cfg(windows)]
use windows as imp;

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};

const MAX_STEM: usize = 96;
const FALLBACK_STEM: &str = "OneClient";
const MAX_COLLISIONS: usize = 20;
#[cfg(any(target_os = "macos", windows))]
const ICON_EDGE: u32 = 256;
const FORBIDDEN: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

pub struct ShortcutRequest {
    pub cluster_name: String,
    pub folder_name: String,
    pub dir: PathBuf,
    pub icon: Option<PathBuf>,
}

pub fn create(request: &ShortcutRequest) -> Result<PathBuf> {
    create_with(request, &launcher_exe()?)
}

pub fn create_with(request: &ShortcutRequest, exe: &Path) -> Result<PathBuf> {
    std::fs::create_dir_all(&request.dir)
        .with_context(|| format!("couldn't open {}", request.dir.display()))?;

    let path = unique_path(
        &request.dir,
        &file_stem(&request.cluster_name),
        imp::EXTENSION,
    )?;
    imp::write(request, exe, &path)
        .with_context(|| format!("couldn't write {}", path.display()))?;

    tracing::info!(path = %path.display(), folder = request.folder_name, "wrote cluster shortcut");
    Ok(path)
}

#[must_use]
pub fn default_dir() -> Option<PathBuf> {
    directories::UserDirs::new()
        .and_then(|dirs| dirs.desktop_dir().map(Path::to_path_buf))
        .filter(|dir| dir.is_dir())
}

pub fn launcher_exe() -> Result<PathBuf> {
    static RUNNING_EXE: OnceLock<PathBuf> = OnceLock::new();

    if let Some(path) = packaged_launcher_exe() {
        return Ok(path);
    }
    if let Some(exe) = RUNNING_EXE.get() {
        return Ok(exe.clone());
    }
    let exe = std::env::current_exe().context("couldn't locate the OneClient executable")?;
    let exe = dunce::canonicalize(&exe).unwrap_or(exe);
    Ok(RUNNING_EXE.get_or_init(|| exe).clone())
}

#[must_use]
pub fn packaged_launcher_exe() -> Option<PathBuf> {
    if let Some(exe) = std::env::var_os("ONECLIENT_LAUNCHER_EXE") {
        let path = PathBuf::from(exe);
        if path.is_absolute() {
            return Some(path);
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    if let Some(wrapper) = flatpak_wrapper() {
        return Some(wrapper);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    if let Some(appimage) = std::env::var_os("APPIMAGE") {
        let path = PathBuf::from(appimage);
        if path.is_file() {
            return Some(path);
        }
    }

    None
}

#[cfg(all(unix, not(target_os = "macos")))]
fn flatpak_wrapper() -> Option<PathBuf> {
    let id = std::env::var("FLATPAK_ID").ok()?;
    let info = std::fs::read_to_string("/.flatpak-info").ok()?;
    let app_path = info
        .lines()
        .find_map(|line| line.strip_prefix("app-path="))?;
    let (installation, _) = app_path.split_once(&format!("/app/{id}/"))?;
    Some(Path::new(installation).join("exports/bin").join(id))
}

#[cfg(any(target_os = "macos", windows))]
fn square_icon(source: &Path, format: image::ImageFormat) -> Option<Vec<u8>> {
    let img = image::ImageReader::open(source)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .resize(ICON_EDGE, ICON_EDGE, image::imageops::FilterType::Lanczos3)
        .to_rgba8();

    let mut canvas = image::RgbaImage::new(ICON_EDGE, ICON_EDGE);
    image::imageops::overlay(
        &mut canvas,
        &img,
        i64::from((ICON_EDGE - img.width()) / 2),
        i64::from((ICON_EDGE - img.height()) / 2),
    );

    let mut out = std::io::Cursor::new(Vec::new());
    canvas.write_to(&mut out, format).ok()?;
    Some(out.into_inner())
}

fn file_stem(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| {
            if FORBIDDEN.contains(&c) || c.is_control() {
                '-'
            } else {
                c
            }
        })
        .collect();

    let trimmed = replaced.trim().trim_end_matches(['.', ' ']).trim();
    if trimmed.is_empty() {
        return FALLBACK_STEM.to_string();
    }

    let truncated: String = trimmed.chars().take(MAX_STEM).collect();
    let truncated = truncated.trim_end().trim_end_matches('.').to_string();
    if truncated.is_empty() {
        return FALLBACK_STEM.to_string();
    }

    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(&truncated)) {
        return format!("{truncated}-shortcut");
    }

    truncated
}

fn unique_path(dir: &Path, stem: &str, extension: &str) -> Result<PathBuf> {
    for attempt in 1..=MAX_COLLISIONS {
        let name = if attempt == 1 {
            format!("{stem}.{extension}")
        } else {
            format!("{stem} ({attempt}).{extension}")
        };

        let candidate = dir.join(name);
        if !candidate.exists() {
            return Ok(candidate);
        }
    }

    bail!("there are already {MAX_COLLISIONS} shortcuts named \"{stem}\" in that folder")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ordinary_name_is_left_alone() {
        assert_eq!(file_stem("Fabric 1.20"), "Fabric 1.20");
    }

    #[test]
    fn path_separators_cannot_escape_the_chosen_folder() {
        assert_eq!(file_stem("../../etc/passwd"), "..-..-etc-passwd");
        assert_eq!(file_stem(r"a\b"), "a-b");
    }

    #[test]
    fn a_name_that_is_all_illegal_falls_back() {
        assert_eq!(file_stem("   "), FALLBACK_STEM);
        assert_eq!(file_stem(""), FALLBACK_STEM);
        assert_eq!(file_stem("..."), FALLBACK_STEM);
    }

    #[test]
    fn reserved_device_names_are_pushed_out_of_the_way() {
        assert_eq!(file_stem("NUL"), "NUL-shortcut");
        assert_eq!(file_stem("com1"), "com1-shortcut");
        assert_eq!(file_stem("CONSOLE"), "CONSOLE");
    }

    #[test]
    fn a_trailing_dot_is_dropped_before_windows_drops_it_silently() {
        assert_eq!(file_stem("Pack."), "Pack");
        assert_eq!(file_stem("Pack "), "Pack");
    }

    #[test]
    fn a_very_long_name_is_cut_to_a_usable_length() {
        let stem = file_stem(&"ą".repeat(400));
        assert_eq!(stem.chars().count(), MAX_STEM);
    }

    #[test]
    fn a_control_character_cannot_reach_the_file_name() {
        assert_eq!(file_stem("Pack\nEvil"), "Pack-Evil");
    }

    #[test]
    fn the_first_shortcut_gets_the_plain_name() {
        let dir = std::env::temp_dir().join("oneclient-shortcut-plain");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let path = unique_path(&dir, "Pack", "url").unwrap();
        assert_eq!(path.file_name().unwrap(), "Pack.url");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_second_shortcut_does_not_replace_the_first() {
        let dir = std::env::temp_dir().join("oneclient-shortcut-collide");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Pack.url"), b"existing").unwrap();

        let path = unique_path(&dir, "Pack", "url").unwrap();
        assert_eq!(path.file_name().unwrap(), "Pack (2).url");
        assert_eq!(std::fs::read(dir.join("Pack.url")).unwrap(), b"existing");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
