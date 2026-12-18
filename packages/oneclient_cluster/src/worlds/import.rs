use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::cluster::Cluster;
use crate::error::ClusterResult;

use super::{LEVEL_DAT, SAVES_DIR, WorldsError};

const FALLBACK_NAME: &str = "World";

/// Finder adds `__MACOSX/` resource fork copies to every zip it makes
fn is_resource_fork(name: &str) -> bool {
    name.starts_with("__MACOSX/")
}

fn normalize(name: &str) -> String {
    name.replace('\\', "/")
}

/// Folder inside the archive that holds the shallowest `level.dat`, `""` when it
/// sits at the top. `None` when the zip holds no world, or several side by side
fn world_root(entries: &[String]) -> Option<String> {
    let roots: Vec<String> = entries
        .iter()
        .map(|name| normalize(name))
        .filter(|name| !is_resource_fork(name))
        .filter_map(|name| {
            let root = name.strip_suffix(LEVEL_DAT)?;
            (root.is_empty() || root.ends_with('/')).then(|| root.to_string())
        })
        .collect();

    let depth = roots.iter().map(|root| root.matches('/').count()).min()?;
    let mut shallowest = roots
        .into_iter()
        .filter(|root| root.matches('/').count() == depth)
        .collect::<HashSet<_>>()
        .into_iter();

    let root = shallowest.next()?;
    if shallowest.next().is_some() {
        return None;
    }

    let safe = root
        .split('/')
        .filter(|part| !part.is_empty())
        .all(|part| part != "." && part != "..");
    safe.then_some(root)
}

pub async fn is_world_zip(zip: &Path) -> bool {
    match polyio::zip_entry_names(zip).await {
        Ok(entries) => world_root(&entries).is_some(),
        Err(_) => false,
    }
}

fn world_name(root: &str, zip: &Path) -> String {
    let raw = root
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| {
            zip.file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
        })
        .unwrap_or_default();

    let clean = polyio::sanitize_path(raw.trim())
        .to_string_lossy()
        .trim()
        .to_string();
    if clean.is_empty() {
        FALLBACK_NAME.to_string()
    } else {
        clean
    }
}

/// Case-insensitive so a name that only differs in case can't land on the same
/// folder on Windows or macOS
fn unique_name(saves: &Path, name: &str) -> String {
    let taken: HashSet<String> = std::fs::read_dir(saves)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().to_lowercase())
                .collect()
        })
        .unwrap_or_default();

    let mut candidate = name.to_string();
    let mut which = 1;
    while taken.contains(&candidate.to_lowercase()) || saves.join(&candidate).exists() {
        which += 1;
        candidate = format!("{name} ({which})");
    }
    candidate
}

/// Unpacks next to `saves` and moves the finished folder in, so the game and
/// the worlds list never see a half-written world
async fn extract_world_zip(game_dir: &Path, zip: &Path) -> ClusterResult<String> {
    let entries = polyio::zip_entry_names(zip).await?;
    let root =
        world_root(&entries).ok_or_else(|| WorldsError::NotAWorld(zip.display().to_string()))?;

    let saves = game_dir.join(SAVES_DIR);
    polyio::create_dir_all(&saves).await?;
    let staging = game_dir.join(format!(".world-import-{}", uuid::Uuid::new_v4()));

    let result = async {
        let wanted = {
            let root = root.clone();
            move |name: &str| {
                let name = normalize(name);
                !is_resource_fork(&name) && name.starts_with(&root)
            }
        };
        let size = polyio::zip_uncompressed_size(zip, &wanted).await?;
        polyio::extract_zip_limited(zip, &staging, size, wanted).await?;

        let unpacked: PathBuf = staging.join(polyio::sanitize_path(&root));
        let name = unique_name(&saves, &world_name(&root, zip));
        polyio::rename(&unpacked, saves.join(&name)).await?;
        Ok(name)
    }
    .await;

    let _ = polyio::remove_dir_all(&staging).await;
    result
}

