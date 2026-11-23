//! Folders outside their own instance that sandboxed games could write to.
//!
//! Instances share one game folder by default, and the sandbox is switched
//! per instance. A sandboxed mod can't leave the sandbox, but it can leave
//! code in a shared folder (Essential and OneConfig load their own jars from
//! the game folder) for an unprotected instance to run later. So each
//! sandboxed launch notes the folders it could write to, and an unprotected
//! launch that would use one of them is refused. The record lives in the
//! launcher's security folder, which no game can reach.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize)]
struct Record {
    #[serde(default)]
    folders: Vec<Entry>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    /// The sandboxed instances that could write there
    clusters: Vec<i64>,
}

/// One read-modify-write at a time, so two launches don't drop each other's
/// notes
static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn file() -> oneclient_common::PathsResult<PathBuf> {
    Ok(super::security_dir()?.join("sandboxed-folders.json"))
}

/// Through links too, so a second name for the same folder still matches
fn resolved(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

impl Record {
    fn note(&mut self, cluster_id: i64, folders: &[PathBuf]) -> bool {
        let mut changed = false;
        for folder in folders {
            match self.folders.iter_mut().find(|e| e.path == *folder) {
                Some(entry) if entry.clusters.contains(&cluster_id) => {}
                Some(entry) => {
                    entry.clusters.push(cluster_id);
                    changed = true;
                }
                None => {
                    self.folders.push(Entry {
                        path: folder.clone(),
                        clusters: vec![cluster_id],
                    });
                    changed = true;
                }
            }
        }
        changed
    }

    /// A folder another sandboxed instance could write to, and that instance
    fn writer_besides(&self, cluster_id: i64, folders: &[PathBuf]) -> Option<(PathBuf, i64)> {
        self.folders.iter().find_map(|entry| {
            let other = entry.clusters.iter().find(|&&id| id != cluster_id)?;
            folders
                .iter()
                .any(|f| overlaps(f, &entry.path))
                .then(|| (entry.path.clone(), *other))
        })
    }
}

/// Notes the folders outside its instance that a sandboxed launch can write
/// to. Fails rather than leave a folder unnoted
pub(crate) async fn note_writable(cluster_id: i64, folders: &[PathBuf]) -> Result<(), String> {
    if folders.is_empty() {
        return Ok(());
    }
    let folders: Vec<_> = folders.iter().map(|f| resolved(f)).collect();
    let path = file().map_err(|e| e.to_string())?;
    let _guard = LOCK.lock().await;
    let mut record: Record = polyio::read_json(&path).await.unwrap_or_default();
    if !record.note(cluster_id, &folders) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        polyio::create_dir_all(parent)
            .await
            .map_err(|e| e.to_string())?;
    }
    polyio::write_json_atomic(&path, &record)
        .await
        .map_err(|e| e.to_string())
}

/// For an unprotected launch: a folder it would use that another instance's
/// sandboxed game could write to, and that instance
pub(crate) async fn sandboxed_writer(
    cluster_id: i64,
    folders: &[PathBuf],
) -> Option<(PathBuf, i64)> {
    let folders: Vec<_> = folders.iter().map(|f| resolved(f)).collect();
    let path = file().ok()?;
    let _guard = LOCK.lock().await;
    let record: Record = polyio::read_json(&path).await.unwrap_or_default();
    record.writer_besides(cluster_id, &folders)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn a_folder_a_sandboxed_instance_wrote_to_is_refused_to_the_others() {
        let mut record = Record::default();
        assert!(record.note(1, &[p("/data/shared/.minecraft")]));
        assert!(!record.note(1, &[p("/data/shared/.minecraft")]));

        assert_eq!(
            record.writer_besides(2, &[p("/data/shared/.minecraft")]),
            Some((p("/data/shared/.minecraft"), 1))
        );
        // its own folder: switching its own sandbox off adds nothing a mod in
        // it couldn't already do
        assert_eq!(
            record.writer_besides(1, &[p("/data/shared/.minecraft")]),
            None
        );
        // folders around or inside the noted one overlap it
        assert!(record.writer_besides(2, &[p("/data/shared")]).is_some());
        assert!(
            record
                .writer_besides(2, &[p("/data/shared/.minecraft/mods")])
                .is_some()
        );
        assert_eq!(record.writer_besides(2, &[p("/data/clusters/two")]), None);
    }

    #[test]
    fn a_second_sandboxed_instance_counts_even_for_the_first() {
        let mut record = Record::default();
        record.note(1, &[p("/shared")]);
        assert!(record.note(3, &[p("/shared")]));
        assert_eq!(
            record.writer_besides(1, &[p("/shared")]),
            Some((p("/shared"), 3))
        );
    }
}
