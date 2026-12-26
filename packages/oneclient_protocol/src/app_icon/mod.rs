#[cfg(unix)]
mod linux;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use linux as imp;
#[cfg(windows)]
use windows as imp;

pub use imp::needs_restart;

const DARK_PNG: &[u8] = include_bytes!("../../icons/app-icon-dark.png");

pub fn apply(
    dark: impl FnOnce() -> bool,
    launcher: Option<&std::path::Path>,
) -> anyhow::Result<()> {
    static APPLYING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _applying = APPLYING.lock().unwrap_or_else(|err| err.into_inner());
    let dir = oneclient_common::paths::app_icon_dir()?;
    imp::apply(dark().then_some(DARK_PNG), &dir, launcher)
}
