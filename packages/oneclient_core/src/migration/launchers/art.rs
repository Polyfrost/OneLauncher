//! The pictures the import screens show are the player's own launchers':
//! OneClient ships none of them. What an installed app draws its profiles
//! with is read out of that app and kept in OneClient's caches; where it
//! can't be, the screens fall back on art of OneClient's own

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::{ExternalDetection, ExternalLauncher, art_lunar, art_prism, block_icon, dawn};

/// Fills in what the launcher shows for each instance
pub(super) async fn fill(detection: &mut ExternalDetection) {
    let Ok(cache) = oneclient_common::paths::caches_dir() else {
        return;
    };
    let cache = cache.join("import-art");
    match detection.launcher {
        ExternalLauncher::Lunar => {
            let posters = art_lunar::posters(&cache.join("lunar")).await;
            for instance in &mut detection.instances {
                instance.hints.poster = art_lunar::series(&instance.mc_version)
                    .and_then(|series| posters.get(&series).cloned());
            }
        }
        ExternalLauncher::Prism | ExternalLauncher::MultiMc | ExternalLauncher::PolyMc => {
            if detection
                .instances
                .iter()
                .all(|i| i.hints.builtin_icon.is_none())
            {
                return;
            }
            let icons =
                art_prism::icons(detection.launcher, &detection.root, &cache.join("prism")).await;
            for instance in &mut detection.instances {
                if let Some(key) = &instance.hints.builtin_icon {
                    instance.hints.drawn_icon = named_icon(&icons, key);
                }
            }
        }
        ExternalLauncher::Dawn | ExternalLauncher::Feather => {
            // Dawn draws every profile on the same banner unless it has its
            // own, and Feather's players are on Dawn now
            if let Some(banner) = dawn::profile_banner(&cache.join("dawn")).await {
                for instance in &mut detection.instances {
                    instance.hints.banner.get_or_insert_with(|| banner.clone());
                }
            }
        }
        ExternalLauncher::MinecraftLauncher => {
            for instance in &mut detection.instances {
                // It draws an installation without one as a grass block
                let key = instance.hints.builtin_icon.as_deref().unwrap_or("Grass");
                instance.hints.drawn_icon =
                    block_icon::icon(&detection.root, key, &cache.join("minecraft")).await;
            }
        }
        _ => {}
    }
}

/// Prism's default icon is its grass block, also for a name it doesn't know
fn named_icon(icons: &HashMap<String, PathBuf>, key: &str) -> Option<PathBuf> {
    icons.get(key).or_else(|| icons.get("grass")).cloned()
}

/// Puts a picture in the cache unless it is there already
pub(super) async fn keep(out: &Path, bytes: Vec<u8>) -> Option<()> {
    polyio::create_dir_all(out.parent()?).await.ok()?;
    polyio::write(out, bytes).await.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unknown_icon_is_the_grass_block() {
        let icons: HashMap<String, PathBuf> = [("grass", "g.svg"), ("steve", "s.svg")]
            .map(|(k, v)| (k.into(), v.into()))
            .into();
        assert_eq!(named_icon(&icons, "steve"), Some("s.svg".into()));
        assert_eq!(named_icon(&icons, "default"), Some("g.svg".into()));
        assert_eq!(named_icon(&HashMap::new(), "steve"), None);
    }
}
