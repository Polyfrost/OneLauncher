use super::*;

impl Actions {
    /// Takes back the links a Browse install added, with a retry when removal fails.
    pub fn undo_install(&self, undo: crate::install::InstallUndo, destination: String) {
        let cluster_id = undo.cluster_id;
        if self.refuse_during_update_check(cluster_id) {
            return;
        }
        let Ok(state) = launcher::state() else { return };
        // Before anything is marked busy so a repeat press has no effect at all
        if !undo.claim() {
            return;
        }
        let write = ClusterWrite::take(cluster_id);
        let actions = self.clone();
        // Off screen while it runs; the center entry stays until the undo succeeds
        self.with_engine(|app| app.notifications.hide_undo_toasts(&mut app.inbox, &undo));

        {
            let mut channel = self.station.clone().write_channel(AppChannel::Installs);
            for package in &undo.packages {
                channel
                    .installs
                    .begin(cluster_id, package.provider, package.project_id.clone());
            }
        }

        spawn_global(async move {
            let _write = write;
            let finish = |actions: &Actions| {
                let mut channel = actions.station.clone().write_channel(AppChannel::Installs);
                for package in &undo.packages {
                    channel
                        .installs
                        .finish(cluster_id, package.provider, &package.project_id);
                }
            };

            let report = off_ui({
                let state = state.clone();
                let undo = undo.clone();
                async move { crate::install::undo_install(&state, &undo).await }
            })
            .await;

            if !report.removed.is_empty() {
                // A plan made before this may count on what was just removed
                actions.replan_migrations_into(cluster_id);
                crate::hooks::invalidate_cluster_content_queries().await;
                state
                    .services
                    .events
                    .signal(oneclient_events::Signal::ClustersChanged);
            }

            finish(&actions);
            actions.notify_undo(&report, undo, destination);
        });
    }

    fn notify_undo(
        &self,
        report: &crate::install::UndoReport,
        undo: crate::install::InstallUndo,
        destination: String,
    ) {
        if let Some(err) = &report.error {
            self.with_engine(|app| {
                // The instance or notification may have been removed while Undo was running.
                if !app.inbox.iter().any(|entry| entry.offers_undo(&undo)) {
                    return;
                }
                // Keep the original destination even if the database is unavailable.
                let body = format!("{} · {}\n{err}", destination, report.target);
                undo.release();
                app.notifications.push_custom(
                    &mut app.inbox,
                    NotificationSpec {
                        title: t("oneclient.actions.undo.failed").to_string(),
                        body,
                        level: Level::Error,
                        icon: None,
                        progress: None,
                        actions: vec![NotificationAction {
                            label: t("oneclient.actions.undo.label").to_string(),
                            kind: crate::notifications::NotificationActionKind::UndoInstall(
                                undo,
                                destination,
                            ),
                        }],
                        toast_only: true,
                    },
                );
            });
            return;
        }

        // Spent either way: done, or nothing left to take back
        self.with_engine(|app| app.notifications.consume_undo(&mut app.inbox, &undo));

        if !report.target_removed {
            self.notify(t("oneclient.actions.undo.nothing.title"))
                .body(tf("oneclient.actions.undo.nothing.body", &[&report.target]))
                .toast_only()
                .send();
            return;
        }

        let dependencies = report.removed.len() - 1;
        let mut body = match dependencies {
            0 => tf("oneclient.actions.undo.done.body", &[&report.target]),
            1 => tf(
                "oneclient.actions.undo.done.with_dependencies.one",
                &[&report.target, &1],
            ),
            count => tf(
                "oneclient.actions.undo.done.with_dependencies.other",
                &[&report.target, &count],
            ),
        };
        if !report.kept.is_empty() {
            body.push(' ');
            body.push_str(&tf(
                "oneclient.actions.undo.done.kept",
                &[&report.kept.join(", ")],
            ));
        }

        self.notify(format!(
            "{} · {}",
            t("oneclient.actions.undo.done.title"),
            destination
        ))
        .body(body)
        .icon(IconType::Trash01)
        .toast_only()
        .send();
    }
}
