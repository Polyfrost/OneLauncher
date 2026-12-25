use std::path::Path;

use oneclient_common::paths as common_paths;
use oneclient_common::strip_formatting;
use serde_json::Value;

pub const PACK_META: &str = "pack.mcmeta";
const PACK_ICON: &str = "pack.png";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PackMeta {
    pub description: Option<String>,
    pub icon: Option<Vec<u8>>,
}

#[tracing::instrument(level = "debug", fields(pack = %path.display()))]
pub async fn read_pack_meta(path: &Path) -> PackMeta {
    let Ok(stat) = polyio::stat(path).await else {
        return PackMeta::default();
    };

    let (meta, icon) = if stat.is_dir() {
        (
            read_capped(&path.join(PACK_META)).await,
            read_capped(&path.join(PACK_ICON)).await,
        )
    } else {
        match polyio::read_zip_file_entries(path, |name| name == PACK_META || name == PACK_ICON)
            .await
        {
            Ok(entries) => {
                let mut meta = None;
                let mut icon = None;
                for (name, bytes) in entries {
                    if name == PACK_META {
                        meta = Some(bytes);
                    } else {
                        icon = Some(bytes);
                    }
                }
                (meta, icon)
            }
            Err(err) => {
                tracing::debug!("could not read {}: {err}", path.display());
                (None, None)
            }
        }
    };

    PackMeta {
        description: meta.as_deref().and_then(parse_description),
        icon: icon.filter(|bytes| !bytes.is_empty()),
    }
}

async fn read_capped(path: &Path) -> Option<Vec<u8>> {
    if polyio::stat(path).await.ok()?.len() > polyio::MAX_ZIP_ENTRY_BYTES {
        return None;
    }
    polyio::read(path).await.ok()
}

pub async fn store_pack_icon(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }

    let mut hash = polyio::Sha1Stream::new();
    hash.update(bytes);
    let name = format!("{}.png", hash.finish());
    let dir = common_paths::local_icons_dir().ok()?;
    let target = dir.join(&name);
    if polyio::stat(&target).await.is_err() {
        polyio::create_dir_all(&dir).await.ok()?;
        polyio::write_atomic(&target, bytes).await.ok()?;
    }

    Some(format!("{}{name}", common_paths::LOCAL_IMAGE_SCHEME))
}

pub fn parse_description(raw: &[u8]) -> Option<String> {
    let raw = raw.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(raw);
    let meta: Value = serde_json::from_slice(raw).ok()?;
    let text = strip_formatting(&flatten_text(meta.get("pack")?.get("description")?));
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn flatten_text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Array(items) => items.iter().map(flatten_text).collect(),
        Value::Object(map) => {
            let mut out = map.get("text").map(flatten_text).unwrap_or_default();
            if let Some(extra) = map.get("extra") {
                out.push_str(&flatten_text(extra));
            }
            out
        }
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_lose_their_formatting() {
        assert_eq!(
            parse_description(
                r#"{"pack":{"pack_format":46,"description":"§bWater §7by §eptil"}}"#.as_bytes()
            ),
            Some("Water by ptil".to_string())
        );
        assert_eq!(
            parse_description(
                "\u{feff}{\"pack\":{\"description\":[{\"text\":\"§aa\"},{\"text\":\"b\",\"extra\":[\"c\"]}]}}"
                    .as_bytes()
            ),
            Some("abc".to_string())
        );
        assert_eq!(parse_description(br#"{"pack":{"description":"  "}}"#), None);
    }
}
