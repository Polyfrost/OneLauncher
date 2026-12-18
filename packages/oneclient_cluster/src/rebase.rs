use std::path::{Path, PathBuf};

const MAX_FILE_LEN: u64 = 1024 * 1024;

const TEXT_EXTENSIONS: &[&str] = &[
    "json",
    "json5",
    "jsonc",
    "toml",
    "properties",
    "txt",
    "cfg",
    "conf",
    "ini",
    "yml",
    "yaml",
    "snbt",
];

pub async fn rebase_config_paths(source: &Path, dest: &Path) -> Vec<PathBuf> {
    rebase(source, dest, true).await
}

pub async fn rebase_moved_config_paths(old_root: &Path, dest: &Path) -> Vec<PathBuf> {
    rebase(old_root, dest, false).await
}

async fn rebase(source: &Path, dest: &Path, only_copies: bool) -> Vec<PathBuf> {
    let (src, dst) = (source.to_path_buf(), dest.to_path_buf());
    let planned =
        match tokio::task::spawn_blocking(move || plan_rewrites(&src, &dst, only_copies)).await {
            Ok(planned) => planned,
            Err(err) => {
                tracing::warn!(error = %err, "could not rebase copied config paths");
                return Vec::new();
            }
        };

    let mut rewritten = Vec::new();
    for (target, text) in planned {
        match write_keeping_permissions(&target, &text).await {
            Ok(()) => rewritten.push(target),
            Err(err) => {
                tracing::warn!(file = %target.display(), error = %err, "could not rewrite config file");
            }
        }
    }
    if !rewritten.is_empty() {
        tracing::info!(
            count = rewritten.len(),
            "rebased absolute paths in copied config files"
        );
    }
    rewritten
}

async fn write_keeping_permissions(target: &Path, text: &str) -> Result<(), polyio::IOError> {
    let original = polyio::stat(target).await?.permissions();
    if original.readonly() {
        let mut writable = original.clone();
        #[allow(clippy::permissions_set_readonly_false)]
        writable.set_readonly(false);
        tokio::fs::set_permissions(target, writable).await.ok();
    }
    let written = polyio::write_atomic(target, text).await;
    tokio::fs::set_permissions(target, original).await.ok();
    written
}

fn plan_rewrites(source: &Path, dest: &Path, only_copies: bool) -> Vec<(PathBuf, String)> {
    let dest_config = dest.join("config");
    if !std::fs::symlink_metadata(&dest_config).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let pairs = replacements(source, dest);
    if pairs.is_empty() {
        return Vec::new();
    }
    let exists_in_dest = |first: &str| first.is_empty() || dest.join(first).exists();

    let source_config = source.join("config");
    let mut planned = Vec::new();
    for target in text_files(&dest_config) {
        let Ok(relative) = target.strip_prefix(&dest_config) else {
            continue;
        };
        let Ok(copied) = std::fs::read_to_string(&target) else {
            continue;
        };
        if only_copies
            && std::fs::read_to_string(source_config.join(relative))
                .ok()
                .as_deref()
                != Some(copied.as_str())
        {
            continue;
        }
        let mut updated = copied.clone();
        for (from, to) in &pairs {
            updated = replace_root(&updated, from, to, IGNORE_CASE, &exists_in_dest);
        }
        if updated != copied {
            planned.push((target, updated));
        }
    }
    planned
}

const IGNORE_CASE: bool = cfg!(any(windows, target_os = "macos"));

fn replacements(source: &Path, dest: &Path) -> Vec<(String, String)> {
    let dest = dunce::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
    let dest = trim_separator(&dest.to_string_lossy()).to_string();
    if dest.contains('"') {
        return Vec::new();
    }

    let mut sources = vec![source.to_path_buf()];
    let canonical = dunce::canonicalize(source).ok().or_else(|| {
        Some(
            dunce::canonicalize(source.parent()?)
                .ok()?
                .join(source.file_name()?),
        )
    });
    if let Some(canonical) = canonical {
        sources.push(canonical);
    }

    let mut pairs = Vec::new();
    for source in sources {
        let source = trim_separator(&source.to_string_lossy()).to_string();
        if source.is_empty() || Path::new(&lower(&dest)).starts_with(lower(&source)) {
            continue;
        }
        let mut push = |from: String, to: String| {
            if !pairs.iter().any(|(f, _)| *f == from) {
                pairs.push((from, to));
            }
        };
        if source.contains('\\') {
            let escaped = |path: &str| path.replace('\\', "\\\\");
            push(
                escaped(&source).replace(':', "\\:"),
                escaped(&dest).replace(':', "\\:"),
            );
            push(escaped(&source), escaped(&dest));
            push(source.replace('\\', "/"), dest.replace('\\', "/"));
        }
        push(source, dest.clone());
    }
    pairs.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
    pairs
}

