use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use oneclient_content::bundles::BUNDLE_APPLY_BUDGET;
use oneclient_db::dao::cluster_bisect;
use oneclient_db::dao::cluster_flag::{self as flag_dao, ClusterFlag};
use oneclient_events::{Choice, GroupedProgressSession, Prompt, Signal};
use serde::{Deserialize, Serialize};

use super::ModpackCluster;
use super::modpack::{FetchedModpack, apply_modpack, download_modpack, fetch_modpack};
use crate::LauncherResult;
use crate::game::{UPDATE_CHECK_BUDGET, update_budget};
use crate::state::LauncherState;

const BACKGROUND_CHECK_BUDGET: Duration = Duration::from_secs(30);

/// The pack gets several builds a day, so without this nearly every launch would ask
const QUIET_PERIOD: TimeDelta = TimeDelta::days(3);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct FoundUpdate {
    /// The pack this was found for, so an update applied elsewhere makes it void
    installed_hash: String,
    installed_name: String,
    installed_published: Option<DateTime<Utc>>,
    version_id: String,
    name: String,
    declined_at: Option<DateTime<Utc>>,
    /// Set while the pack is being changed, so an update that stopped halfway is offered again
    #[serde(default)]
    unfinished: bool,
}

impl FoundUpdate {
    fn is_quiet(&self, now: DateTime<Utc>) -> bool {
        let mut recent = [self.installed_published, self.declined_at]
            .into_iter()
            .flatten();
        !self.unfinished && recent.any(|at| now.signed_duration_since(at).abs() < QUIET_PERIOD)
    }
}

pub enum ModpackUpdateOffer {
    Nothing,
    Declined,
    CheckFailed,
    Updated {
        updated: Box<ModpackCluster>,
        version_id: String,
    },
    /// The instance is as it was and can start
    NotApplied(String),
    /// Part of the new version is in, so the game must not start
    Interrupted(String),
}

#[derive(Clone, Copy)]
pub struct ModpackUpdateText {
    pub title: fn() -> String,
    pub body: fn(&str, &str) -> String,
    pub update: fn() -> String,
    pub not_now: fn() -> String,
    pub progress: fn() -> String,
    pub unfinished_title: fn() -> String,
    pub unfinished_body: fn(&str) -> String,
    pub slow_title: fn() -> String,
    pub slow_body: fn() -> String,
    pub wait: fn() -> String,
    pub play: fn() -> String,
}

impl ModpackUpdateText {
    pub const ENGLISH: Self = Self {
        title: || "OneClient modpack update".to_string(),
        body: |latest, current| {
            format!(
                "{latest} is out and this instance is on {current}. \
                 Mods you removed stay removed and configs you edited are kept."
            )
        },
        update: || "Update".to_string(),
        not_now: || "Not now".to_string(),
        progress: || "Updating modpack".to_string(),
        unfinished_title: || "Modpack update did not finish".to_string(),
        unfinished_body: |latest| {
            format!(
                "The update to {latest} stopped partway, so this instance has mods from two versions and may crash. \
                 Update again to finish it."
            )
        },
        slow_title: || "Mod updates are still downloading".to_string(),
        slow_body: || {
            "You can keep waiting, or play now with your current mods. \
             If you play now, OneClient tries again the next time you launch."
                .to_string()
        },
        wait: || "Keep waiting".to_string(),
        play: || "Play now".to_string(),
    };
}

async fn cached_update(
    state: &LauncherState,
    cluster_id: i64,
) -> LauncherResult<Option<FoundUpdate>> {
    let cached = flag_dao::get(&state.services.db, cluster_id, ClusterFlag::ModpackUpdate).await?;
    let Some(found) = cached.and_then(|raw| serde_json::from_str::<FoundUpdate>(&raw).ok()) else {
        return Ok(None);
    };
    let cluster = state.clusters.get(cluster_id).await?;
    Ok((cluster.linked_modpack_hash.as_deref() == Some(&found.installed_hash)).then_some(found))
}

