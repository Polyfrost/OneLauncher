use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use freya::prelude::spawn_global;
use oneclient_cluster::ClusterManager;
use oneclient_content::modpacks::{SHARE_EXTENSION, SettingFile, ShareExportReport};
use oneclient_core::busy::{Busy, ExportSlot};
use oneclient_core::clusters::{
    ExportMode, ExportOptions, ModpackSource, SettingsChoice, export_cluster_with,
    list_embedded_files, list_setting_files,
};
use oneclient_core::sharing::{
    self, Collaborator, LinkedPush, PublishedShare, RemoteShare, ShareCode, ShareRole, ShareUpdate,
    SharedInstance, SharingError, UnlistedApproval,
};
use oneclient_core::{LauncherError, LauncherState};
use oneclient_db::models::ClusterId;
use oneclient_events::{Choice, GroupedProgressSession, Prompt};

use super::Actions;
use crate::components::IconType;
use crate::i18n::{t, tf};
use crate::launcher::{self, off_ui};
use crate::notifications::{SharedPreview, SharedPreviewFile};
use crate::state::{AppChannel, OwnerCheck, OwnerShare, ShareProgress, ShareReady};
use crate::utils::{count_label, listed};

const UPDATE_CHECK_LIMIT: Duration = Duration::from_secs(6);
const MAX_PREVIEW_FILES: usize = 200;

static PENDING_LINKS: Mutex<Option<HashMap<PathBuf, (ShareCode, RemoteShare)>>> = Mutex::new(None);

