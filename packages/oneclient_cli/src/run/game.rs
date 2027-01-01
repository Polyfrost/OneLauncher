use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::Args;
use oneclient_core::busy::{self, LaunchClaim};
use oneclient_core::{Cluster, LauncherState};
use oneclient_events::{Choice, GameEvent, LaunchStage, Prompt};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;

use super::{Host, clusters_changed, find_account, find_cluster, logs};
use crate::Output;
use crate::ipc::{self, IpcCommand};
use crate::output::{bold, dim, good, table};

#[derive(Debug, Clone, Args, Serialize, Deserialize)]
pub struct LaunchArgs {
    #[arg(skip)]
    pub cluster: Option<String>,
    #[arg(skip)]
    pub last: bool,
    /// Account to play with instead of the default one
    #[arg(long)]
    pub account: Option<String>,
    /// Return once the game has started instead of waiting for it to close
    #[arg(short, long)]
    pub detach: bool,
    /// Print the game output while waiting
    #[arg(short, long, conflicts_with = "detach")]
    pub logs: bool,
}

#[derive(Debug, Clone, Args, Serialize, Deserialize)]
pub struct StopArgs {
    /// Cluster id, folder name or name
    #[arg(required_unless_present = "all")]
    pub cluster: Option<String>,
    /// Stop every running game
    #[arg(long, conflicts_with = "cluster")]
    pub all: bool,
}

async fn launch_target(state: &LauncherState, args: &LaunchArgs) -> anyhow::Result<Cluster> {
    match &args.cluster {
        Some(query) => find_cluster(state, query).await,
        None => {
            let mut clusters = state.clusters.list().await?;
            clusters.sort_by(oneclient_cluster::compare_recent_activity);
            clusters
                .into_iter()
                .next()
                .context("there are no clusters to launch")
        }
    }
}

/// How long the app gets to start a forwarded launch before it counts as
/// refused, it refuses with a notification of its own and no launch event
const APP_LAUNCH_START: Duration = Duration::from_secs(10);
/// The core ends a failed launch with `Exited` and the app's failure message
/// follows it
const FAILURE_GRACE: Duration = Duration::from_secs(2);

/// Waits for a launch the app runs: Ok once the game is running, the app's
/// message when it fails. Answers to the app's dialogs have no time limit
async fn follow_app_launch(
    launches: &mut tokio::sync::broadcast::Receiver<GameEvent>,
    cluster_id: i64,
    start_limit: Duration,
) -> anyhow::Result<()> {
    use tokio::sync::broadcast::error::RecvError;

    let mut limit = Some(start_limit);
    let mut exited = false;
    loop {
        let event = match limit {
            Some(limit) => match tokio::time::timeout(limit, launches.recv()).await {
                Ok(event) => event,
                Err(_) if exited => bail!("the launch was cancelled in OneClient"),
                Err(_) => bail!("OneClient did not start the launch, see its window for why"),
            },
            None => launches.recv().await,
        };
        match event {
            Ok(GameEvent::Stage {
                cluster_id: id,
                stage,
            }) if id == cluster_id => match stage {
                LaunchStage::Running => return Ok(()),
                LaunchStage::Exited => {
                    exited = true;
                    limit = Some(FAILURE_GRACE);
                }
                _ => limit = None,
            },
            Ok(GameEvent::Failed {
                cluster_id: id,
                message,
            }) if id == cluster_id => {
                bail!(message)
            }
            Ok(GameEvent::Crashed(crash)) if crash.cluster_id == cluster_id => {
                bail!(
                    "{} crashed while starting: {}",
                    crash.cluster_name,
                    crash.title
                )
            }
            // ponytail: a lagged receiver could miss `Running`, 64 slots of
            // stage events only is far more than one launch sends
            Ok(_) | Err(RecvError::Lagged(_)) => {}
            Err(RecvError::Closed) => bail!("OneClient stopped reporting the launch"),
        }
    }
}

