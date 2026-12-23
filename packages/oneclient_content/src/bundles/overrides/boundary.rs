//! Bundle paths are relative to an instance, but a player can redirect a
//! subfolder between install, update and removal. Check the existing prefix
//! even when the final file or its immediate parent does not yet exist.

use super::*;

/// Check each redirect, including dangling links. An internal link is fine.
pub(super) async fn local(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return false;
    };
    let mut current = root.to_owned();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return false;
        };
        current.push(name);
        match tokio::fs::symlink_metadata(&current).await {
            Ok(meta) if meta.file_type().is_symlink() => {
                let (Ok(target), Ok(anchor)) = (
                    tokio::fs::canonicalize(&current).await,
                    tokio::fs::canonicalize(root).await,
                ) else {
                    return false;
                };
                if !target.starts_with(anchor) {
                    return false;
                }
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return true,
            Err(_) => return false,
        }
    }
    true
}

pub(super) async fn lock_path(root: &Path) -> ContentResult<PathBuf> {
    let path = root.join(LOCK_REL_PATH);
    if !local(root, &path).await {
        return Err(std::io::Error::other(
            "The bundle override lock is outside the instance or inaccessible",
        )
        .into());
    }
    Ok(path)
}

pub(super) async fn local_merge(root: &Path, rel: &str, bundle: &str) -> bool {
    let dir = merged_dir(root, rel);
    local(root, &root.join(polyio::sanitize_path(rel))).await
        && local(root, &dir.join(MERGED_TARGET)).await
        && local(root, &dir.join(MERGED_BASE)).await
        && local(root, &merge_part_path(root, rel, bundle)).await
}
