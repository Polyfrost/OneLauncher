use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use image::codecs::ico::{IcoEncoder, IcoFrame};
use image::imageops::FilterType;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize, IPersistFile, STGM_READWRITE,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHCNE_ASSOCCHANGED, SHCNE_UPDATEITEM, SHCNF_IDLIST, SHCNF_PATHW, SHChangeNotify,
    ShellLink,
};
use windows::core::{HSTRING, Interface, PCWSTR};

const ICO_EDGES: &[u32] = &[16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
const MAX_PATH_LEN: usize = 1024;

pub fn needs_restart() -> bool {
    false
}

pub fn apply(png: Option<&[u8]>, dir: &Path, launcher: Option<&Path>) -> Result<()> {
    let ico = dir.join("dark.ico");
    if let Some(png) = png {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&ico, encode_ico(png)?)?;
    } else if !ico.is_file() {
        return Ok(());
    }

    let exe = match launcher {
        Some(launcher) => launcher.to_path_buf(),
        None => crate::shortcut::launcher_exe()?,
    };
    let dirs = directories::BaseDirs::new().context("no user directories")?;
    let mut shortcuts = Vec::new();
    for folder in [
        r"Microsoft\Windows\Start Menu\Programs",
        r"Microsoft\Internet Explorer\Quick Launch\User Pinned",
    ] {
        find_shortcuts(&dirs.data_dir().join(folder), 3, &mut shortcuts);
    }
    if let Some(desktop) = crate::shortcut::default_dir() {
        find_shortcuts(&desktop, 0, &mut shortcuts);
    }

    with_com(|| {
        let mut changed = false;
        for path in &shortcuts {
            match set_icon(path, &exe, &ico, png.is_some()) {
                Ok(updated) => changed |= updated,
                Err(err) => {
                    tracing::debug!(path = %path.display(), "could not update the shortcut: {err}");
                }
            }
        }
        if changed {
            unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) };
        }
    })
}

fn with_com<T>(work: impl FnOnce() -> T) -> Result<T> {
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok()?;
    let value = work();
    unsafe { CoUninitialize() };
    Ok(value)
}

fn encode_ico(png: &[u8]) -> Result<Vec<u8>> {
    let source = image::load_from_memory(png)?;
    let frames = ICO_EDGES
        .iter()
        .map(|&edge| {
            let image = source.resize(edge, edge, FilterType::Lanczos3).to_rgba8();
            IcoFrame::as_png(&image, edge, edge, image::ExtendedColorType::Rgba8)
        })
        .collect::<image::ImageResult<Vec<_>>>()?;
    let mut out = Vec::new();
    IcoEncoder::new(&mut out).encode_images(&frames)?;
    Ok(out)
}

fn find_shortcuts(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
        {
            found.push(path);
        } else if depth > 0 && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            find_shortcuts(&path, depth - 1, found);
        }
    }
}

fn set_icon(path: &Path, exe: &Path, ico: &Path, dark: bool) -> windows::core::Result<bool> {
    let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)? };
    let file: IPersistFile = link.cast()?;
    let wide_path = HSTRING::from(path);
    unsafe { file.Load(&wide_path, STGM_READWRITE)? };

    let mut target = [0; MAX_PATH_LEN];
    unsafe { link.GetPath(&mut target, std::ptr::null_mut(), 0)? };
    if !same_path(&target, exe) {
        return Ok(false);
    }

    let mut icon = [0; MAX_PATH_LEN];
    let mut index = 0;
    unsafe { link.GetIconLocation(&mut icon, &mut index)? };
    let packaged = icon[0] == 0 || (index == 0 && same_path(&icon, exe));
    if dark && packaged {
        unsafe { link.SetIconLocation(&HSTRING::from(ico), 0)? };
    } else if !dark && same_path(&icon, ico) {
        unsafe { link.SetIconLocation(&HSTRING::new(), 0)? };
    } else {
        return Ok(false);
    }

    unsafe {
        file.Save(PCWSTR(wide_path.as_ptr()), true)?;
        SHChangeNotify(
            SHCNE_UPDATEITEM,
            SHCNF_PATHW,
            Some(wide_path.as_ptr().cast()),
            None,
        );
    }
    Ok(true)
}

fn same_path(wide: &[u16], path: &Path) -> bool {
    let end = wide.iter().position(|&c| c == 0).unwrap_or(wide.len());
    let path: Vec<u16> = path.as_os_str().encode_wide().collect();
    String::from_utf16_lossy(&wide[..end]).to_lowercase()
        == String::from_utf16_lossy(&path).to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shortcut(path: &Path, target: &Path, icon: Option<&Path>) {
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            link.SetPath(&HSTRING::from(target)).unwrap();
            if let Some(icon) = icon {
                link.SetIconLocation(&HSTRING::from(icon), 0).unwrap();
            }
            let file: IPersistFile = link.cast().unwrap();
            file.Save(&HSTRING::from(path), true).unwrap();
        }
    }

    fn icon_of(path: &Path) -> PathBuf {
        let mut icon = [0; MAX_PATH_LEN];
        unsafe {
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).unwrap();
            let file: IPersistFile = link.cast().unwrap();
            file.Load(&HSTRING::from(path), STGM_READWRITE).unwrap();
            link.GetIconLocation(&mut icon, &mut 0).unwrap();
        }
        let end = icon.iter().position(|&c| c == 0).unwrap();
        String::from_utf16_lossy(&icon[..end]).into()
    }

    #[test]
    fn only_our_shortcuts_with_the_packaged_icon_change() {
        let dir = std::env::temp_dir().join("oneclient-app-icon-links");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("nested")).unwrap();
        let dir = dunce::canonicalize(dir).unwrap();
        let [exe, other, ico, custom] =
            ["OneClient.exe", "Other.exe", "dark.ico", "custom.ico"].map(|name| dir.join(name));
        for file in [&exe, &other, &ico, &custom] {
            std::fs::write(file, b"").unwrap();
        }

        with_com(|| {
            let ours = dir.join("nested/ours.lnk");
            let customised = dir.join("customised.lnk");
            let foreign = dir.join("foreign.lnk");
            shortcut(&ours, &exe, None);
            shortcut(&customised, &exe, Some(&custom));
            shortcut(&foreign, &other, None);

            let mut found = Vec::new();
            find_shortcuts(&dir, 1, &mut found);
            assert_eq!(found.len(), 3);

            for (dark, expected) in [(true, ico.clone()), (false, PathBuf::new())] {
                for path in &found {
                    set_icon(path, &exe, &ico, dark).unwrap();
                }
                assert_eq!(icon_of(&ours), expected);
                assert_eq!(icon_of(&customised), custom);
                assert_eq!(icon_of(&foreign), PathBuf::new());
            }
        })
        .unwrap();
    }

    #[test]
    fn the_icon_file_holds_every_size() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(256, 256)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let ico = encode_ico(&png.into_inner()).unwrap();
        assert_eq!(usize::from(ico[4]), ICO_EDGES.len());
    }
}