fn pending_links<R>(
    change: impl FnOnce(&mut HashMap<PathBuf, (ShareCode, RemoteShare)>) -> R,
) -> R {
    let mut guard = PENDING_LINKS.lock().unwrap_or_else(PoisonError::into_inner);
    change(guard.get_or_insert_with(HashMap::new))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpdateAnswer {
    Update,
    Skip,
    Unlink,
}

impl Actions {
    fn claim_export(&self, cluster_id: ClusterId) -> Option<ExportSlot> {
        let busy = match oneclient_core::busy::claim_export(cluster_id) {
            Ok(slot) => return Some(slot),
            Err(busy) => busy,
        };
        let (title, body) = match busy {
            Busy::ModpackJob => (
                t("oneclient.actions.share.blocked.installing.title"),
                t("oneclient.actions.share.blocked.installing.body"),
            ),
            Busy::Resetting => (
                t("oneclient.actions.share.blocked.resetting.title"),
                t("oneclient.actions.share.blocked.resetting.body"),
            ),
            Busy::Importing => (
                t("oneclient.actions.share.blocked.importing.title"),
                t("oneclient.actions.share.blocked.importing.body"),
            ),
            Busy::CheckingUpdates => (
                t("oneclient.actions.update_check.busy.title"),
                t("oneclient.actions.update_check.busy.body"),
            ),
            _ => (
                t("oneclient.actions.share.blocked.exporting.title"),
                t("oneclient.actions.share.blocked.exporting.body"),
            ),
        };
        self.notify(title).body(body).error().send();
        None
    }

    pub fn export_cluster(&self, cluster_id: ClusterId, options: ExportOptions) {
        let Some(slot) = self.claim_export(cluster_id) else {
            return;
        };
        let actions = self.clone();
        spawn_global(async move {
            let _slot = slot;
            let Ok(state) = launcher::state() else { return };

            let cluster = match state.clusters.get(cluster_id).await {
                Ok(cluster) => cluster,
                Err(err) => {
                    actions.report_export_failure(&err.to_string());
                    return;
                }
            };

            let Some(dest) = pick_export_file(&cluster.name).await else {
                return;
            };

            let exported = off_ui({
                let state = state.clone();
                let dest = dest.clone();
                let title = tf("oneclient.actions.share.exporting", &[&cluster.name]);
                async move {
                    let session = GroupedProgressSession::start(&state.services.events, title);
                    let exported =
                        export_cluster_with(&state, cluster_id, &dest, options, Some(&session))
                            .await;
                    if exported.is_ok() {
                        session.finish();
                    } else {
                        session.abort();
                    }
                    exported
                }
            })
            .await;

            match exported {
                Ok(report) => actions.report_export(&cluster.name, &dest, &report),
                Err(err) => actions.report_export_failure(&err.to_string()),
            }
        });
    }

    pub fn share_cluster(&self, cluster_id: ClusterId, options: ExportOptions) {
        self.start_share(cluster_id, ShareJob::Everything(options));
    }

    pub fn share_settings_only(&self, cluster_id: ClusterId, settings: SettingsChoice) {
        self.start_share(cluster_id, ShareJob::SettingsOnly(settings));
    }

    pub fn share_as_collaborator(&self, cluster_id: ClusterId, push: LinkedPush) {
        self.start_share(cluster_id, ShareJob::Linked(push));
    }

    fn start_share(&self, cluster_id: ClusterId, job: ShareJob) {
        self.set_share(cluster_id, ShareProgress::Working);
        let Some(slot) = self.claim_export(cluster_id) else {
            self.set_share(
                cluster_id,
                ShareProgress::Failed(t("oneclient.actions.share.busy").into()),
            );
            return;
        };
        let actions = self.clone();
        spawn_global(async move {
            let _slot = slot;
            let Ok(state) = launcher::state() else { return };

            let cluster = match state.clusters.get(cluster_id).await {
                Ok(cluster) => cluster,
                Err(err) => {
                    actions.report_share_failure(cluster_id, &err.to_string());
                    return;
                }
            };

            let shared = off_ui({
                let state = state.clone();
                let title = tf("oneclient.actions.share.sharing", &[&cluster.name]);
                async move {
                    let session = GroupedProgressSession::start(&state.services.events, title);
                    let shared = async {
                        let store = sharing::default_store(state.auth.clone());
                        let ledger = sharing::default_ledger()?;
                        match job {
                            ShareJob::Everything(options) => {
                                sharing::share_cluster(
                                    &state,
                                    cluster_id,
                                    options,
                                    store.as_ref(),
                                    &ledger,
                                    Some(&session),
                                )
                                .await
                            }
                            ShareJob::Linked(push) => {
                                let links = sharing::default_linked_ledger()?;
                                sharing::push_linked(
                                    &state,
                                    cluster_id,
                                    push,
                                    store.as_ref(),
                                    &links,
                                    Some(&session),
                                )
                                .await
                            }
                            ShareJob::SettingsOnly(settings) => {
                                sharing::share_settings_only(
                                    &state,
                                    cluster_id,
                                    settings,
                                    store.as_ref(),
                                    &ledger,
                                    Some(&session),
                                )
                                .await
                            }
                        }
                    }
                    .await;
                    if shared.is_ok() {
                        session.finish();
                    } else {
                        session.abort();
                    }
                    shared
                }
            })
            .await;

            match shared {
                Ok(shared) => actions.report_share(cluster_id, &cluster.name, &shared),
                Err(err) => {
                    let refused =
                        matches!(err, LauncherError::SharingError(SharingError::ServiceOff));
                    if refused && actions.sharing_on().await != Some(true) {
                        actions.set_service_off(true);
                        if actions.dismiss_share(cluster_id) {
                            return;
                        }
                    }
                    actions.report_share_failure(cluster_id, &err.to_string());
                }
            }
        });
    }

    pub fn check_sharing_service(&self) {
        let actions = self.clone();
        spawn_global(async move {
            actions.sharing_on().await;
        });
    }

    async fn sharing_on(&self) -> Option<bool> {
        let on = off_ui(async move {
            let state = launcher::state()?;
            let store = sharing::default_store(state.auth.clone());
            oneclient_core::LauncherResult::Ok(store.service_on().await?)
        })
        .await
        .inspect_err(
            |err| tracing::info!(error = %err, "could not check whether sharing is switched on"),
        )
        .ok()?;
        self.set_service_off(!on);
        Some(on)
    }

    pub fn stop_sharing(&self, cluster_id: ClusterId, ready: ShareReady) {
        if matches!(
            self.share_progress(cluster_id),
            Some(ShareProgress::Stopping(_) | ShareProgress::Working)
        ) {
            return;
        }
        self.set_share(cluster_id, ShareProgress::Stopping(ready.clone()));
        let actions = self.clone();
        spawn_global(async move {
            let stopped = off_ui(async move {
                let state = launcher::state()?;
                let store = sharing::default_store(state.auth.clone());
                let ledger = sharing::default_ledger()?;
                sharing::stop_sharing(cluster_id, store.as_ref(), &ledger).await
            })
            .await;
            let progress = match stopped {
                Ok(_) => ShareProgress::Stopped,
                Err(err) => {
                    tracing::warn!(error = %err, "could not stop sharing an instance");
                    actions
                        .notify(t("oneclient.actions.share.stop_failed"))
                        .body(err.to_string())
                        .error()
                        .send();
                    ShareProgress::Ready(ready)
                }
            };
            actions.update_share(cluster_id, progress);
        });
    }

    pub fn dismiss_share(&self, cluster_id: ClusterId) -> bool {
        let mut guard = self.station.clone().write_channel(AppChannel::Share);
        guard.shares.remove(&cluster_id).is_some()
    }

    fn share_progress(&self, cluster_id: ClusterId) -> Option<ShareProgress> {
        self.station.peek().shares.get(&cluster_id).cloned()
    }

    fn set_share(&self, cluster_id: ClusterId, progress: ShareProgress) {
        let mut guard = self.station.clone().write_channel(AppChannel::Share);
        guard.shares.insert(cluster_id, progress);
    }

    fn update_share(&self, cluster_id: ClusterId, progress: ShareProgress) -> bool {
        let mut guard = self.station.clone().write_channel(AppChannel::Share);
        match guard.shares.get_mut(&cluster_id) {
            Some(current) => {
                *current = progress;
                true
            }
            None => false,
        }
    }

    pub fn import_share(&self, input: String) {
        if ShareCode::parse(&input).is_none() {
            self.notify(t("oneclient.actions.share.invalid_code.title"))
                .body(t("oneclient.actions.share.invalid_code.body"))
                .error()
                .send();
            return;
        }
        let actions = self.clone();
        spawn_global(async move {
            let fetched = off_ui(async move {
                let state = launcher::state()?;
                let store = sharing::default_store(state.auth.clone());
                sharing::fetch_share(store.as_ref(), &input).await
            })
            .await;
            match fetched {
                Ok(fetched) => {
                    pending_links(|links| {
                        links.insert(fetched.path.clone(), (fetched.code, fetched.remote))
                    });
                    actions.install_modpack(ModpackSource::File(fetched.path));
                }
                Err(err) => {
                    tracing::warn!(error = %err, "could not fetch a shared instance");
                    actions
                        .notify(t("oneclient.actions.share.open_failed"))
                        .body(err.to_string())
                        .error()
                        .send();
                }
            }
        });
    }

    pub(super) async fn link_installed(&self, source: &ModpackSource, cluster_id: ClusterId) {
        let ModpackSource::File(path) = source else {
            return;
        };
        let Some((code, remote)) = pending_links(|links| links.remove(path)) else {
            return;
        };
        let Ok(state) = launcher::state() else { return };
        let path = path.clone();
        let linked = off_ui(async move {
            let ledger = sharing::default_linked_ledger()?;
            sharing::link_import(&state, &ledger, cluster_id, &code, &remote, &path).await
        })
        .await;
        if let Err(err) = linked {
            tracing::warn!(cluster_id, error = %err, "could not link the imported instance to its share code");
        }
    }

    pub(crate) async fn share_update_before_launch(
        &self,
        state: &Arc<LauncherState>,
        cluster_id: ClusterId,
    ) {
        let check = off_ui({
            let state = state.clone();
            async move {
                let store = sharing::default_store(state.auth.clone());
                let ledger = sharing::default_linked_ledger()?;
                sharing::check_update(store.as_ref(), &ledger, cluster_id).await
            }
        });
        let update = match tokio::time::timeout(UPDATE_CHECK_LIMIT, check).await {
            Ok(Ok(Some(update))) => update,
            Ok(Ok(None)) => return,
            Ok(Err(err)) => {
                tracing::info!(cluster_id, error = %err, "could not check the share code for updates; launching as is");
                return;
            }
            Err(_) => {
                tracing::info!(
                    cluster_id,
                    "the share update check took too long; launching as is"
                );
                return;
            }
        };
        let name = state
            .clusters
            .get(cluster_id)
            .await
            .map(|cluster| cluster.name)
            .unwrap_or_else(|_| t("oneclient.actions.share.this_instance").to_string());

        match update {
            ShareUpdate::Current => {}
            ShareUpdate::Ended { link } => {
                let unlinked = off_ui(async move {
                    let ledger = sharing::default_linked_ledger()?;
                    sharing::unlink(&ledger, link.cluster_id).await
                })
                .await;
                if let Err(err) = unlinked {
                    tracing::warn!(cluster_id, error = %err, "could not unlink an ended share");
                }
                self.notify(tf("oneclient.actions.share.ended.title", &[&name]))
                    .body(t("oneclient.actions.share.ended.body"))
                    .send();
            }
            ShareUpdate::Available { link, changes, .. } => {
                let mut body = tf(
                    "oneclient.actions.share.update.body",
                    &[&name, &link.code.pretty()],
                );
                for line in changes.describe() {
                    body.push(' ');
                    body.push_str(&line);
                }
                body.push(' ');
                body.push_str(t("oneclient.actions.share.update.own_mods_stay"));
                let prompt =
                    Prompt::new(tf("oneclient.actions.share.update.title", &[&name]), body)
                        .option(
                            Choice::primary(
                                "share.update",
                                t("oneclient.actions.share.update.update"),
                            ),
                            UpdateAnswer::Update,
                        )
                        .option(
                            Choice::new("share.skip", t("oneclient.actions.share.update.skip")),
                            UpdateAnswer::Skip,
                        )
                        .option(
                            Choice::new("share.unlink", t("oneclient.actions.share.update.unlink")),
                            UpdateAnswer::Unlink,
                        )
                        .dismiss(t("oneclient.actions.share.update.later"));
                let answer = match self.events().ask(prompt).await {
                    Ok(Some(chosen)) => chosen.value,
                    Ok(None) => UpdateAnswer::Skip,
                    Err(err) => {
                        tracing::warn!(cluster_id, "share update prompt failed: {err:#}");
                        UpdateAnswer::Skip
                    }
                };
                match answer {
                    UpdateAnswer::Skip => {}
                    UpdateAnswer::Unlink => {
                        let unlinked = off_ui(async move {
                            let ledger = sharing::default_linked_ledger()?;
                            sharing::unlink(&ledger, cluster_id).await
                        })
                        .await;
                        if let Err(err) = unlinked {
                            tracing::warn!(cluster_id, error = %err, "could not stop share updates");
                        }
                    }
                    UpdateAnswer::Update => self.apply_share_update(state, cluster_id, &name).await,
                }
            }
        }
    }

    async fn apply_share_update(
        &self,
        state: &Arc<LauncherState>,
        cluster_id: ClusterId,
        name: &str,
    ) {
        let update = |unlisted: UnlistedApproval| {
            let state = state.clone();
            let title = tf("oneclient.actions.share.updating", &[&name]);
            off_ui(async move {
                let session = GroupedProgressSession::start(&state.services.events, title);
                let applied = async {
                    let store = sharing::default_store(state.auth.clone());
                    let ledger = sharing::default_linked_ledger()?;
                    sharing::apply_update(&state, store.as_ref(), &ledger, cluster_id, &unlisted)
                        .await
                }
                .await;
                if applied.is_ok() {
                    session.finish();
                } else {
                    session.abort();
                }
                applied
            })
        };
        let mut approved: Vec<String> = Vec::new();
        let mut applied = update(UnlistedApproval::Ask).await;
        while let Err(LauncherError::SharingError(SharingError::Unlisted(mods))) = &applied {
            let names: Vec<&str> = mods.iter().map(|unlisted| unlisted.name.as_str()).collect();
            let prompt = Prompt::new(
                tf("oneclient.actions.share.unlisted.title", &[&name]),
                tf(
                    "oneclient.actions.share.unlisted.body",
                    &[&names.join(", "), &name],
                ),
            )
            .option(
                Choice::danger(
                    "share.unlisted.update",
                    t("oneclient.actions.share.unlisted.update"),
                ),
                (),
            )
            .dismiss(t("oneclient.actions.share.unlisted.keep"));
            if !matches!(self.events().ask(prompt).await, Ok(Some(_))) {
                return;
            }
            // Only what was shown, a revision pushed meanwhile asks again
            approved.extend(mods.iter().map(|unlisted| unlisted.sha1.clone()));
            applied = update(UnlistedApproval::Approved(approved.clone())).await;
        }
        if let Ok(state) = launcher::state() {
            state
                .services
                .events
                .signal(oneclient_events::Signal::ClustersChanged);
        }
        crate::hooks::invalidate_cluster_queries().await;
        match applied {
            Ok(applied) if applied != cluster_id => {
                self.notify(tf("oneclient.actions.share.moved.title", &[&name]))
                    .body(t("oneclient.actions.share.moved.body"))
                    .send();
            }
            Ok(_) => {}
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "could not update from the share code");
                self.notify(t("oneclient.actions.share.update_failed.title"))
                    .body(tf("oneclient.actions.share.update_failed.body", &[&err]))
                    .error()
                    .send();
            }
        }
    }

    fn report_share(&self, cluster_id: ClusterId, cluster_name: &str, shared: &SharedInstance) {
        let code = shared.published.code.pretty();
        let ready = ShareReady {
            details: export_details(&shared.report).trim().to_string(),
            incomplete: !shared.report.missing.is_empty(),
            updated: shared.updated,
            ..ready_from(&shared.published)
        };
        if self.update_share(cluster_id, ShareProgress::Ready(ready)) {
            return;
        }

        let copied = freya::text_edit::Clipboard::set(code.clone())
            .inspect_err(|err| tracing::warn!("clipboard copy failed: {err:?}"))
            .is_ok();
        let mut body = if shared.updated {
            tf(
                "oneclient.actions.share.ready.updated",
                &[&cluster_name, &code],
            )
        } else {
            tf(
                "oneclient.actions.share.ready.shared",
                &[&cluster_name, &code],
            )
        };
        if copied {
            body.push(' ');
            body.push_str(t("oneclient.actions.share.ready.copied"));
        }
        body.push_str(&export_details(&shared.report));

        let notification = self
            .notify(t("oneclient.actions.share.ready.title"))
            .body(body)
            .icon(IconType::Users01);
        if shared.report.missing.is_empty() {
            notification.send();
        } else {
            notification.error().send();
        }
    }

    fn report_share_failure(&self, cluster_id: ClusterId, reason: &str) {
        tracing::error!("could not share an instance: {reason}");
        if self.update_share(cluster_id, ShareProgress::Failed(reason.to_string())) {
            return;
        }
        self.notify(t("oneclient.actions.share.share_failed"))
            .body(reason.to_string())
            .error()
            .send();
    }

    fn report_export(
        &self,
        cluster_name: &str,
        dest: &std::path::Path,
        report: &ShareExportReport,
    ) {
        let file = dest
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| cluster_name.to_string());

        let mut body = tf(
            "oneclient.actions.share.exported.body",
            &[&cluster_name, &file],
        );
        body.push_str(&export_details(report));

        let notification = self
            .notify(t("oneclient.actions.share.exported.title"))
            .body(body)
            .icon(IconType::Users01);
        if report.missing.is_empty() {
            notification.send();
        } else {
            notification.error().send();
        }
    }

    fn report_export_failure(&self, reason: &str) {
        tracing::error!("could not export an instance: {reason}");
        self.notify(t("oneclient.actions.share.failed"))
            .body(reason.to_string())
            .error()
            .send();
    }
}

