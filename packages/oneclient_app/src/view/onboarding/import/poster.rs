//! Lunar's own version posters, as Lunar keeps them on this PC, so its
//! versions look here the way they do in Lunar

use std::path::PathBuf;

use freya::prelude::*;
use oneclient_core::{ExternalInstance, ExternalLauncher};

/// The poster Lunar shows for this version, when it is one of Lunar's own
/// (or a Badlion or vanilla one Lunar runs) and Lunar has it here
pub(crate) fn own_poster(instance: &ExternalInstance) -> Option<PathBuf> {
    series_poster(instance).filter(|_| instance.hints.client_profile)
}

/// Lunar's poster for the series a version belongs to, for any profile
/// Lunar runs: what a modpack or custom profile without art of its own gets
pub(crate) fn series_poster(instance: &ExternalInstance) -> Option<PathBuf> {
    let poster = instance.hints.poster.clone()?;
    (instance.launcher == ExternalLauncher::Lunar).then_some(poster)
}

/// The poster, filling its box
#[derive(PartialEq)]
pub(crate) struct Poster {
    pub(crate) path: PathBuf,
}

impl Component for Poster {
    fn render(&self) -> impl IntoElement {
        let path = self.path.clone();
        let picture = use_hook(move || {
            let bytes = std::fs::read(&path).ok()?;
            Some((path.display().to_string(), bytes::Bytes::from(bytes)))
        });
        match picture {
            Some(picture) => ImageViewer::new(picture)
                .width(Size::fill())
                .height(Size::fill())
                .aspect_ratio(AspectRatio::Max)
                .image_cover(ImageCover::Center)
                .into_element(),
            None => rect().into_element(),
        }
    }
}
