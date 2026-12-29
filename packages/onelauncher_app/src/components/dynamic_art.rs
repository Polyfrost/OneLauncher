use std::path::PathBuf;
use std::sync::LazyLock;

use bytes::Bytes;
use freya::animation::{
    AnimNum, Ease, Function, OnChange, OnCreation, OnFinish, use_animation_with_dependencies,
};
use freya::prelude::*;
use oneclient_common::domain::GameLoader;
use oneclient_common::{VersionKey, parse_mc_version};
use oneclient_core::clusters::Cluster;
use oneclient_core::images::{DEFAULT_IMAGE_EDGE, PREVIEW_IMAGE_EDGE};

use crate::AppAssets;
use crate::hooks::{
    loaded_image, resolve_art_url, settled_or_loading, use_cached_image, use_local_image,
    use_version_art, use_version_metadata,
};
use crate::theme::colors;
use crate::ui::ImageFallbackExt;

pub const ART_PREVIEW_EDGE: u32 = PREVIEW_IMAGE_EDGE;

const FALLBACK_ART_ASSET: &str = "backgrounds/CavesAndCliffs.jpg";

#[derive(PartialEq, Clone)]
pub struct DynamicArt {
    major: Option<u32>,
    key: Option<VersionKey>,
    loader: Option<GameLoader>,
    cover: Option<PathBuf>,
    max_edge: u32,
    url: Option<String>,
    skeleton: bool,
}

impl DynamicArt {
    pub fn for_version(major: u32, key: Option<VersionKey>, loader: Option<GameLoader>) -> Self {
        Self {
            major: Some(major),
            key,
            loader,
            ..Self::fallback()
        }
    }

    pub fn for_cluster(cluster: &Cluster) -> Self {
        let parsed = parse_mc_version(&cluster.mc_version);
        Self {
            major: parsed.as_ref().map(|p| p.major),
            key: parsed.and_then(|p| p.key()),
            loader: Some(cluster.mc_loader),
            cover: cluster.cover_file(),
            ..Self::fallback()
        }
    }

    pub fn for_url(url: String) -> Self {
        Self {
            url: Some(url),
            ..Self::fallback()
        }
    }

    pub fn fallback() -> Self {
        Self {
            major: None,
            key: None,
            loader: None,
            cover: None,
            max_edge: DEFAULT_IMAGE_EDGE,
            url: None,
            skeleton: false,
        }
    }

    #[must_use]
    pub fn skeleton(mut self, skeleton: bool) -> Self {
        self.skeleton = skeleton;
        self
    }

    #[must_use]
    pub fn max_edge(mut self, max_edge: u32) -> Self {
        self.max_edge = max_edge;
        self
    }
}

fn bundled_art() -> Bytes {
    static ART: LazyLock<Bytes> =
        LazyLock::new(|| AppAssets::get_bytes(FALLBACK_ART_ASSET).unwrap_or_default());
    ART.clone()
}

fn use_resolved_art(art: &DynamicArt) -> Option<(String, Bytes)> {
    let DynamicArt {
        major,
        key,
        loader,
        cover,
        max_edge,
        url,
        skeleton: _,
    } = art.clone();

    let cover_query = use_local_image(cover.clone().unwrap_or_default(), max_edge, false, false);

    let cover_bytes = cover.as_ref().and_then(|path| {
        settled_or_loading(&cover_query)
            .filter(|bytes: &Bytes| !bytes.is_empty())
            .map(|bytes| (format!("{max_edge}|{}", path.display()), bytes))
    });

    let curated = use_version_metadata(major, key, loader);
    let candidates = use_version_art(major, key);
    let art_url = url.or_else(|| resolve_art_url(curated.as_ref(), &candidates));

    let image_query = use_cached_image(art_url.clone(), max_edge);

    let full = loaded_image(art_url.as_deref(), &image_query)
        .map(|(url, bytes)| (format!("{max_edge}|{url}"), bytes));
    cover_bytes.or(full)
}

impl Component for DynamicArt {
    fn render(&self) -> impl IntoElement {
        let resolved = use_resolved_art(self);
        let show_skeleton = self.skeleton && resolved.is_none();

        let pulse = use_animation_with_dependencies(&show_skeleton, |conf, show| {
            conf.on_change(OnChange::Rerun);

            if *show {
                conf.on_creation(OnCreation::Run);
                conf.on_finish(OnFinish::reverse());
            }

            AnimNum::new(0.4, 0.9)
                .time(800)
                .ease(Ease::InOut)
                .function(Function::Sine)
        });
        let pulse_v = pulse.read().value();

        if show_skeleton {
            return rect()
                .width(Size::fill())
                .height(Size::fill())
                .background(colors::component_bg())
                .opacity(pulse_v)
                .into_element();
        }

        let max_edge = self.max_edge;
        let (key, bytes) =
            resolved.unwrap_or_else(|| (format!("{max_edge}|{FALLBACK_ART_ASSET}"), bundled_art()));

        ImageViewer::new((key, bytes))
            .width(Size::fill())
            .height(Size::fill())
            .aspect_ratio(AspectRatio::Max)
            .image_cover(ImageCover::Center)
            .fallback(rect().width(Size::fill()).height(Size::fill()))
            .into_element()
    }
}