enum ShareJob {
    Everything(ExportOptions),
    SettingsOnly(SettingsChoice),
    Linked(LinkedPush),
}

fn ready_from(published: &PublishedShare) -> ShareReady {
    ShareReady {
        code: published.code.pretty(),
        link: published.link.clone(),
        updated: false,
        expires: published.expires_at.map(|at| {
            at.with_timezone(&chrono::Local)
                .format("%-d %B %Y")
                .to_string()
        }),
        details: String::new(),
        incomplete: false,
    }
}

pub async fn load_owner_check(cluster_id: ClusterId) -> OwnerCheck {
    let Ok(state) = launcher::state() else {
        return OwnerCheck::NotShared;
    };
    let collaborator_state = state.clone();
    let ledger_entry = off_ui(async move {
        let store = sharing::default_store(state.auth.clone());
        let ledger = sharing::default_ledger()?;
        let entry = ledger.find(cluster_id, store.name()).await?;
        let Some(entry) = entry else {
            return oneclient_core::LauncherResult::Ok(None);
        };
        let status = sharing::owner_status(&state, cluster_id, store.as_ref(), &ledger).await;
        Ok(Some((entry.share, status)))
    })
    .await;
    match ledger_entry {
        Ok(None) => collaborator_check(collaborator_state, cluster_id).await,
        Ok(Some((_, Ok(Some(status))))) => OwnerCheck::Shared(OwnerShare {
            ready: ready_from(&status.share),
            options: status.options,
            content_changed: status.content_changed,
            settings_changed: status.settings_changed,
            behind: status.behind,
        }),
        Ok(Some((share, Ok(None)))) => OwnerCheck::Unknown(ready_from(&share)),
        Ok(Some((share, Err(err)))) => {
            tracing::info!(cluster_id, error = %err, "could not check the shared instance for changes");
            OwnerCheck::Unknown(ready_from(&share))
        }
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "could not read the share list");
            OwnerCheck::NotShared
        }
    }
}