fn lower(path: &str) -> String {
    if IGNORE_CASE {
        path.to_ascii_lowercase()
    } else {
        path.to_string()
    }
}

fn trim_separator(path: &str) -> &str {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() { path } else { trimmed }
}

fn replace_root(
    text: &str,
    from: &str,
    to: &str,
    ignore_case: bool,
    keep_target: &dyn Fn(&str) -> bool,
) -> String {
    let (haystack, needle) = if ignore_case {
        (text.to_ascii_lowercase(), from.to_ascii_lowercase())
    } else {
        (text.to_string(), from.to_string())
    };
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(found) = haystack[pos..].find(&needle) {
        let index = pos + found;
        let end = index + needle.len();
        let starts = text[..index].chars().next_back().is_none_or(|c| {
            matches!(c, '"' | '\'' | '=' | ':' | ',' | ';' | '[' | '(') || c.is_whitespace()
        });
        let ends = text[end..]
            .chars()
            .next()
            .is_none_or(|c| matches!(c, '/' | '\\' | '"' | '\'' | ',' | ';') || c.is_whitespace());
        let rewrite = starts && ends && keep_target(&first_component(&text[end..]));
        out.push_str(&text[pos..index]);
        out.push_str(if rewrite { to } else { &text[index..end] });
        pos = end;
    }
    out.push_str(&text[pos..]);
    out
}

fn first_component(rest: &str) -> String {
    let rest = rest.trim_start_matches(['/', '\\']);
    let end = rest
        .find(['/', '\\', '"', '\'', ',', ';', '\n', '\r'])
        .unwrap_or(rest.len());
    rest[..end].to_string()
}

fn text_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() {
                stack.push(path);
            } else if kind.is_file()
                && has_text_extension(&path)
                && entry.metadata().is_ok_and(|m| m.len() <= MAX_FILE_LEN)
            {
                files.push(path);
            }
        }
    }
    files
}

