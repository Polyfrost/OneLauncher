use super::*;

impl Actions {
    async fn wait_for_bundle_downloads(&self) -> bool {
        let prompt = Prompt::new(
            t("oneclient.actions.launch_updates_slow.title"),
            t("oneclient.actions.launch_updates_slow.body"),
        )
        .option(
            Choice::primary("wait", t("oneclient.actions.launch_updates_slow.wait")),
            true,
        )
        .option(
            Choice::new("play", t("oneclient.actions.launch_updates_slow.play")),
            false,
        );
        match self.events().ask(prompt).await {
            Ok(chosen) => chosen.is_some_and(|chosen| chosen.value),
            Err(err) => {
                tracing::warn!(error = %err, "could not ask about slow bundle downloads");
                false
            }
        }
    }

    async fn resolve_bundle_updates_before_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
        manual: bool,
    ) -> Option<UpdateCheck> {
        if !manual && !oneclient_core::game::bundle_check_due(cluster_id) {
            tracing::debug!(cluster_id, "bundle update check skipped, checked recently");
            return Some(UpdateCheck::default());
        }

        let content = state.services.content();

        if let Ok(false) = oneclient_core::cluster_has_bundle_content(cluster_id, &content).await {
            tracing::debug!(cluster_id, "bundle update check skipped, no bundle content");
            return Some(UpdateCheck::default());
        }

        self.station
            .clone()
            .write_channel(AppChannel::Launcher)
            .launcher
            .syncing_bundles = true;

        let synced = off_ui({
            let state = state.clone();
            async move {
                oneclient_core::game::sync_bundle_catalog_for_launch(&state, cluster_id, manual)
                    .await
            }
        })
        .await;

        self.station
            .clone()
            .write_channel(AppChannel::Launcher)
            .launcher
            .syncing_bundles = false;

        // Bundle content is forced, so the update mode never gates it and the
        // modal never lists it
        // A failed update leaves the cluster half updated, e.g. a mod that
        // needs a newer library next to the old library, so one retry then
        // refuse to launch rather than hand Fabric a set that cannot load
        let mut started = Instant::now();
        let outcome = loop {
            let outcome = off_ui({
                let state = state.clone();
                async move {
                    oneclient_core::game::apply_bundle_updates_for_launch(
                        &state, cluster_id, manual,
                    )
                    .await
                }
            })
            .await;
            if !outcome.timed_out || !self.wait_for_bundle_downloads().await {
                break outcome;
            }
            started = Instant::now();
        };
        let budget_left =
            || (!manual).then(|| BUNDLE_APPLY_BUDGET.saturating_sub(started.elapsed()));
        if synced && outcome.settled {
            oneclient_core::game::record_bundle_check(cluster_id);
        }
        let changed = outcome.changed;
        if outcome.gave_up {
            return Some(UpdateCheck {
                found: changed,
                failed: true,
                bundle_budget: budget_left(),
            });
        }
        let incomplete = !synced || outcome.incomplete;
        let failures = outcome.failures;

        if changed {
            crate::hooks::invalidate_cluster_queries().await;
        }

        if failures.is_empty() {
            if manual && changed {
                self.notify(t("oneclient.actions.update_check.bundles_updated.title"))
                    .body(t("oneclient.actions.update_check.bundles_updated.body"))
                    .send();
            }
            return Some(UpdateCheck {
                found: changed,
                failed: incomplete,
                bundle_budget: budget_left(),
            });
        }

        let details = failures.join("\n");
        let (title, body) = if manual {
            (
                t("oneclient.actions.update_check.mods_failed.title"),
                tf(
                    "oneclient.actions.update_check.mods_failed.body",
                    &[&failures.len(), &details],
                ),
            )
        } else {
            (
                t("oneclient.actions.launch_updates_failed.title"),
                tf(
                    "oneclient.actions.launch_updates_failed.body",
                    &[&failures.len(), &details],
                ),
            )
        };
        state
            .services
            .events
            .notify(title)
            .body(body)
            .error()
            .send();
        None
    }

    /// The check runs and the cache is written whatever the mode says keeping
    /// the package manager's "Update available" markers honest
    ///
    /// Returns once the launch may proceed nothing is still downloading then
    /// Never fails the launch every error logs and lets the game start
    async fn resolve_package_updates_before_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
        manual: bool,
    ) -> Option<bool> {
        let plan = off_ui({
            let state = state.clone();
            async move {
                oneclient_core::game::plan_package_updates_for_launch(&state, cluster_id, manual)
                    .await
            }
        })
        .await?;

        match plan {
            oneclient_core::game::LaunchUpdatePlan::Nothing => Some(false),
            oneclient_core::game::LaunchUpdatePlan::Apply(updates) => self
                .apply_updates_for_launch(state, &updates)
                .await
                .then_some(true),
            oneclient_core::game::LaunchUpdatePlan::Prompt(updates) => {
                let group =
                    crate::install::package_update_group(cluster_id, &updates, &state.services)
                        .await?;
                let chosen = self.prompt_package_updates(group).await;
                (chosen.is_empty() || self.apply_updates_for_launch(state, &chosen).await)
                    .then_some(true)
            }
        }
    }

    pub(super) async fn run_update_checks(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
        manual: bool,
    ) -> Option<UpdateCheck> {
        let pack = self.offer_modpack_update(state, cluster_id, manual).await?;
        let loader = crate::loader_update::offer_before_launch(self, cluster_id, manual).await;
        self.resolve_bundle_choices_before_launch(state, cluster_id)
            .await;
        let bundles = self
            .resolve_bundle_updates_before_launch(state, cluster_id, manual)
            .await?;
        let packages = self
            .resolve_package_updates_before_launch(state, cluster_id, manual)
            .await;
        Some(UpdateCheck {
            found: pack.found || loader == Some(true) || bundles.found || packages == Some(true),
            failed: pack.failed || loader.is_none() || bundles.failed || packages.is_none(),
            bundle_budget: bundles.bundle_budget,
        })
    }

    /// One grouped progress notification so the pre-launch pause shows something
    pub(super) async fn apply_updates_for_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        updates: &[oneclient_core::BrowserPackageUpdate],
    ) -> bool {
        let state = state.clone();
        let updates = updates.to_vec();
        let total = updates.len();
        let (applied, session_id) = off_ui(async move {
            oneclient_core::install::apply_package_updates(
                &state,
                &updates,
                t("oneclient.actions.package_updates.updating"),
            )
            .await
        })
        .await;
        let spec = (applied > 0).then(|| NotificationSpec {
            title: t("oneclient.actions.package_updates.updated.title").to_string(),
            body: if applied == 1 {
                tf(
                    "oneclient.actions.package_updates.updated.body.one",
                    &[&applied],
                )
            } else {
                tf(
                    "oneclient.actions.package_updates.updated.body.other",
                    &[&applied],
                )
            },
            level: Level::Info,
            icon: Some(IconType::DownloadCloud02),
            progress: None,
            actions: Vec::new(),
            toast_only: true,
        });

        self.with_engine(|app| {
            app.notifications
                .finish_grouped_as_actions(&mut app.inbox, session_id, spec);
        });

        crate::hooks::invalidate_cluster_queries().await;

        if applied > 0 {
            crate::hooks::invalidate_cluster_queries().await;
        }

        applied == total
    }

    async fn resolve_bundle_choices_before_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
    ) {
        let bundles = match off_ui({
            let state = state.clone();
            async move {
                oneclient_content::bundles::pending_bundle_choices(
                    cluster_id,
                    state.bundles.as_ref(),
                    &state.services.content(),
                )
                .await
            }
        })
        .await
        {
            Ok(bundles) if !bundles.is_empty() => bundles,
            Ok(_) => return,
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "could not read the bundles to ask about, launching anyway");
                return;
            }
        };

        let choices_for: Vec<String> = bundles.iter().map(|a| a.manifest.name.clone()).collect();
        let held = match oneclient_db::dao::cluster_bundle::list_bundle_tracked(
            &state.services.db,
            cluster_id,
        )
        .await
        {
            Ok(tracked) => tracked
                .into_iter()
                .filter_map(|row| row.bundle_name)
                .collect(),
            Err(err) => {
                tracing::warn!(cluster_id, error = %err, "could not read what the cluster holds, launching without asking about bundles");
                return;
            }
        };
        let choices = BundleChoices {
            held,
            cluster_name: crate::install::cluster_display_name(cluster_id, &state.services).await,
            bundles: bundles
                .iter()
                .map(|a| (a.manifest.name.clone(), a.display_name()))
                .collect(),
        };
        let (done, wait) = tokio::sync::oneshot::channel();
        self.with_engine(move |state| {
            state.notifications.open_bundle_choices(choices, done);
            state.center_open = false;
        });
        let Ok(Some(chosen)) = wait.await else { return };

        let choices: Vec<_> = choices_for
            .iter()
            .map(|name| (name.clone(), chosen.contains(name)))
            .collect();
        if let Err(err) = off_ui({
            let state = state.clone();
            async move {
                oneclient_content::bundles::set_bundle_choices(
                    cluster_id,
                    &choices,
                    &state.services.content(),
                )
                .await
            }
        })
        .await
        {
            tracing::warn!(cluster_id, error = %err, "could not record the bundle choices");
        }
    }

    pub(super) async fn resolve_optional_mods_before_launch(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
    ) -> OptionalModsOutcome {
        let pending = match off_ui({
            let state = state.clone();
            async move {
                oneclient_core::pending_optional_mods(
                    cluster_id,
                    state.bundles.as_ref(),
                    &state.services.content(),
                )
                .await
            }
        })
        .await
        {
            Ok(pending) => pending,
            Err(err) => {
                tracing::warn!(
                    cluster_id,
                    error = %err,
                    "could not read queued optional mods, launching anyway"
                );
                return OptionalModsOutcome::Launch;
            }
        };

        // `pending_optional_mods` already drops everything the player turned
        // down, so an empty list here means there is nothing left to ask
        let Some(group) =
            crate::install::pending_optional_group(cluster_id, &pending, &state.services).await
        else {
            return OptionalModsOutcome::Launch;
        };

        let (done, wait) = tokio::sync::oneshot::channel();
        self.with_engine(move |state| {
            state
                .notifications
                .open_optional_mods(vec![group], Some(done));
            state.center_open = false;
        });

        wait.await.unwrap_or(OptionalModsOutcome::Launch)
    }

    pub(super) async fn prompt_package_updates(
        &self,
        group: PackageUpdateGroup,
    ) -> Vec<oneclient_core::BrowserPackageUpdate> {
        let (done, wait) = tokio::sync::oneshot::channel();

        self.with_engine(move |state| {
            state
                .notifications
                .open_package_updates(vec![group], Some(done));
            state.center_open = false;
        });

        wait.await.unwrap_or_default()
    }

    pub fn apply_package_update(&self, update: oneclient_core::BrowserPackageUpdate) {
        if self.refuse_during_update_check(update.cluster_id) {
            return;
        }
        let actions = self.clone();
        let write = ClusterWrite::take(update.cluster_id);
        spawn_global(async move {
            let _write = write;
            let Ok(state) = launcher::state() else { return };

            let (result, session_id) = off_ui({
                let update = update.clone();
                async move {
                    let session = oneclient_events::GroupedProgressSession::start(
                        &state.services.events,
                        tf(
                            "oneclient.actions.package_update.updating",
                            &[&update.display_name],
                        ),
                    );
                    let child = session.child(
                        update.display_name.clone(),
                        1,
                        oneclient_events::TaskCategory::Packages,
                    );

                    let result = oneclient_core::apply_browser_package_update(
                        &update,
                        Some(&child),
                        &state.services.content(),
                    )
                    .await;

                    child.finish();
                    (result, session.detach())
                }
            })
            .await;

            let spec = match &result {
                Ok(_) => NotificationSpec {
                    title: t("oneclient.actions.package_update.updated.title").to_string(),
                    body: tf(
                        "oneclient.actions.package_update.updated.body",
                        &[&update.display_name, &update.latest_version_name],
                    ),
                    level: Level::Info,
                    icon: Some(IconType::DownloadCloud02),
                    progress: None,
                    actions: Vec::new(),
                    toast_only: true,
                },
                Err(err) => NotificationSpec {
                    title: t("oneclient.actions.update_failed").to_string(),
                    body: err.to_string(),
                    level: Level::Error,
                    icon: None,
                    progress: None,
                    actions: Vec::new(),
                    toast_only: false,
                },
            };

            actions.with_engine(|app| {
                app.notifications
                    .finish_grouped_as_actions(&mut app.inbox, session_id, Some(spec));
            });

            // A failed update stays in the list so the user can retry
            if result.is_ok() {
                actions.with_engine(|app| {
                    app.notifications
                        .resolve_package_update(update.cluster_id, &update.hash);
                });
                crate::hooks::invalidate_cluster_queries().await;
            }
        });
    }

    /// The package stays marked out of date only the modal stops asking and
    /// only for this version
    pub fn skip_package_update(&self, cluster_id: ClusterId, hash: impl Into<String>) {
        let hash = hash.into();
        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else { return };
            if let Err(err) = oneclient_core::skip_browser_package_update(
                cluster_id,
                &hash,
                &state.services.content(),
            )
            .await
            {
                tracing::warn!(error = %err, "failed to record a skipped package update");
            }

            actions.with_engine(|app| {
                app.notifications.resolve_package_update(cluster_id, &hash);
            });
            crate::hooks::invalidate_cluster_queries().await;
        });
    }
}
