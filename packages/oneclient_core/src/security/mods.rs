//! Mods published on neither Modrinth nor CurseForge.
//!
//! Most account stealers spread as jars passed around outside the mod sites,
//! often a popular mod rebuilt with a stealer inside, which no longer matches
//! any file the sites publish. So each launch looks up the jars the game
//! loads by hash, in the background, and lists the ones neither site has.
//! Mods built locally land here too, so this tells rather than blocks.
//! Answers are kept by hash: a published jar is looked up once, an
//! unpublished one again after a day, and each is told about once.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use oneclient_broker::{Activity, ActivityKind};
use oneclient_content::packages::FileIdentity;
use serde::{Deserialize, Serialize};

use crate::migration::launchers::{ModJar, hash_mod_files, list_mod_files};
use crate::state::LauncherState;

/// An unpublished jar is looked up again after this long: it may have been
/// published since
const RECHECK_SECS: u64 = 24 * 60 * 60;
/// Names in the notification; the rest are in the activity log
const NAMED: usize = 5;

#[derive(Debug, Default, Serialize, Deserialize)]
struct Checked {
    #[serde(default)]
    jars: HashMap<String, Check>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Check {
    published: bool,
    /// Unix seconds
    checked: u64,
    /// The user was told it isn't published
    #[serde(default)]
    told: bool,
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn file() -> oneclient_common::PathsResult<PathBuf> {
    Ok(super::security_dir()?.join("mod-checks.json"))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The jars to look up: not known yet, or unpublished and due again
fn due<'a>(jars: &'a [ModJar], checked: &Checked, now: u64) -> Vec<&'a ModJar> {
    jars.iter()
        .filter(|jar| match checked.jars.get(&jar.hash) {
            Some(check) => !check.published && now.saturating_sub(check.checked) >= RECHECK_SECS,
            None => true,
        })
        .collect()
}

/// Looks up the enabled jars in the mods folders of `game_dirs` and tells
/// the user about those neither site publishes. Runs alongside the game
pub(crate) async fn check_mods(
    state: Arc<LauncherState>,
    cluster_id: i64,
    cluster_name: String,
    game_dirs: Vec<PathBuf>,
) {
    let mut files = Vec::new();
    for dir in &game_dirs {
        files.extend(list_mod_files(dir).await);
    }
    let jars: Vec<ModJar> = hash_mod_files(files)
        .await
        .into_iter()
        .filter(|jar| jar.enabled)
        .collect();
    if jars.is_empty() {
        return;
    }

    let Ok(path) = file() else { return };
    let _guard = LOCK.lock().await;
    let mut checked: Checked = polyio::read_json(&path).await.unwrap_or_default();
    let now = now();
    let pending = due(&jars, &checked, now);
    if !pending.is_empty() {
        let identities: Vec<FileIdentity> = pending
            .iter()
            .map(|jar| FileIdentity {
                cf_fingerprint: jar.cf_fingerprint,
                ..FileIdentity::from_sha1(&jar.hash)
            })
            .collect();
        let content = state.services.content();
        match content
            .providers
            .lookup_versions_checked(&identities, &content)
            .await
        {
            Ok((found, complete)) => {
                for jar in &pending {
                    let published = found.contains_key(&jar.hash);
                    // a site that couldn't be asked can't say it's missing
                    if !published && !complete {
                        continue;
                    }
                    let told = checked.jars.get(&jar.hash).is_some_and(|c| c.told);
                    checked.jars.insert(
                        jar.hash.clone(),
                        Check {
                            published,
                            checked: now,
                            told,
                        },
                    );
                }
            }
            Err(err) => tracing::debug!("could not look up the game's mods: {err}"),
        }
    }

    let unpublished: Vec<&ModJar> = jars
        .iter()
        .filter(|jar| checked.jars.get(&jar.hash).is_some_and(|c| !c.published))
        .collect();
    let mut new = Vec::new();
    for jar in &unpublished {
        // the file's own name: shared game folders keep each instance's
        // mods in a folder of their own
        let shown = jar
            .path
            .file_name()
            .map_or_else(|| jar.name.clone(), |n| n.to_string_lossy().into_owned());
        state.security.push(Activity::now(
            cluster_id,
            ActivityKind::UnpublishedMod {
                file: shown.clone(),
            },
        ));
        if let Some(check) = checked.jars.get_mut(&jar.hash)
            && !check.told
        {
            check.told = true;
            new.push(shown);
        }
    }
    if let Err(err) = polyio::write_json_atomic(&path, &checked).await {
        tracing::warn!("could not save the mod checks: {err}");
    }
    drop(_guard);

    if !new.is_empty() {
        let mut names = new
            .iter()
            .take(NAMED)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        if new.len() > NAMED {
            names.push_str(&format!(" and {} more", new.len() - NAMED));
        }
        state
            .services
            .events
            .notify(format!("Mods from outside Modrinth and CurseForge in {cluster_name}"))
            .body(format!(
                "{names} match no file on Modrinth or CurseForge. Most account stealers spread this way, often as a popular mod rebuilt with a stealer inside. Keep them only if you trust where they came from, or built them yourself."
            ))
            .error()
            .send();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jar(hash: &str) -> ModJar {
        ModJar {
            path: PathBuf::from(format!("mods/{hash}.jar")),
            name: format!("{hash}.jar"),
            enabled: true,
            hash: hash.into(),
            cf_fingerprint: None,
        }
    }

    #[test]
    fn published_jars_are_looked_up_once_and_unpublished_daily() {
        let jars = [jar("new"), jar("published"), jar("fresh"), jar("stale")];
        let mut checked = Checked::default();
        let check = |published, checked| Check {
            published,
            checked,
            told: false,
        };
        checked.jars.insert("published".into(), check(true, 0));
        checked.jars.insert("fresh".into(), check(false, 1_000_000));
        checked.jars.insert("stale".into(), check(false, 0));

        let names: Vec<&str> = due(&jars, &checked, 1_000_000 + 60)
            .iter()
            .map(|j| j.hash.as_str())
            .collect();
        assert_eq!(names, ["new", "stale"]);
    }
}
