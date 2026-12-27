use freya::prelude::*;
use freya::router::RouterContext;

use crate::components::Button;
use crate::hooks::{
    ClusterAction, use_active_cluster_id, use_cluster, use_cluster_mutation, use_game_snapshot,
};
use crate::i18n::{t, tf};
use crate::routes::Route;
use crate::theme::{colors, text_size};
use crate::view::app::cluster::dialog;

#[derive(PartialEq)]
pub struct DeleteInstanceModal {
    cluster_id: i64,
    name: String,
    on_close: EventHandler<()>,
    stay: bool,
}

impl DeleteInstanceModal {
    pub fn new(cluster_id: i64, name: String, on_close: impl Into<EventHandler<()>>) -> Self {
        Self {
            cluster_id,
            name,
            on_close: on_close.into(),
            stay: false,
        }
    }

    pub fn stay_on_page(mut self) -> Self {
        self.stay = true;
        self
    }
}

impl Component for DeleteInstanceModal {
    fn render(&self) -> impl IntoElement {
        let mutation = use_cluster_mutation();
        let mut active_id = use_active_cluster_id();
        let game = use_game_snapshot();
        let cluster_id = self.cluster_id;
        let stay = self.stay;
        let in_use = game.is_in_use(cluster_id);
        let cluster = use_cluster(cluster_id);
        let dedicated = cluster.as_ref().is_none_or(|c| c.uses_dedicated_dir());
        let provisioned = cluster.as_ref().is_some_and(|c| !c.user_created);
        let warning = if dedicated {
            tf("oneclient.clusters.delete.warning.dedicated", &[&self.name])
        } else {
            tf("oneclient.clusters.delete.warning.shared", &[&self.name])
        };

        let close_scrim = self.on_close.clone();
        let close_cancel = self.on_close.clone();
        let close_delete = self.on_close.clone();

        let note = |text: &'static str| {
            label()
                .text(text)
                .font_size(text_size(12.))
                .color(colors::fg_secondary())
                .into_element()
        };
        let notes = (provisioned || in_use).then(|| {
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(8.)
                .maybe_child(provisioned.then(|| note(t("oneclient.clusters.delete.provisioned"))))
                .maybe_child(in_use.then(|| note(t("oneclient.clusters.delete.running"))))
                .into_element()
        });

        dialog(
            t("oneclient.clusters.delete.title").to_string(),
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
                    .enabled(!in_use)
                    .on_press(move |_| {
                        mutation.mutate(ClusterAction::DeleteInstance { cluster_id });
                        if *active_id.peek() == Some(cluster_id) {
                            *active_id.write() = None;
                        }
                        if !stay {
                            let _ = RouterContext::get().push(Route::Home {});
                        }
                        close_delete.call(());
                    })
                    .text(t("oneclient.common.delete"))
                    .into_element(),
            ],
        )
    }
}