/// Returns the folder name the world got under `saves`
#[tracing::instrument(level = "debug", skip(cluster), fields(cluster_id = cluster.id))]
pub async fn import_world_zip(cluster: &Cluster, zip: &Path) -> ClusterResult<String> {
    extract_world_zip(&cluster.game_dir()?, zip).await
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let file = tokio::fs::File::create(path).await.unwrap();
        let mut writer = async_zip::tokio::write::ZipFileWriter::with_tokio(file);
        for (name, body) in entries {
            let builder = async_zip::ZipEntryBuilder::new(
                (*name).to_string().into(),
                async_zip::Compression::Deflate,
            );
            writer.write_entry_whole(builder, body).await.unwrap();
        }
        writer.close().await.unwrap();
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "oneclient-world-import-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("game")).unwrap();
        dir
    }

    fn files_under(dir: &Path) -> Vec<String> {
        fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    walk(base, &path, out);
                } else {
                    let rel = path.strip_prefix(base).unwrap().to_string_lossy();
                    out.push(rel.replace('\\', "/"));
                }
            }
        }
        let mut out = Vec::new();
        walk(dir, dir, &mut out);
        out.sort();
        out
    }

    #[test]
    fn the_shallowest_level_dat_marks_the_world() {
        let names = |list: &[&str]| list.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert_eq!(
            world_root(&names(&["level.dat", "region/r.0.0.mca"])).as_deref(),
            Some("")
        );
        assert_eq!(
            world_root(&names(&[
                "Island/",
                "Island/level.dat",
                "Island/backup/level.dat"
            ]))
            .as_deref(),
            Some("Island/")
        );
        assert_eq!(
            world_root(&names(&["Island\\level.dat"])).as_deref(),
            Some("Island/")
        );
        assert_eq!(
            world_root(&names(&["__MACOSX/Island/level.dat", "Island/level.dat"])).as_deref(),
            Some("Island/")
        );
        assert_eq!(world_root(&names(&["A/level.dat", "B/level.dat"])), None);
        assert_eq!(world_root(&names(&["pack.mcmeta", "old_level.dat"])), None);
        assert_eq!(world_root(&names(&["../level.dat"])), None);
    }

    #[tokio::test]
    async fn a_world_in_a_folder_lands_under_saves() {
        let dir = scratch("folder");
        let zip = dir.join("download.zip");
        write_zip(
            &zip,
            &[
                ("Island/level.dat", b"level"),
                ("Island/region/r.0.0.mca", b"region"),
                ("__MACOSX/Island/._level.dat", b"fork"),
                ("readme.txt", b"hi"),
            ],
        )
        .await;

        let name = extract_world_zip(&dir.join("game"), &zip).await.unwrap();
        assert_eq!(name, "Island");
        assert_eq!(
            files_under(&dir.join("game")),
            vec!["saves/Island/level.dat", "saves/Island/region/r.0.0.mca"]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_flat_world_is_named_after_the_zip() {
        let dir = scratch("flat");
        let zip = dir.join("Skyblock.zip");
        write_zip(&zip, &[("level.dat", b"level"), ("data/raids.dat", b"r")]).await;

        let name = extract_world_zip(&dir.join("game"), &zip).await.unwrap();
        assert_eq!(name, "Skyblock");
        assert_eq!(
            files_under(&dir.join("game")),
            vec!["saves/Skyblock/data/raids.dat", "saves/Skyblock/level.dat"]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn an_existing_world_is_never_overwritten() {
        let dir = scratch("collision");
        let saves = dir.join("game/saves");
        std::fs::create_dir_all(saves.join("island")).unwrap();
        std::fs::write(saves.join("island/level.dat"), b"mine").unwrap();
        std::fs::create_dir_all(saves.join("Island (2)")).unwrap();
        let zip = dir.join("w.zip");
        write_zip(&zip, &[("Island/level.dat", b"theirs")]).await;

        let name = extract_world_zip(&dir.join("game"), &zip).await.unwrap();
        assert_eq!(name, "Island (3)");
        assert_eq!(
            std::fs::read(saves.join("island/level.dat")).unwrap(),
            b"mine"
        );
        assert_eq!(
            std::fs::read(saves.join("Island (3)/level.dat")).unwrap(),
            b"theirs"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn entries_cannot_escape_the_world_folder() {
        let dir = scratch("slip");
        let zip = dir.join("evil.zip");
        write_zip(
            &zip,
            &[
                ("level.dat", b"level"),
                ("../../escaped.txt", b"x"),
                ("/abs.txt", b"x"),
                ("sub/../../../up.txt", b"x"),
            ],
        )
        .await;

        let name = extract_world_zip(&dir.join("game"), &zip).await.unwrap();
        let world = dir.join("game/saves").join(&name);
        for file in files_under(&dir) {
            assert!(
                file == "evil.zip" || file.starts_with(&format!("game/saves/{name}/")),
                "{file} escaped the world folder"
            );
        }
        assert!(world.join("level.dat").is_file());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_zip_without_a_world_is_refused_and_leaves_nothing() {
        let dir = scratch("none");
        let zip = dir.join("pack.zip");
        write_zip(&zip, &[("pack.mcmeta", b"{}")]).await;

        assert!(!is_world_zip(&zip).await);
        assert!(extract_world_zip(&dir.join("game"), &zip).await.is_err());
        assert!(files_under(&dir.join("game")).is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