pub async fn load_is_shared(cluster_id: ClusterId) -> bool {
    let Ok(state) = launcher::state() else {
        return false;
    };
    off_ui(async move {
        let store = sharing::default_store(state.auth.clone());
        let ledger = sharing::default_ledger()?;
        oneclient_core::LauncherResult::Ok(ledger.find(cluster_id, store.name()).await?.is_some())
    })
    .await
    .unwrap_or(false)
}

async fn collaborator_check(state: Arc<LauncherState>, cluster_id: ClusterId) -> OwnerCheck {
    let checked = off_ui(async move {
        let links = sharing::default_linked_ledger()?;
        let Some(link) = links.find(cluster_id).await? else {
            return oneclient_core::LauncherResult::Ok(None);
        };
        let store = sharing::default_store(state.auth.clone());
        let remote = store.describe(&link.code).await?;
        Ok(
            (remote.role == ShareRole::Collaborator).then(|| ShareReady {
                expires: remote.expires_at.map(|at| {
                    at.with_timezone(&chrono::Local)
                        .format("%-d %B %Y")
                        .to_string()
                }),
                ..ready_from(&PublishedShare {
                    link: link.code.web_link(),
                    code: link.code,
                    manage_token: String::new(),
                    expires_at: None,
                })
            }),
        )
    })
    .await;
    match checked {
        Ok(Some(ready)) => OwnerCheck::Collaborator(ready),
        Ok(None) => OwnerCheck::NotShared,
        Err(err) => {
            tracing::info!(cluster_id, error = %err, "could not check whether this copy can update its share");
            OwnerCheck::NotShared
        }
    }
}