pub(super) async fn launch(
    host: Host,
    state: &Arc<LauncherState>,
    args: LaunchArgs,
    out: &Output,
) -> anyhow::Result<()> {
    let cluster = launch_target(state, &args).await?;

    if host == Host::Gui {
        if args.account.is_some() {
            out.error(
                "--account is ignored while OneClient is open, it plays as the default account",
            );
        }
        if args.logs {
            out.error("--logs is ignored while OneClient is open, see `oneclient cluster <cluster> log follow`");
        }
        if !args.detach {
            out.error("OneClient runs the game, this command returns once it has started");
        }
        if state.games.is_active(cluster.id) {
            bail!("{} is already running", cluster.name);
        }
        // The app holds launches until its setup is done, which could be much later
        if !state.settings.read().seen_onboarding {
            bail!("finish setting up OneClient in its window first, then launch again");
        }
        let mut launches = oneclient_events::watch_launches();
        ipc::send(IpcCommand::Launch(cluster.folder_name.clone()));
        out.line(format!("Launching {} in OneClient", bold(&cluster.name)));
        follow_app_launch(&mut launches, cluster.id, APP_LAUNCH_START)
            .await
            .with_context(|| format!("{} did not start", cluster.name))?;
        out.line(format!(
            "{} {} is running, OneClient follows it from here",
            good("✓"),
            cluster.name
        ));
        return Ok(());
    }

    let claim = LaunchClaim::take(cluster.id)
        .with_context(|| format!("{} is already launching", cluster.name))?;
    if state.games.is_active(cluster.id) {
        bail!("{} is already running", cluster.name);
    }
    if !state.settings.read().allow_parallel_running_clusters
        && !state.games.active_ids().is_empty()
    {
        bail!(
            "another cluster is running, close it first or turn on allow_parallel_running_clusters"
        );
    }
    super::refuse_during_update_check(&cluster)?;
    if let Some(busy) = busy::launch_block(state, cluster.id).await {
        bail!("{}: {busy}", cluster.name);
    }

    let account = match &args.account {
        Some(query) => {
            let account = find_account(state, query).await?;
            state.auth.account_for_launch(account.id).await?
        }
        None => state
            .auth
            .default_account_for_launch()
            .await?
            .context("add a Minecraft account first with `oneclient account login`")?,
    };
    if account.needs_sign_in() {
        out.error(format!(
            "{} is signed out and plays offline, sign in again with `oneclient account refresh {}` or `oneclient account login`",
            account.username, account.username
        ));
    }

    super::share::before_launch(state, &cluster, out).await;
    prepare(state, &cluster, out).await?;

    out.line(format!(
        "Launching {} as {}",
        bold(&cluster.name),
        bold(&account.username)
    ));
    let game = oneclient_core::launch_cluster_or_repair(
        state,
        cluster.id,
        &account,
        true,
        None,
        None,
        &oneclient_core::RepairText::ENGLISH,
    )
    .await?;
    drop(claim);
    ipc::allow_handover();
    out.line(format!(
        "{} {} is running{}",
        good("✓"),
        cluster.name,
        game.pid
            .map(|pid| format!(" (pid {pid})"))
            .unwrap_or_default()
    ));

    if args.detach {
        return Ok(());
    }

    out.line(dim(
        "Waiting for the game to close, Ctrl-C leaves it running",
    ));
    let follow = args
        .logs
        .then(|| tokio::spawn(logs::follow(cluster.clone(), out.clone())));
    let mut launches = oneclient_events::watch_launches();

    while state.games.is_active(cluster.id) && !out.is_closed() && !ipc::winding_down() {
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    if let Some(follow) = follow {
        follow.abort();
    }
    if state.games.is_active(cluster.id) {
        out.line(format!("Stopped waiting, {} keeps running", cluster.name));
        return Ok(());
    }

    tokio::time::sleep(Duration::from_secs(2)).await;
    out.line(format!("{} closed", cluster.name));
    super::share::cloud_sync_synced(state, &cluster, out).await;
    if crashed(&mut launches, cluster.id) {
        bail!("{} crashed", cluster.name);
    }
    Ok(())
}

/// Whether a crash of the cluster came through, so scripts see a failed exit code
fn crashed(launches: &mut broadcast::Receiver<GameEvent>, cluster_id: i64) -> bool {
    loop {
        match launches.try_recv() {
            Ok(GameEvent::Crashed(crash)) if crash.cluster_id == cluster_id => return true,
            Ok(_) | Err(broadcast::error::TryRecvError::Lagged(_)) => {}
            Err(_) => return false,
        }
    }
}

pub(super) async fn stop(
    state: &Arc<LauncherState>,
    args: StopArgs,
    out: &Output,
) -> anyhow::Result<()> {
    let ids = match &args.cluster {
        Some(query) => vec![find_cluster(state, query).await?.id],
        None => state.games.active_ids(),
    };
    if ids.is_empty() {
        out.line("No games are running");
    }

    let mut failed = Vec::new();
    for id in ids {
        let name = state.clusters.get(id).await.map(|c| c.name)?;
        if state.games.kill(id) {
            out.line(format!("Stopped {}", bold(name)));
        } else {
            failed.push(name);
        }
    }
    if !failed.is_empty() {
        bail!("{} not running", failed.join(", "));
    }
    Ok(())
}

pub(super) async fn ps(state: &Arc<LauncherState>, out: &Output) -> anyhow::Result<()> {
    let ids = state.games.active_ids();
    if ids.is_empty() {
        out.line("No games are running");
        return Ok(());
    }

    let mut rows = Vec::new();
    for id in ids {
        let cluster = state.clusters.get(id).await?;
        rows.push(vec![
            id.to_string(),
            bold(&cluster.name),
            state
                .games
                .stage(id)
                .map(|stage| format!("{stage:?}"))
                .unwrap_or_default(),
            state
                .games
                .pid(id)
                .map(|pid| pid.to_string())
                .unwrap_or_default(),
        ]);
    }
    out.line(table(&["ID", "CLUSTER", "STAGE", "PID"], &rows));
    Ok(())
}

async fn prepare(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    out: &Output,
) -> anyhow::Result<()> {
    tokio::spawn(oneclient_core::game::refresh_bad_lists(
        state.services.content(),
    ));

    modpack_update(state, cluster, false, out).await?;
    loader_update(state, cluster, false, out).await;

    if cluster.uses_bundles() {
        choose_bundles(state, cluster).await;
        if oneclient_core::game::bundle_check_due(cluster.id) {
            let synced =
                oneclient_core::game::sync_bundle_catalog_for_launch(state, cluster.id, false)
                    .await;
            bundle_updates(state, cluster, false, synced).await?;
        }
    }

    package_updates(state, cluster, false, out).await;

    if cluster.uses_bundles() {
        optional_mods(state, cluster).await;
    }
    tokio::spawn(oneclient_core::clusters::refresh_modpack_update(
        Arc::clone(state),
        cluster.id,
    ));
    Ok(())
}

async fn modpack_update(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    manual: bool,
    out: &Output,
) -> anyhow::Result<bool> {
    use oneclient_core::clusters::{ModpackUpdateOffer, ModpackUpdateText, offer_modpack_update};
    match offer_modpack_update(state, cluster.id, manual, &ModpackUpdateText::ENGLISH).await {
        ModpackUpdateOffer::Nothing => Ok(false),
        ModpackUpdateOffer::Declined => Ok(true),
        ModpackUpdateOffer::CheckFailed => {
            out.error("Could not check for a newer modpack version");
            Ok(false)
        }
        ModpackUpdateOffer::NotApplied(err) => {
            out.error(format!("Could not update the modpack: {err}"));
            Ok(true)
        }
        ModpackUpdateOffer::Interrupted(err) => {
            bail!("The modpack update stopped partway, launch again to finish it: {err}")
        }
        ModpackUpdateOffer::Updated { updated, .. } => {
            let failed = &updated.report.failed;
            if !failed.is_empty() {
                bail!("The modpack update could not add {}", failed.join(", "));
            }
            out.line(format!(
                "{} {} is on the new version",
                good("✓"),
                updated.cluster.name
            ));
            Ok(true)
        }
    }
}

async fn loader_update(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    manual: bool,
    out: &Output,
) -> bool {
    use oneclient_core::clusters::LoaderCheck;
    let (current, latest) =
        match oneclient_core::clusters::loader_update_check(state, cluster.id, manual).await {
            Some(LoaderCheck::Offer(current, latest)) => (current, latest),
            Some(LoaderCheck::Updated(loader)) => {
                out.line(format!("{} {} now uses {loader}", good("✓"), cluster.name));
                return true;
            }
            Some(LoaderCheck::Nothing) | None => return false,
        };
    let prompt = oneclient_core::clusters::loader_update_prompt(
        &current,
        &latest,
        &oneclient_core::clusters::LoaderUpdateText::ENGLISH,
    );
    let Ok(Some(chosen)) = state.services.events.ask(prompt).await else {
        return true;
    };
    if let Err(err) = oneclient_core::clusters::answer_loader_update(
        state,
        cluster.id,
        latest,
        chosen.value,
        manual,
    )
    .await
    {
        tracing::warn!(cluster_id = cluster.id, error = %err, "could not apply the loader update choice");
    }
    true
}

async fn bundle_updates(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    manual: bool,
    synced: bool,
) -> anyhow::Result<()> {
    let outcome =
        oneclient_core::game::apply_bundle_updates_for_launch(state, cluster.id, manual).await;
    if synced && outcome.settled {
        oneclient_core::game::record_bundle_check(cluster.id);
    }
    let failures = outcome.failures;
    if failures.is_empty() {
        return Ok(());
    }
    bail!(
        "could not update {} of {}'s mods, so the game was not started. Try launching again.\n{}",
        failures.len(),
        cluster.name,
        failures.join("\n")
    )
}

pub(super) async fn choose_bundles(state: &Arc<LauncherState>, cluster: &Cluster) {
    let content = state.services.content();
    let pending = oneclient_content::bundles::pending_bundle_choices(
        cluster.id,
        state.bundles.as_ref(),
        &content,
    )
    .await
    .unwrap_or_default();

    for archive in pending {
        let name = match archive.manifest.category.trim() {
            "" => archive.manifest.name.clone(),
            category => category.to_string(),
        };
        let prompt = Prompt::new(
            format!("Add {name}?"),
            format!("{} can include the {name} bundle.", cluster.name),
        )
        .option(Choice::primary("bundle.take", "Add it"), true)
        .option(Choice::new("bundle.decline", "No thanks"), false)
        .dismiss("Ask me later");
        let Ok(Some(chosen)) = state.services.events.ask(prompt).await else {
            continue;
        };
        if let Err(err) = oneclient_content::bundles::set_bundle_choices(
            cluster.id,
            &[(archive.manifest.name.clone(), chosen.value)],
            &content,
        )
        .await
        {
            tracing::warn!(cluster_id = cluster.id, error = %err, "could not record the bundle choice");
        }
    }
}

async fn package_updates(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    manual: bool,
    out: &Output,
) -> bool {
    use oneclient_core::game::LaunchUpdatePlan;
    let pending = match oneclient_core::game::plan_package_updates_for_launch(
        state, cluster.id, manual,
    )
    .await
    {
        None | Some(LaunchUpdatePlan::Nothing) => return false,
        Some(LaunchUpdatePlan::Apply(pending)) => pending,
        Some(LaunchUpdatePlan::Prompt(pending)) => {
            let listed = pending
                .iter()
                .map(|u| {
                    format!(
                        "{} {} -> {}",
                        u.display_name, u.installed_version_name, u.latest_version_name
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            let prompt = Prompt::new(format!("{} package updates", pending.len()), listed)
                .option(Choice::primary("updates.apply", "Update them"), ())
                .dismiss("Not now");
            if !matches!(state.services.events.ask(prompt).await, Ok(Some(_))) {
                return true;
            }
            pending
        }
    };

    let (applied, session_id) =
        oneclient_core::install::apply_package_updates(state, &pending, "Updating packages").await;
    super::end_progress(state, session_id);
    if applied > 0 {
        out.line(format!(
            "Updated {applied} package{}",
            if applied == 1 { "" } else { "s" }
        ));
    }
    true
}

pub(super) async fn check_updates(
    state: &Arc<LauncherState>,
    cluster: &Cluster,
    out: &Output,
) -> anyhow::Result<()> {
    if let Some(busy) = busy::launch_block(state, cluster.id).await {
        bail!("{}: {busy}", cluster.name);
    }
    if let Some(busy) = busy::modpack_change_block(state, cluster.id) {
        bail!("{}: {busy}", cluster.name);
    }
    if busy::cluster_writing(cluster.id) {
        bail!("{}: {}", cluster.name, busy::Busy::Writing);
    }
    let _claim = busy::UpdateCheckClaim::take(cluster.id)
        .with_context(|| format!("{} is already being checked for updates", cluster.name))?;
    let _write = busy::ClusterWrite::take(cluster.id);

    out.line(format!("Checking {} for updates", bold(&cluster.name)));
    let pack = modpack_update(state, cluster, true, out).await?;
    let loader = loader_update(state, cluster, true, out).await;
    if cluster.uses_bundles() {
        choose_bundles(state, cluster).await;
        state.bundles.sync(&state.services.content()).await?;
        bundle_updates(state, cluster, true, true).await?;
    }
    let packages = package_updates(state, cluster, true, out).await;
    clusters_changed(state);
    if !pack && !loader && !packages {
        out.line("No modpack, loader or package updates found");
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum OptionalAnswer {
    Enable,
    Skip,
}

async fn optional_mods(state: &Arc<LauncherState>, cluster: &Cluster) {
    let Ok(pending) = oneclient_core::pending_optional_mods(
        cluster.id,
        state.bundles.as_ref(),
        &state.services.content(),
    )
    .await
    else {
        return;
    };
    if pending.is_empty() {
        return;
    }

    let mods: Vec<oneclient_core::install::OptionalMod> = pending
        .iter()
        .map(|p| (cluster.id, (p.bundle_name.clone(), p.package_id.clone())))
        .collect();
    let listed = pending
        .iter()
        .map(|p| p.file.display_name())
        .collect::<Vec<_>>()
        .join("\n");
    let prompt = Prompt::new(format!("{} optional mods", pending.len()), listed)
        .option(
            Choice::primary("optional.enable", "Add them all"),
            OptionalAnswer::Enable,
        )
        .option(
            Choice::new("optional.skip", "Don't offer them again"),
            OptionalAnswer::Skip,
        )
        .dismiss("Decide later");

    if let Ok(Some(chosen)) = state.services.events.ask(prompt).await {
        match chosen.value {
            OptionalAnswer::Enable => {
                oneclient_core::install::enable_optional_mods(
                    state,
                    &mods,
                    "Adding optional mods",
                    "Enabling mods",
                )
                .await;
            }
            OptionalAnswer::Skip => oneclient_core::install::skip_optional_mods(state, &mods).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(cluster_id: i64, stage: LaunchStage) -> GameEvent {
        GameEvent::Stage { cluster_id, stage }
    }

    async fn follow(events: Vec<GameEvent>) -> anyhow::Result<()> {
        let (tx, mut rx) = broadcast::channel(16);
        for event in events {
            tx.send(event).unwrap();
        }
        follow_app_launch(&mut rx, 1, Duration::from_millis(50)).await
    }

    fn crash(cluster_id: i64) -> GameEvent {
        GameEvent::Crashed(Box::new(oneclient_events::GameCrash {
            cluster_id,
            cluster_name: "Pack".into(),
            title: "Sodium is not made for this version".into(),
            exit: String::new(),
            played_secs: 0,
            cause: None,
            suspects: Vec::new(),
            remedy: None,
            fixes: Vec::new(),
            excerpt: Vec::new(),
            game_dir: None,
            mod_issues: Vec::new(),
        }))
    }

    #[tokio::test]
    async fn a_crash_while_starting_names_it() {
        let events = vec![stage(1, LaunchStage::Checking), crash(1)];
        let err = follow(events).await.unwrap_err().to_string();
        assert!(err.contains("crashed while starting"), "{err}");
    }

    #[test]
    fn only_this_clusters_crash_fails_the_wait() {
        let (tx, mut rx) = broadcast::channel(16);
        tx.send(crash(2)).unwrap();
        tx.send(stage(1, LaunchStage::Exited)).unwrap();
        assert!(!crashed(&mut rx, 1));
        tx.send(crash(1)).unwrap();
        assert!(crashed(&mut rx, 1));
    }

    #[tokio::test]
    async fn a_launch_that_reaches_running_succeeds() {
        let events = vec![
            stage(2, LaunchStage::Exited),
            stage(1, LaunchStage::Checking),
            stage(1, LaunchStage::Downloading),
            stage(1, LaunchStage::Running),
        ];
        follow(events).await.unwrap();
    }

    #[tokio::test]
    async fn a_failure_carries_the_apps_message() {
        let events = vec![
            stage(1, LaunchStage::Checking),
            stage(1, LaunchStage::Exited),
            GameEvent::Failed {
                cluster_id: 1,
                message: "no java".to_string(),
            },
        ];
        assert_eq!(follow(events).await.unwrap_err().to_string(), "no java");
    }

    #[tokio::test]
    async fn an_exit_without_a_message_is_a_cancellation() {
        let events = vec![
            stage(1, LaunchStage::Checking),
            stage(1, LaunchStage::Exited),
        ];
        let err = follow(events).await.unwrap_err().to_string();
        assert!(err.contains("cancelled"), "{err}");
    }

    #[tokio::test]
    async fn a_launch_the_app_never_starts_is_reported() {
        let err = follow(vec![stage(2, LaunchStage::Checking)])
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("did not start"), "{err}");
    }

    #[tokio::test]
    async fn a_started_launch_waits_past_the_start_limit() {
        let (tx, mut rx) = broadcast::channel(16);
        tx.send(stage(1, LaunchStage::Checking)).unwrap();
        let waiting =
            tokio::spawn(
                async move { follow_app_launch(&mut rx, 1, Duration::from_millis(50)).await },
            );
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(!waiting.is_finished());
        tx.send(stage(1, LaunchStage::Running)).unwrap();
        waiting.await.unwrap().unwrap();
    }
}