async fn cache_update(
    state: &LauncherState,
    cluster_id: i64,
    found: Option<&FoundUpdate>,
) -> LauncherResult<()> {
    let db = &state.services.db;
    match found.and_then(|found| serde_json::to_string(found).ok()) {
        Some(raw) => {
            flag_dao::set(db, cluster_id, ClusterFlag::ModpackUpdate, Some(&raw)).await?;
        }
        None => flag_dao::clear(db, cluster_id, ClusterFlag::ModpackUpdate).await?,
    }
    Ok(())
}

async fn look_up(state: &LauncherState, cluster_id: i64) -> LauncherResult<Option<FoundUpdate>> {
    let content = state.services.content();
    let newer = oneclient_content::modpacks::newer_oneclient_pack(cluster_id, &content).await?;
    let installed_hash = state.clusters.get(cluster_id).await?.linked_modpack_hash;
    let previous = cached_update(state, cluster_id).await?;
    let found = match (newer, installed_hash) {
        (Some((current, latest)), Some(installed_hash)) => Some(FoundUpdate {
            unfinished: previous
                .as_ref()
                .is_some_and(|previous| previous.unfinished),
            declined_at: previous.and_then(|previous| previous.declined_at),
            installed_hash,
            installed_published: current.published(),
            installed_name: current.name,
            version_id: latest.version_id,
            name: latest.name,
        }),
        _ => previous.filter(|previous| previous.unfinished),
    };
    cache_update(state, cluster_id, found.as_ref()).await?;
    Ok(found)
}

async fn look_up_within(
    state: &LauncherState,
    cluster_id: i64,
    budget: Duration,
) -> Result<Option<FoundUpdate>, String> {
    match tokio::time::timeout(budget, look_up(state, cluster_id)).await {
        Ok(Ok(found)) => Ok(found),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_elapsed) => Err("Modrinth did not answer in time".to_string()),
    }
}

/// Remembers a newer build for the next launch to offer, so no launch waits on it
pub async fn refresh_modpack_update(state: Arc<LauncherState>, cluster_id: i64) {
    if let Err(err) = look_up_within(&state, cluster_id, BACKGROUND_CHECK_BUDGET).await {
        tracing::debug!(cluster_id, error = %err, "could not check for a newer OneClient modpack");
    }
}

/// Offers what [`refresh_modpack_update`] found last time, at most every few
/// days. A `manual` check asks Modrinth and always offers
pub async fn offer_modpack_update(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    manual: bool,
    text: &ModpackUpdateText,
) -> ModpackUpdateOffer {
    match cluster_bisect::is_active(&state.services.db, cluster_id).await {
        Ok(false) => {}
        _ => return ModpackUpdateOffer::Nothing,
    }

    let found = if manual {
        look_up_within(state, cluster_id, update_budget(true, UPDATE_CHECK_BUDGET)).await
    } else {
        cached_update(state, cluster_id)
            .await
            .map_err(|err| err.to_string())
    };
    let found = match found {
        Ok(Some(found)) => found,
        Ok(None) => return ModpackUpdateOffer::Nothing,
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "could not check for a newer OneClient modpack");
            return ModpackUpdateOffer::CheckFailed;
        }
    };

    if !manual && found.is_quiet(Utc::now()) {
        return ModpackUpdateOffer::Nothing;
    }
    match ask(state, &found, text).await {
        Some(true) => {}
        Some(false) => {
            let declined = FoundUpdate {
                declined_at: Some(Utc::now()),
                ..found
            };
            if let Err(err) = cache_update(state, cluster_id, Some(&declined)).await {
                tracing::warn!(cluster_id, error = %err, "could not record the declined modpack update");
            }
            return ModpackUpdateOffer::Declined;
        }
        None => return ModpackUpdateOffer::Declined,
    }

    let not_applied = if found.unfinished {
        ModpackUpdateOffer::Interrupted
    } else {
        ModpackUpdateOffer::NotApplied
    };
    // The remembered build can be days old
    let found = if manual {
        found
    } else {
        match look_up_within(state, cluster_id, UPDATE_CHECK_BUDGET).await {
            Ok(Some(found)) => found,
            Ok(None) => return ModpackUpdateOffer::Nothing,
            Err(err) => return not_applied(err),
        }
    };

    let mut download = tokio::spawn(download(Arc::clone(state), cluster_id, found.clone(), *text));
    let fetched = loop {
        let budget = update_budget(manual, BUNDLE_APPLY_BUDGET);
        match tokio::time::timeout(budget, &mut download).await {
            Ok(Ok(Ok(fetched))) => break fetched,
            Ok(Ok(Err(err))) => return not_applied(err),
            Ok(Err(err)) => return not_applied(err.to_string()),
            Err(_elapsed) if keep_waiting(state, text).await => {}
            Err(_elapsed) => return ModpackUpdateOffer::Declined,
        }
    };

    let session = GroupedProgressSession::start(&state.services.events, (text.progress)());
    let offer = apply(state, cluster_id, found, &fetched, &session).await;
    session.finish();
    state.services.events.signal(Signal::ClustersChanged);
    offer
}