fn share_code(pretty: &str) -> Result<ShareCode, String> {
    ShareCode::parse(pretty).ok_or_else(|| t("oneclient.actions.share.code_invalid").to_string())
}

pub async fn load_collaborators(code: String) -> Result<Vec<Collaborator>, String> {
    let code = share_code(&code)?;
    let state = launcher::state().map_err(|err| err.to_string())?;
    off_ui(async move {
        let store = sharing::default_store(state.auth.clone());
        store.collaborators(&code).await
    })
    .await
    .map_err(|err| err.to_string())
}

pub async fn add_collaborator(code: String, username: String) -> Result<Collaborator, String> {
    let code = share_code(&code)?;
    let state = launcher::state().map_err(|err| err.to_string())?;
    off_ui(async move {
        let store = sharing::default_store(state.auth.clone());
        store.add_collaborator(&code, username.trim()).await
    })
    .await
    .map_err(|err| err.to_string())
}

pub async fn remove_collaborator(code: String, uuid: uuid::Uuid) -> Result<(), String> {
    let code = share_code(&code)?;
    let state = launcher::state().map_err(|err| err.to_string())?;
    off_ui(async move {
        let store = sharing::default_store(state.auth.clone());
        store.remove_collaborator(&code, uuid).await
    })
    .await
    .map_err(|err| err.to_string())
}

