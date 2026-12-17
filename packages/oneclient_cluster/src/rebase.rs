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

pub async fn rebase_config_paths(source: &Path, dest: &Path) {
    let source = source.to_path_buf();
    let dest = dest.to_path_buf();
    let result = tokio::task::spawn_blocking(move || rebase_blocking(&source, &dest)).await;
    match result {
        Ok(rewritten) if rewritten.is_empty() => {}
        Ok(rewritten) => {
            tracing::info!(
                count = rewritten.len(),
                "rebased absolute paths in copied config files"
            );
        }
        Err(err) => tracing::warn!(error = %err, "could not rebase copied config paths"),
    }
}

fn rebase_blocking(source: &Path, dest: &Path) -> Vec<PathBuf> {
    let dest_config = dest.join("config");
    if !std::fs::symlink_metadata(&dest_config).is_ok_and(|m| m.is_dir()) {
        return Vec::new();
    }
    let pairs = replacements(source, dest);
    if pairs.is_empty() {
        return Vec::new();
    }

    let source_config = source.join("config");
    let mut rewritten = Vec::new();
    for target in text_files(&dest_config) {
        let Ok(relative) = target.strip_prefix(&dest_config) else {
            continue;
        };
        let Ok(copied) = std::fs::read_to_string(&target) else {
            continue;
        };
        if std::fs::read_to_string(source_config.join(relative))
            .ok()
            .as_deref()
            != Some(copied.as_str())
        {
            continue;
        }
        let mut updated = copied.clone();
        for (from, to) in &pairs {
            updated = replace_root(&updated, from, to, IGNORE_CASE);
        }
        if updated == copied {
            continue;
        }
        match std::fs::write(&target, updated) {
            Ok(()) => rewritten.push(target),
            Err(err) => {
                tracing::debug!(file = %target.display(), error = %err, "could not rewrite config file");
            }
        }
    }
    rewritten
}

const IGNORE_CASE: bool = cfg!(any(windows, target_os = "macos"));

fn replacements(source: &Path, dest: &Path) -> Vec<(String, String)> {
    let dest = dunce::canonicalize(dest).unwrap_or_else(|_| dest.to_path_buf());
    let dest = trim_separator(&dest.to_string_lossy()).to_string();
    if dest.contains('"') {
        return Vec::new();
    }

    let mut sources = vec![source.to_path_buf()];
    if let Ok(canonical) = dunce::canonicalize(source) {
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
            push(source.replace('\\', "\\\\"), dest.replace('\\', "\\\\"));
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

fn replace_root(text: &str, from: &str, to: &str, ignore_case: bool) -> String {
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
        let boundary = starts && ends;
        out.push_str(&text[pos..index]);
        out.push_str(if boundary { to } else { &text[index..end] });
        pos = end;
    }
    out.push_str(&text[pos..]);
    out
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
            replace_root(text, "/home/u/.minecraft", "/data/oneclient", false),
            r#"{"a": "/data/oneclient/schematics", "b": "/home/u/.minecraft2/x", "c": "/data/oneclient", "d": "/backup/home/u/.minecraft/x"}"#
        );
        assert_eq!(
            replace_root(
                "dir=/home/u/.minecraft/x",
                "/home/u/.minecraft",
                "/data",
                false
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
            replace_root(text, from, to, true),
            r#"{"a": "C:\\Data\\OneClient\\schematics"}"#
        );
        assert_eq!(replace_root(text, from, to, false), text);
    }

    #[test]
    fn windows_paths_are_matched_escaped_and_plain() {
        let pairs = replacements(
            Path::new(r"C:\Users\u\AppData\Roaming\.minecraft"),
            Path::new(r"C:\Users\u\AppData\Roaming\Polyfrost\OneClient\.minecraft"),
        );
        let mut text = r#"{"last_directories": {"schematic_load": "C:\\Users\\u\\AppData\\Roaming\\.minecraft\\schematics", "x": "C:/Users/u/AppData/Roaming/.minecraft/x"}}"#.to_string();
        for (from, to) in &pairs {
            text = replace_root(&text, from, to, true);
        }
        assert_eq!(
            text,
            r#"{"last_directories": {"schematic_load": "C:\\Users\\u\\AppData\\Roaming\\Polyfrost\\OneClient\\.minecraft\\schematics", "x": "C:/Users/u/AppData/Roaming/Polyfrost/OneClient/.minecraft/x"}}"#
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
        std::fs::write(dst.join("config/litematica/litematica.json"), &json).unwrap();

        let rewritten = rebase_blocking(src, dst);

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

        let rewritten = rebase_blocking(src, dst);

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
}
