use super::*;

impl Actions {
    pub fn install_missing_mod(
        &self,
        cluster_id: ClusterId,
        mod_id: String,
        name: String,
        range: Option<oneclient_events::VersionRange>,
    ) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        {
            let mut channel = self.station.clone().write_channel(AppChannel::Installs);
            let installs = &mut channel.installs;
            if !matches!(
                installs.missing_mod_install(cluster_id, &mod_id),
                MissingModInstall::Idle | MissingModInstall::Finished(_)
            ) {
                return;
            }
            installs.begin_missing_lookup(cluster_id, &mod_id);
        }

        let actions = self.clone();
        spawn_global(async move {
            let Ok(state) = launcher::state() else {
                actions
                    .station
                    .clone()
                    .write_channel(AppChannel::Installs)
                    .installs
                    .end_missing_lookup(cluster_id, &mod_id, None);
                return;
            };

            let found = off_ui({
                let state = state.clone();
                let name = name.clone();
                let mod_id = mod_id.clone();
                let range = range.clone();
                async move {
                    let provider = state.services.packages.get(ProviderId::Modrinth)?;
                    oneclient_content::packages::find_mod_for_cluster(
                        provider,
                        &mod_id,
                        Some(&name),
                        range.as_ref(),
                        cluster_id,
                        &state.services.content(),
                    )
                    .await
                }
            })
            .await;

            let project_id = match &found {
                Ok(ModLookup::Found(target)) => Some(target.project_id.clone()),
                _ => None,
            };

            match found {
                Ok(ModLookup::Found(target)) => actions.start_install(
                    cluster_id,
                    ProviderId::Modrinth,
                    target.project_id,
                    target.version_id,
                    None,
                    false,
                    IncompatibleMode::Refuse,
                ),
                Ok(lookup) => state
                    .services
                    .events
                    .notify(tf("oneclient.actions.missing_mod.title", &[&name]))
                    .body(match lookup {
                        ModLookup::NoVersion { ranged: true } => {
                            tf("oneclient.actions.missing_mod.no_match_range", &[&name])
                        }
                        _ => tf("oneclient.actions.missing_mod.no_match", &[&name]),
                    })
                    .error()
                    .send(),
                Err(err) => state
                    .services
                    .events
                    .notify(t("oneclient.actions.install_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }

            actions
                .station
                .clone()
                .write_channel(AppChannel::Installs)
                .installs
                .end_missing_lookup(cluster_id, &mod_id, project_id);
        });
    }

    pub fn import_local_file(
        &self,
        cluster_id: ClusterId,
        content_type: ContentType,
        path: PathBuf,
    ) {
        self.import_local_files(cluster_id, vec![(path, content_type)]);
    }

    pub fn import_local_files(&self, cluster_id: ClusterId, files: Vec<(PathBuf, ContentType)>) {
        if files.is_empty() || self.refuse_during_update_check(cluster_id) {
            return;
        }

        let write = ClusterWrite::take(cluster_id);
        spawn_global(async move {
            let _write = write;
            let Ok(state) = launcher::state() else { return };
            let events = state.services.events.clone();
            let imported = off_ui({
                let state = state.clone();
                async move {
                    let _mutation = oneclient_content::packages::package_mutation_guard().await;
                    let report = oneclient_content::packages::PackageStore::import_local_files(
                        &files,
                        cluster_id,
                        &state.services.content(),
                    )
                    .await?;

                    let mut deferred = false;
                    for row in &report.imported {
                        let live = oneclient_content::packages::PackageStore::sync_live_content(
                            cluster_id,
                            row,
                            &state.services.content(),
                        )
                        .await
                        .unwrap_or(LiveSync::Skipped);

                        deferred |= live == LiveSync::Deferred;
                    }
                    Ok::<_, oneclient_content::ContentError>((report, deferred))
                }
            })
            .await;

            match imported {
                Ok((report, deferred)) => {
                    notify_import(
                        &events,
                        &report,
                        deferred && state.games.is_active(cluster_id),
                    );
                    let imported: Vec<String> =
                        report.imported.iter().map(|row| row.hash.clone()).collect();
                    let duplicates = off_ui({
                        let state = state.clone();
                        async move {
                            oneclient_core::game::shadowed_bundle_mods(&state, cluster_id).await
                        }
                    })
                    .await;
                    let copied = imported.iter().any(|hash| {
                        duplicates.copies.contains_key(hash)
                            || duplicates
                                .copies
                                .values()
                                .flatten()
                                .any(|copy| copy == hash)
                    });
                    // Set before the refetch so the mods list sees it when the new copies arrive
                    if copied {
                        *COPIES_REQUEST
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner) = Some((cluster_id, imported));
                    }
                    crate::hooks::invalidate_cluster_queries().await;
                    if copied {
                        let mods = crate::routes::Route::ClusterMods { cluster_id };
                        // Looked up now since closing the window mid-import drops its router
                        if let Some(router) = crate::layout::window_router() {
                            crate::routes::push_from_global_task(&router, &mods);
                        }
                    }
                }
                Err(err) => events
                    .notify(t("oneclient.actions.import_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        });
    }

    pub fn install_package(
        &self,
        cluster_id: ClusterId,
        provider: ProviderId,
        project_id: impl Into<String>,
        version_id: impl Into<String>,
        world: Option<String>,
        incompatible: IncompatibleMode,
    ) {
        // The browser's own install: the toast offers Undo for a new package
        self.start_install_with(
            cluster_id,
            provider,
            project_id.into(),
            version_id.into(),
            world,
            false,
            incompatible,
            true,
        );
    }

    pub fn install_flagged_anyway(&self, prompt: FlaggedInstallPrompt) {
        self.dismiss_flagged_install();
        self.start_install_with(
            prompt.cluster_id,
            prompt.provider,
            prompt.project_id,
            prompt.version_id,
            None,
            true,
            prompt.incompatible,
            prompt.offer_undo,
        );
    }

    pub fn install_incompatible_anyway(&self, prompt: IncompatibleInstallPrompt) {
        self.dismiss_incompatible_install();
        self.start_install_with(
            prompt.cluster_id,
            prompt.provider,
            prompt.project_id,
            prompt.version_id,
            prompt.world,
            prompt.allow_flagged,
            IncompatibleMode::Allow,
            prompt.offer_undo,
        );
    }

    pub fn dismiss_incompatible_install(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::Installs)
            .installs
            .incompatible
            .pop_front();
    }

    pub fn dismiss_flagged_install(&self) {
        self.station
            .clone()
            .write_channel(AppChannel::Installs)
            .installs
            .flagged
            .pop_front();
    }

    /// Installs started by the launcher itself, never offered an Undo
    #[allow(clippy::too_many_arguments)]
    pub(super) fn start_install(
        &self,
        cluster_id: ClusterId,
        provider: ProviderId,
        project_id: String,
        version_id: String,
        world: Option<String>,
        allow_flagged: bool,
        incompatible: IncompatibleMode,
    ) {
        self.start_install_with(
            cluster_id,
            provider,
            project_id,
            version_id,
            world,
            allow_flagged,
            incompatible,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn start_install_with(
        &self,
        cluster_id: ClusterId,
        provider: ProviderId,
        project_id: String,
        version_id: String,
        world: Option<String>,
        allow_flagged: bool,
        incompatible: IncompatibleMode,
        offer_undo: bool,
    ) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let request = PackageInstallKey {
            cluster_id,
            provider,
            project_id: project_id.clone(),
            version_id: version_id.clone(),
            world: world.clone(),
        };
        if self.station.peek().installs.has_package_request(&request) {
            return;
        }
        if !self
            .station
            .clone()
            .write_channel(AppChannel::Installs)
            .installs
            .begin_package_request(&request)
        {
            return;
        }

        let actions = self.clone();
        spawn_global(async move {
            let finish = |actions: &Actions| {
                actions
                    .station
                    .clone()
                    .write_channel(AppChannel::Installs)
                    .installs
                    .finish_package_request(&request);
            };

            let Ok(state) = launcher::state() else {
                finish(&actions);
                return;
            };

            let install = match off_ui({
                let state = state.clone();
                let project_id = project_id.clone();
                let version_id = version_id.clone();
                let world = world.clone();
                async move {
                    crate::install::install_package_with(
                        &state,
                        provider,
                        &project_id,
                        &version_id,
                        cluster_id,
                        world,
                        allow_flagged,
                        incompatible,
                        offer_undo,
                        &crate::install::TEXT,
                    )
                    .await
                }
            })
            .await
            {
                Ok(install) => install,
                Err(crate::install::InstallBlocked::Incompatible { name }) => {
                    let mut station = actions.station;
                    let mut app = station.write_channel(AppChannel::Installs);
                    app.installs
                        .incompatible
                        .push_back(IncompatibleInstallPrompt {
                            offer_undo,
                            cluster_id,
                            provider,
                            project_id: project_id.clone(),
                            version_id: version_id.clone(),
                            name,
                            allow_flagged,
                            world: world.clone(),
                        });
                    app.installs.finish_package_request(&request);
                    return;
                }
                Err(crate::install::InstallBlocked::Flagged(flagged)) => {
                    let mut station = actions.station;
                    let mut app = station.write_channel(AppChannel::Installs);
                    app.installs.flagged.push_back(FlaggedInstallPrompt {
                        offer_undo,
                        cluster_id,
                        provider,
                        project_id: project_id.clone(),
                        version_id: version_id.clone(),
                        name: flagged.name,
                        mc_version: flagged.mc_version,
                        explanation: flagged.explanation,
                        alternatives: flagged.alternatives,
                        incompatible,
                    });
                    app.installs.finish_package_request(&request);
                    return;
                }
            };

            actions
                .settle_install(&state, cluster_id, install, world)
                .await;

            finish(&actions);
        });
    }

    pub(in crate::hooks) async fn settle_install(
        &self,
        state: &Arc<oneclient_core::LauncherState>,
        cluster_id: ClusterId,
        install: crate::install::PackageInstall,
        world: Option<String>,
    ) {
        let spec = crate::install::install_notification(&install, cluster_id, state).await;
        let session_id = install.session_id.unwrap_or_else(uuid::Uuid::nil);
        self.with_engine(|app| {
            app.notifications
                .finish_grouped_as_actions(&mut app.inbox, session_id, Some(spec));
            app.notifications
                .trim_cluster_undos(&mut app.inbox, cluster_id);
        });

        if let Some(hash) = install.global_pack_hash.as_deref() {
            // Check after publishing so concurrent completions also see the older offer.
            match oneclient_content::bundles::sharing_clusters(
                cluster_id,
                hash,
                &state.services.content(),
            )
            .await
            {
                Ok(Some(owners)) if owners.len() > 1 => self.with_engine(|app| {
                    app.notifications
                        .consume_shared_undos(&mut app.inbox, hash, &owners);
                }),
                Err(err) => tracing::warn!(%err, "could not refresh shared pack Undo"),
                _ => {}
            }
        }

        if install.result.is_ok() {
            // Before the refresh below so the version list never renders
            // the moment where both copies read as active
            if let Err(err) = oneclient_content::packages::reconcile_duplicate_activity(
                cluster_id,
                &state.services.content(),
            )
            .await
            {
                tracing::warn!(%err, "failed to resolve duplicate package versions");
            }

            crate::hooks::invalidate_cluster_content_queries().await;
            if let Some(world) = world {
                crate::hooks::invalidate_world_contents(cluster_id, world).await;
            }

            state
                .services
                .events
                .signal(oneclient_events::Signal::ClustersChanged);
        }
    }

    pub(in crate::hooks) fn consume_cluster_undos(&self, cluster_id: ClusterId, keep_packs: bool) {
        self.with_engine(|app| {
            app.notifications
                .consume_cluster_undos(&mut app.inbox, cluster_id, keep_packs);
        });
    }

    /// What was removed by hand can't be undone any more
    pub(in crate::hooks) fn consume_removed_undo(&self, cluster_id: ClusterId, hash: &str) {
        self.with_engine(|app| {
            app.notifications
                .consume_shared_undos(&mut app.inbox, hash, &[cluster_id]);
        });
    }

    /// Shares the installs channel with [`Self::install_package`] so every row's
    /// button reads as busy while one is being acted on
    ///
    /// Recorded as a bundle override when a bundle owns the artifact otherwise
    /// the next sync puts the version straight back
    pub fn remove_package_version(
        &self,
        cluster_id: ClusterId,
        provider: ProviderId,
        project_id: impl Into<String>,
        hash: impl Into<String>,
        display_name: impl Into<String>,
    ) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let (project_id, hash, display_name) =
            (project_id.into(), hash.into(), display_name.into());
        let actions = self.clone();

        self.station
            .clone()
            .write_channel(AppChannel::Installs)
            .installs
            .begin(cluster_id, provider, project_id.clone());

        spawn_global(async move {
            let finish = |actions: &Actions| {
                actions
                    .station
                    .clone()
                    .write_channel(AppChannel::Installs)
                    .installs
                    .finish(cluster_id, provider, &project_id);
            };

            let Ok(state) = launcher::state() else {
                finish(&actions);
                return;
            };

            let result = {
                match oneclient_content::packages::idle_instance_package_guard(cluster_id).await {
                    Some(_) if oneclient_core::clusters::is_resetting(cluster_id) => {
                        Err(t("oneclient.mutations.blocked.reset_before_content").to_string())
                    }
                    Some(_instance) => {
                        let _mutation = oneclient_content::packages::package_mutation_guard().await;
                        oneclient_core::delete_artifact(
                            cluster_id,
                            &hash,
                            &state.services.content(),
                        )
                        .await
                        .map_err(|err| err.to_string())
                    }
                    None => Err(t("oneclient.actions.remove_busy").to_string()),
                }
            };
            let events = state.services.events.clone();
            match result {
                Ok(()) => {
                    actions.consume_removed_undo(cluster_id, &hash);
                    events
                        .notify(t("oneclient.actions.removed"))
                        .body(display_name)
                        .send();

                    // The row's next state is read off the cluster's content
                    // so refresh that before the busy flag drops
                    crate::hooks::invalidate_cluster_content_queries().await;
                    events.signal(oneclient_events::Signal::ClustersChanged);
                }
                Err(err) => events
                    .notify(t("oneclient.actions.remove_failed"))
                    .body(err)
                    .error()
                    .send(),
            }

            finish(&actions);
        });
    }

    pub fn install_bundle(
        &self,
        cluster_id: ClusterId,
        bundle_name: impl Into<String>,
        skip_compatibility: bool,
    ) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let bundle_name = bundle_name.into();
        let write = ClusterWrite::take(cluster_id);
        spawn_global(async move {
            let _write = write;
            let Ok(state) = launcher::state() else { return };
            let events = state.services.events.clone();
            match off_ui({
                let state = state.clone();
                let bundle_name = bundle_name.clone();
                async move {
                    let _mutation = oneclient_content::packages::package_mutation_guard().await;
                    oneclient_core::install_bundle(
                        cluster_id,
                        &bundle_name,
                        skip_compatibility,
                        state.bundles.as_ref(),
                        &state.services.content(),
                    )
                    .await
                }
            })
            .await
            {
                Ok(_) => {
                    events
                        .notify(t("oneclient.actions.installed"))
                        .body(tf("oneclient.actions.bundle_added", &[&bundle_name]))
                        .send();
                    events.signal(oneclient_events::Signal::ClustersChanged);
                }
                Err(err) => events
                    .notify(t("oneclient.actions.install_failed"))
                    .body(err.to_string())
                    .error()
                    .send(),
            }
        });
    }

    pub fn apply_bundle_updates(&self, cluster_id: ClusterId) {
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let actions = self.clone();
        let write = ClusterWrite::take(cluster_id);
        spawn_global(async move {
            let _write = write;
            let Ok(state) = launcher::state() else { return };
            let result = match off_ui({
                let state = state.clone();
                async move {
                    let _mutation = oneclient_content::packages::package_mutation_guard().await;
                    oneclient_core::apply_bundle_updates(
                        cluster_id,
                        state.bundles.as_ref(),
                        &state.services.content(),
                        None,
                    )
                    .await
                }
            })
            .await
            {
                Ok(result) => result,
                Err(err) => {
                    state
                        .services
                        .events
                        .notify(t("oneclient.actions.update_failed"))
                        .body(err.to_string())
                        .error()
                        .send();
                    return;
                }
            };

            if result.settled() {
                oneclient_core::game::record_bundle_check(cluster_id);
            }

            let failures: Vec<String> = result
                .failures()
                .chain(&result.downloads_failed)
                .cloned()
                .collect();
            if !failures.is_empty() {
                state
                    .services
                    .events
                    .notify(t("oneclient.actions.bundle_update.some_failed"))
                    .body(failures.join("\n"))
                    .error()
                    .send();
            }

            crate::hooks::invalidate_cluster_queries().await;
            if let Some(spec) =
                crate::install::cluster_update_notification(cluster_id, &result, &state.services)
                    .await
            {
                // The offers are queued by the sync itself and raised at launch
                // this path only reports what changed
                actions.push_notification(spec);
            }
        });
    }
}

fn notify_import(events: &oneclient_events::EventBus, report: &LocalImportReport, deferred: bool) {
    let failed = report.failed.len();

    let Some(mut body) = (match report.imported.as_slice() {
        [] => None,
        [only] => Some(tf(
            "oneclient.actions.local_import.added.one",
            &[&only.file_name],
        )),
        rows => Some(tf(
            "oneclient.actions.local_import.added.other",
            &[&rows.len()],
        )),
    }) else {
        let reason = report.failed.first().map_or_else(
            || t("oneclient.actions.local_import.nothing_read").to_string(),
            |(_, err)| err.to_string(),
        );

        events
            .notify(t("oneclient.actions.import_failed"))
            .body(reason)
            .error()
            .send();
        return;
    };

    if failed > 0 {
        body = tf(
            "oneclient.actions.local_import.with_failed",
            &[&body, &failed],
        );
    }

    if report.filed_as_packs > 0 {
        body = tf("oneclient.actions.local_import.filed_as_packs", &[&body]);
    }

    if deferred {
        body = tf("oneclient.actions.local_import.deferred", &[&body]);
    }

    if failed == 0 {
        events
            .notify(t("oneclient.actions.imported"))
            .body(body)
            .send();
        return;
    }

    events
        .notify(t("oneclient.actions.imported"))
        .body(body)
        .error()
        .send();
}