pub async fn measure_share(cluster_id: ClusterId, options: ExportOptions) -> Option<u64> {
    let state = launcher::state().ok()?;
    let mut task = tokio::task::JoinSet::new();
    task.spawn(async move { sharing::measure_share(&state, cluster_id, options).await });
    task.join_next()
        .await?
        .ok()?
        .inspect_err(|err| tracing::warn!(cluster_id, error = %err, "could not measure the share"))
        .ok()
}

pub async fn load_setting_files(cluster_id: ClusterId) -> Vec<SettingFile> {
    let Ok(state) = launcher::state() else {
        return Vec::new();
    };
    match off_ui(async move { list_setting_files(&state, cluster_id).await }).await {
        Ok(files) => files,
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "could not list the instance's settings files");
            Vec::new()
        }
    }
}

pub async fn load_embedded_files(
    cluster_id: ClusterId,
    mode: ExportMode,
) -> Option<Vec<SettingFile>> {
    let state = launcher::state().ok()?;
    off_ui(async move { list_embedded_files(&state, cluster_id, mode).await })
        .await
        .inspect_err(|err| {
            tracing::warn!(cluster_id, error = %err, "could not list the files the share would carry");
        })
        .ok()
}

pub(super) fn share_preview(source: &ModpackSource) -> Option<SharedPreview> {
    let ModpackSource::File(path) = source else {
        return None;
    };
    pending_links(|links| {
        links
            .get(path)
            .map(|(code, remote)| preview_of(code, remote))
    })
}