fn has_text_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| TEXT_EXTENSIONS.iter().any(|e| ext.eq_ignore_ascii_case(e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_roots_are_replaced() {
        let text = r#"{"a": "/home/u/.minecraft/schematics", "b": "/home/u/.minecraft2/x", "c": "/home/u/.minecraft", "d": "/backup/home/u/.minecraft/x"}"#;
        assert_eq!(
            replace_root(
                text,
                "/home/u/.minecraft",
                "/data/oneclient",
                false,
                &|_| true
            ),
            r#"{"a": "/data/oneclient/schematics", "b": "/home/u/.minecraft2/x", "c": "/data/oneclient", "d": "/backup/home/u/.minecraft/x"}"#
        );
        assert_eq!(
            replace_root(
                "dir=/home/u/.minecraft/x",
                "/home/u/.minecraft",
                "/data",
                false,
                &|_| true
            ),
            "dir=/data/x"
        );
    }

    #[test]
    fn case_only_matters_where_the_file_system_cares() {
        let text = r#"{"a": "c:\\users\\u\\.Minecraft\\schematics"}"#;
        let from = r"C:\\Users\\u\\.minecraft";
        let to = r"C:\\Data\\OneClient";
        assert_eq!(
            replace_root(text, from, to, true, &|_| true),
            r#"{"a": "C:\\Data\\OneClient\\schematics"}"#
        );
        assert_eq!(replace_root(text, from, to, false, &|_| true), text);
    }

    #[test]
    fn windows_paths_are_matched_escaped_and_plain() {
        let pairs = replacements(
            Path::new(r"C:\Users\u\AppData\Roaming\.minecraft"),
            Path::new(r"C:\Users\u\AppData\Roaming\Polyfrost\OneClient\.minecraft"),
        );
        let mut text = r#"{"last_directories": {"schematic_load": "C:\\Users\\u\\AppData\\Roaming\\.minecraft\\schematics", "x": "C:/Users/u/AppData/Roaming/.minecraft/x"}}"#.to_string();
        for (from, to) in &pairs {
            text = replace_root(&text, from, to, true, &|_| true);
        }
        assert_eq!(
            text,
            r#"{"last_directories": {"schematic_load": "C:\\Users\\u\\AppData\\Roaming\\Polyfrost\\OneClient\\.minecraft\\schematics", "x": "C:/Users/u/AppData/Roaming/Polyfrost/OneClient/.minecraft/x"}}"#
        );
    }

    #[test]
    fn windows_properties_paths_are_matched() {
        let pairs = replacements(
            Path::new(r"C:\Users\u\.minecraft"),
            Path::new(r"C:\Data\OneClient"),
        );
        let mut text = r"schematics=C\:\\Users\\u\\.minecraft\\schematics".to_string();
        for (from, to) in &pairs {
            text = replace_root(&text, from, to, true, &|_| true);
        }
        assert_eq!(text, r"schematics=C\:\\Data\\OneClient\\schematics");
    }

    #[test]
    fn paths_into_folders_missing_from_the_destination_are_kept() {
        let text = r#"{"a": "/old/schematics/x", "b": "/old/replay_videos", "c": "/old"}"#;
        let copied = |first: &str| first.is_empty() || first == "schematics";
        assert_eq!(
            replace_root(text, "/old", "/new", false, &copied),
            r#"{"a": "/new/schematics/x", "b": "/old/replay_videos", "c": "/new"}"#
        );
    }

    #[test]
    fn a_destination_inside_the_source_is_left_alone() {
        assert!(
            replacements(
                Path::new("/data/.minecraft"),
                Path::new("/data/.minecraft/sub")
            )
            .is_empty()
        );
        assert!(!replacements(Path::new("/data/game"), Path::new("/data/game2")).is_empty());
    }

    #[test]
    fn a_destination_that_needs_escaping_is_left_alone() {
        assert!(replacements(Path::new("/data/game"), Path::new("/data/\"quoted\"")).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn linked_config_folders_are_rewritten_in_the_copy_only() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let linked = polyio::tempdir().await.expect("linked dir");
        let (src, dst, linked) = (src.dir_path(), dst.dir_path(), linked.dir_path());
        let src_root = dunce::canonicalize(src).unwrap();
        let dst_root = dunce::canonicalize(dst).unwrap();
        let json = serde_json::json!({ "dir": src_root.join("schematics") }).to_string();

        std::fs::write(linked.join("litematica.json"), &json).unwrap();
        std::fs::create_dir_all(src.join("config")).unwrap();
        std::os::unix::fs::symlink(linked, src.join("config/litematica")).unwrap();
        std::fs::create_dir_all(dst.join("config/litematica")).unwrap();
        std::fs::create_dir_all(dst.join("schematics")).unwrap();
        std::fs::write(dst.join("config/litematica/litematica.json"), &json).unwrap();

        let rewritten = rebase_config_paths(src, dst).await;

        assert_eq!(
            rewritten,
            vec![dst.join("config/litematica/litematica.json")]
        );
        let rebased: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&rewritten[0]).unwrap()).unwrap();
        assert_eq!(
            rebased["dir"],
            dst_root.join("schematics").to_string_lossy().as_ref()
        );
        assert_eq!(
            std::fs::read_to_string(linked.join("litematica.json")).unwrap(),
            json
        );
    }

    #[tokio::test]
    async fn only_copied_config_files_are_rewritten() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let (src, dst) = (src.dir_path(), dst.dir_path());
        let src_root = dunce::canonicalize(src).unwrap();
        let dst_root = dunce::canonicalize(dst).unwrap();
        let old_dir = src_root.join("schematics").to_string_lossy().into_owned();
        polyio::create_dir_all(dst.join("schematics"))
            .await
            .unwrap();

        let litematica = "config/litematica/litematica_default.json";
        let json =
            serde_json::json!({ "last_directories": { "schematic_load": old_dir } }).to_string();
        let edited = "config/edited.json";
        let own = "config/own.json";
        let binary = "config/schem.litematic";
        let outside = "options.txt";
        for (path, source, dest) in [
            (litematica, json.as_str(), json.as_str()),
            (edited, json.as_str(), &*format!("{json} ")),
            (binary, old_dir.as_str(), old_dir.as_str()),
            (outside, old_dir.as_str(), old_dir.as_str()),
        ] {
            for (root, text) in [(src, source), (dst, dest)] {
                polyio::create_dir_all(root.join(path).parent().unwrap())
                    .await
                    .unwrap();
                polyio::write(root.join(path), text.as_bytes().to_vec())
                    .await
                    .unwrap();
            }
        }
        polyio::write(dst.join(own), json.clone()).await.unwrap();
        let before = |root: &Path, path: &str| std::fs::read_to_string(root.join(path)).unwrap();
        let untouched = [
            (src.to_path_buf(), litematica, before(src, litematica)),
            (src.to_path_buf(), edited, before(src, edited)),
            (dst.to_path_buf(), edited, before(dst, edited)),
            (dst.to_path_buf(), own, before(dst, own)),
            (dst.to_path_buf(), binary, before(dst, binary)),
            (dst.to_path_buf(), outside, before(dst, outside)),
        ];

        let rewritten = rebase_config_paths(src, dst).await;

        assert_eq!(rewritten, vec![dst.join(litematica)]);
        let rebased: serde_json::Value = serde_json::from_str(&before(dst, litematica)).unwrap();
        assert_eq!(
            rebased["last_directories"]["schematic_load"],
            dst_root.join("schematics").to_string_lossy().as_ref()
        );
        for (root, path, text) in untouched {
            assert_eq!(
                before(&root, path),
                text,
                "{path} in {} changed",
                root.display()
            );
        }
    }

    #[tokio::test]
    async fn read_only_copies_are_rewritten_and_stay_read_only() {
        let src = polyio::tempdir().await.expect("src dir");
        let dst = polyio::tempdir().await.expect("dst dir");
        let (src, dst) = (src.dir_path(), dst.dir_path());
        let src_root = dunce::canonicalize(src).unwrap();
        let dst_root = dunce::canonicalize(dst).unwrap();
        let json = serde_json::json!({ "dir": src_root.join("schematics") }).to_string();
        for root in [src, dst] {
            std::fs::create_dir_all(root.join("config")).unwrap();
            std::fs::write(root.join("config/litematica.json"), &json).unwrap();
        }
        std::fs::create_dir_all(dst.join("schematics")).unwrap();
        let target = dst.join("config/litematica.json");
        let mut perms = std::fs::metadata(&target).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&target, perms).unwrap();

        let rewritten = rebase_config_paths(src, dst).await;

        assert_eq!(rewritten, vec![target.clone()]);
        let rebased: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert_eq!(
            rebased["dir"],
            dst_root.join("schematics").to_string_lossy().as_ref()
        );
        assert!(std::fs::metadata(&target).unwrap().permissions().readonly());
    }

    #[tokio::test]
    async fn moved_configs_are_rewritten_without_a_source_to_compare() {
        let dst = polyio::tempdir().await.expect("dst dir");
        let dst = dst.dir_path();
        let dst_root = dunce::canonicalize(dst).unwrap();
        let old_root = dst_root.with_file_name("moved-away");
        let json = serde_json::json!({
            "dir": old_root.join("schematics"),
            "replays": old_root.join("replay_videos"),
        })
        .to_string();
        std::fs::create_dir_all(dst.join("config")).unwrap();
        std::fs::create_dir_all(dst.join("schematics")).unwrap();
        std::fs::write(dst.join("config/litematica.json"), &json).unwrap();

        assert!(rebase_config_paths(&old_root, dst).await.is_empty());
        let rewritten = rebase_moved_config_paths(&old_root, dst).await;

        assert_eq!(rewritten, vec![dst.join("config/litematica.json")]);
        let rebased: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&rewritten[0]).unwrap()).unwrap();
        assert_eq!(
            rebased["dir"],
            dst_root.join("schematics").to_string_lossy().as_ref()
        );
        assert_eq!(
            rebased["replays"],
            old_root.join("replay_videos").to_string_lossy().as_ref()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_rename_through_a_symlink_rewrites_the_canonical_old_path() {
        let tmp = polyio::tempdir().await.expect("tmp dir");
        let real = tmp.dir_path().join("real");
        let alias = tmp.dir_path().join("alias");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let (old, new) = (alias.join("old"), alias.join("new"));
        std::fs::create_dir_all(old.join("config")).unwrap();
        std::fs::create_dir_all(old.join("schematics")).unwrap();
        let canonical_old = dunce::canonicalize(&old).unwrap();
        let json = serde_json::json!({ "dir": canonical_old.join("schematics") }).to_string();
        std::fs::write(old.join("config/litematica.json"), &json).unwrap();
        std::fs::rename(&old, &new).unwrap();

        assert_eq!(rebase_moved_config_paths(&old, &new).await.len(), 1);
        let rebased: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(new.join("config/litematica.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            rebased["dir"],
            dunce::canonicalize(&new)
                .unwrap()
                .join("schematics")
                .to_string_lossy()
                .as_ref()
        );
    }
}