/// Fetches every file first, so a bad connection never leaves the pack half updated
async fn download(
    state: Arc<LauncherState>,
    cluster_id: i64,
    found: FoundUpdate,
    text: ModpackUpdateText,
) -> Result<FetchedModpack, String> {
    let session = GroupedProgressSession::start(&state.services.events, (text.progress)());
    let fetched = async {
        let fetched = fetch_modpack(&state, cluster_id, &found.version_id, Some(&session))
            .await
            .map_err(|err| err.to_string())?;
        let failed = download_modpack(&state, cluster_id, &fetched, Some(&session))
            .await
            .map_err(|err| err.to_string())?;
        if failed.is_empty() {
            Ok(fetched)
        } else {
            Err(format!("Could not download {}", failed.join(", ")))
        }
    }
    .await;
    session.finish();
    fetched
}

async fn apply(
    state: &Arc<LauncherState>,
    cluster_id: i64,
    found: FoundUpdate,
    fetched: &FetchedModpack,
    session: &GroupedProgressSession,
) -> ModpackUpdateOffer {
    let mut started = FoundUpdate {
        unfinished: true,
        ..found
    };
    if let Err(err) = cache_update(state, cluster_id, Some(&started)).await {
        return ModpackUpdateOffer::NotApplied(err.to_string());
    }
    let updated = match apply_modpack(state, cluster_id, fetched, Some(session)).await {
        Ok(updated) => updated,
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "the OneClient modpack update stopped halfway");
            return ModpackUpdateOffer::Interrupted(err.to_string());
        }
    };
    if !updated.report.failed.is_empty()
        && let Some(hash) = updated.cluster.linked_modpack_hash.clone()
    {
        started.installed_hash = hash;
        if let Err(err) = cache_update(state, cluster_id, Some(&started)).await {
            tracing::warn!(cluster_id, error = %err, "could not record the unfinished modpack update");
        }
    }
    ModpackUpdateOffer::Updated {
        updated: Box::new(updated),
        version_id: started.version_id,
    }
}

/// `None` when nobody answered, such as a CLI launch without a terminal
async fn ask(state: &LauncherState, found: &FoundUpdate, text: &ModpackUpdateText) -> Option<bool> {
    let (title, body) = if found.unfinished {
        ((text.unfinished_title)(), (text.unfinished_body)(&found.name))
    } else {
        (
            (text.title)(),
            (text.body)(&found.name, &found.installed_name),
        )
    };
    let prompt = Prompt::new(title, body)
        .option(Choice::primary("modpack.update", (text.update)()), true)
        .option(Choice::new("modpack.not_now", (text.not_now)()), false);
    answer(state, prompt).await
}

async fn keep_waiting(state: &LauncherState, text: &ModpackUpdateText) -> bool {
    let prompt = Prompt::new((text.slow_title)(), (text.slow_body)())
        .option(Choice::primary("wait", (text.wait)()), true)
        .option(Choice::new("play", (text.play)()), false);
    answer(state, prompt).await.unwrap_or(false)
}

async fn answer(state: &LauncherState, prompt: Prompt<bool>) -> Option<bool> {
    match state.services.events.ask(prompt).await {
        Ok(chosen) => chosen.map(|chosen| chosen.value),
        Err(err) => {
            tracing::warn!(error = %err, "modpack update prompt failed");
            None
        }
    }
}