fn preview_of(code: &ShareCode, remote: &RemoteShare) -> SharedPreview {
    let Some(contents) = &remote.contents else {
        return SharedPreview {
            code: code.pretty(),
            files: Vec::new(),
            settings: 0,
            truncated: false,
        };
    };
    let mut files: Vec<SharedPreviewFile> = contents
        .files
        .iter()
        .map(|file| SharedPreviewFile {
            name: file.name().to_string(),
            source: source_label(file.source.as_deref()),
            verified: file.is_verified(),
        })
        .collect();
    files.sort_by(|a, b| {
        a.verified
            .cmp(&b.verified)
            .then_with(|| a.name.cmp(&b.name))
    });
    let truncated = contents.truncated || files.len() > MAX_PREVIEW_FILES;
    files.truncate(MAX_PREVIEW_FILES);
    SharedPreview {
        code: code.pretty(),
        files,
        settings: contents.settings.len(),
        truncated,
    }
}

fn source_label(source: Option<&str>) -> &'static str {
    match source {
        Some("modrinth") => "Modrinth",
        Some("curseforge") => "CurseForge",
        Some("github") => "GitHub",
        Some("gitlab") => "GitLab",
        Some("embedded") => t("oneclient.actions.share.source.embedded"),
        _ => t("oneclient.actions.share.source.other"),
    }
}

async fn pick_export_file(cluster_name: &str) -> Option<PathBuf> {
    let stem = ClusterManager::sanitize_name(cluster_name);
    let stem = if stem.is_empty() {
        "instance".to_string()
    } else {
        stem
    };

    let mut dialog = rfd::AsyncFileDialog::new()
        .set_title(t("oneclient.actions.share.dialog.title"))
        .set_file_name(format!("{stem}.{SHARE_EXTENSION}"))
        .add_filter(
            t("oneclient.actions.share.dialog.filter"),
            &[SHARE_EXTENSION],
        );
    if let Some(dir) =
        directories::UserDirs::new().and_then(|dirs| dirs.download_dir().map(PathBuf::from))
    {
        dialog = dialog.set_directory(dir);
    }

    let mut path = dialog.save_file().await?.path().to_path_buf();
    if path.extension().and_then(|ext| ext.to_str()) != Some(SHARE_EXTENSION) {
        path.set_extension(SHARE_EXTENSION);
    }
    Some(path)
}

fn export_details(report: &ShareExportReport) -> String {
    let mut body = String::new();
    if !report.embedded.is_empty() {
        body.push(' ');
        body.push_str(&tf(
            "oneclient.actions.share.exported.embedded",
            &[&count_label(
                report.embedded.len(),
                t("oneclient.actions.share.file.one"),
                t("oneclient.actions.share.file.other"),
            )],
        ));
    }
    if report.settings > 0 {
        body.push(' ');
        body.push_str(&count_label(
            report.settings,
            t("oneclient.actions.share.exported.settings.one"),
            t("oneclient.actions.share.exported.settings.other"),
        ));
    }
    if !report.skipped_settings.is_empty() {
        body.push(' ');
        body.push_str(&tf(
            "oneclient.actions.share.exported.skipped_settings",
            &[
                &count_label(
                    report.skipped_settings.len(),
                    t("oneclient.actions.share.settings_file.one"),
                    t("oneclient.actions.share.settings_file.other"),
                ),
                &listed(report.skipped_settings.iter().cloned()),
            ],
        ));
    }
    if !report.missing.is_empty() {
        body.push(' ');
        body.push_str(&tf(
            "oneclient.actions.share.exported.missing",
            &[
                &count_label(
                    report.missing.len(),
                    t("oneclient.actions.share.file.one"),
                    t("oneclient.actions.share.file.other"),
                ),
                &listed(report.missing.iter().cloned()),
            ],
        ));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_read_naturally() {
        assert_eq!(count_label(1, "%s file", "%s files"), "1 file");
        assert_eq!(count_label(4, "%s file", "%s files"), "4 files");
    }
}
