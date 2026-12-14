use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use crate::cluster::Cluster;
use crate::error::ClusterResult;

pub const SCHEMATIC_EXTENSIONS: [&str; 4] = ["litematic", "schem", "schematic", "nbt"];

#[derive(Clone, Debug, PartialEq)]
pub struct SchematicInfo {
    pub name: String,
    pub folder: String,
    pub size_bytes: u64,
    pub modified: DateTime<Utc>,
    pub path: PathBuf,
}

pub fn is_schematic(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            SCHEMATIC_EXTENSIONS
                .iter()
                .any(|k| ext.eq_ignore_ascii_case(k))
        })
}

pub fn schematics_dir(cluster: &Cluster) -> ClusterResult<PathBuf> {
    Ok(cluster.game_dir()?.join("schematics"))
}

#[tracing::instrument(level = "debug", skip(cluster), fields(cluster_id = cluster.id))]
pub fn list_cluster_schematics(cluster: &Cluster) -> ClusterResult<Vec<SchematicInfo>> {
    Ok(list_schematics_in(&schematics_dir(cluster)?))
}

fn list_schematics_in(root: &Path) -> Vec<SchematicInfo> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            if !file_type.is_file() || !is_schematic(&path) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let name = path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            let folder = path
                .parent()
                .and_then(|p| p.strip_prefix(root).ok())
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_default();
            let modified = meta
                .modified()
                .map(DateTime::<Utc>::from)
                .unwrap_or_else(|_| Utc::now());

            out.push(SchematicInfo {
                name,
                folder,
                size_bytes: meta.len(),
                modified,
                path,
            });
        }
    }

    out.sort_by_key(|s| std::cmp::Reverse(s.modified));
    out
}

pub fn add_schematics(cluster: &Cluster, files: &[PathBuf]) -> ClusterResult<()> {
    copy_schematics_into(&schematics_dir(cluster)?, files)
}

fn copy_schematics_into(dir: &Path, files: &[PathBuf]) -> ClusterResult<()> {
    std::fs::create_dir_all(dir)?;
    for file in files.iter().filter(|f| is_schematic(f)) {
        let (Some(stem), Some(ext)) = (file.file_stem(), file.extension()) else {
            continue;
        };
        let (stem, ext) = (stem.to_string_lossy(), ext.to_string_lossy());
        let mut target = dir.join(format!("{stem}.{ext}"));
        let mut n = 2;
        while target.exists() {
            target = dir.join(format!("{stem} ({n}).{ext}"));
            n += 1;
        }
        std::fs::copy(file, &target)?;
    }
    Ok(())
}

pub fn delete_schematic(path: &Path) -> ClusterResult<()> {
    crate::screenshots::delete_screenshot(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_schematics_from_subfolders_and_skips_other_files() {
        let root =
            std::env::temp_dir().join(format!("oneclient-schematics-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("builds/castles")).unwrap();
        std::fs::write(root.join("house.litematic"), b"a").unwrap();
        std::fs::write(root.join("builds/castles/keep.LITEMATIC"), b"ab").unwrap();
        std::fs::write(root.join("builds/old.schematic"), b"abc").unwrap();
        std::fs::write(root.join("builds/sponge.schem"), b"abcd").unwrap();
        std::fs::write(root.join("notes.txt"), b"x").unwrap();

        let mut found: Vec<(String, String, u64)> = list_schematics_in(&root)
            .into_iter()
            .map(|s| (s.folder, s.name, s.size_bytes))
            .collect();
        found.sort();

        assert_eq!(
            found,
            vec![
                (String::new(), "house".into(), 1),
                ("builds".into(), "old".into(), 3),
                ("builds".into(), "sponge".into(), 4),
                ("builds/castles".into(), "keep".into(), 2),
            ]
        );
        assert!(list_schematics_in(&root.join("missing")).is_empty());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn adding_keeps_existing_files_and_skips_non_schematics() {
        let root =
            std::env::temp_dir().join(format!("oneclient-schematics-add-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let src = root.join("src");
        let dest = root.join("dest");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("hut.litematic"), b"new").unwrap();
        std::fs::write(src.join("readme.txt"), b"x").unwrap();
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::write(dest.join("hut.litematic"), b"old").unwrap();

        let files = [src.join("hut.litematic"), src.join("readme.txt")];
        copy_schematics_into(&dest, &files).unwrap();
        copy_schematics_into(&dest, &files).unwrap();

        assert_eq!(std::fs::read(dest.join("hut.litematic")).unwrap(), b"old");
        assert_eq!(
            std::fs::read(dest.join("hut (2).litematic")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(dest.join("hut (3).litematic")).unwrap(),
            b"new"
        );
        assert!(!dest.join("readme.txt").exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
