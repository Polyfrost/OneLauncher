use freya::prelude::*;

use crate::components::Button;
use crate::hooks::{use_cluster, use_game_snapshot};
use crate::i18n::{t, tf};
use crate::theme::{colors, text_size};
use crate::view::app::cluster::dialog;

#[derive(PartialEq)]
pub struct ResetInstanceModal {
    cluster_id: i64,
    name: String,
    on_close: EventHandler<()>,
    on_reset: EventHandler<()>,
}

impl ResetInstanceModal {
    pub fn new(
        cluster_id: i64,
        name: String,
        on_close: impl Into<EventHandler<()>>,
        on_reset: impl Into<EventHandler<()>>,
    ) -> Self {
        Self {
            cluster_id,
            name,
            on_close: on_close.into(),
            on_reset: on_reset.into(),
        }
    }
}

impl Component for ResetInstanceModal {
    fn render(&self) -> impl IntoElement {
        let game = use_game_snapshot();
        let cluster_id = self.cluster_id;
        let running = game.is_running(cluster_id);
        let cluster = use_cluster(cluster_id);
        let shared = cluster.as_ref().is_some_and(|c| !c.uses_dedicated_dir());
        let modpack = cluster
            .as_ref()
            .is_some_and(|c| c.linked_modpack_hash.is_some());

        let warning = match (shared, modpack) {
            (true, false) => tf("oneclient.clusters.reset.warning.shared", &[&self.name]),
            (true, true) => tf(
                "oneclient.clusters.reset.warning.shared_modpack",
                &[&self.name],
            ),
            (false, false) => tf("oneclient.clusters.reset.warning.dedicated", &[&self.name]),
            (false, true) => tf(
                "oneclient.clusters.reset.warning.dedicated_modpack",
                &[&self.name],
            ),
        };

        let close_scrim = self.on_close.clone();
        let close_cancel = self.on_close.clone();
        let close_reset = self.on_close.clone();
        let on_reset = self.on_reset.clone();

        let note = |text: &'static str| {
            label()
                .text(text)
                .font_size(text_size(12.))
                .color(colors::fg_secondary())
                .into_element()
        };
        let notes = (shared || running).then(|| {
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(8.)
                .maybe_child(shared.then(|| note(t("oneclient.clusters.reset.shared_note"))))
                .maybe_child(running.then(|| note(t("oneclient.clusters.reset.running"))))
                .into_element()
        });

        dialog(
            t("oneclient.clusters.reset.title").to_string(),
            warning,
            notes,
            move || close_scrim.call(()),
            [
                Button::new()
                    .secondary()
                    .on_press(move |_| close_cancel.call(()))
                    .text(t("oneclient.common.cancel"))
                    .into_element(),
                Button::new()
                    .danger()
                    .enabled(!running)
                    .on_press(move |_| {
                        on_reset.call(());
                        close_reset.call(());
                    })
                    .text(t("oneclient.common.reset"))
                    .into_element(),
            ],
        )
    }
}
