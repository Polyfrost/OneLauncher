use freya::prelude::*;
use oneclient_core::clusters::Cluster;

use crate::components::Button;
use crate::hooks::{settled_or_loading, use_clusters, use_dispatch, use_installs_snapshot};
use crate::i18n::{t, tf};
use crate::view::app::cluster::dialog;

#[derive(PartialEq)]
pub struct IncompatibleInstallPopup;

impl Component for IncompatibleInstallPopup {
    fn render(&self) -> impl IntoElement {
        let installs = use_installs_snapshot();
        let dispatch = use_dispatch();
        let clusters = settled_or_loading(&use_clusters());

        let Some(prompt) = installs.incompatible.front().cloned() else {
            return rect().into_element();
        };

        let close = dispatch.clone();
        let cancel = dispatch.clone();

        // Each warning is its own dialog, so a held Enter can't also answer the next one
        let key = format!(
            "{}:{}:{:?}",
            prompt.cluster_id, prompt.version_id, prompt.world
        );
        rect()
            .key(key)
            .child(dialog(
                install_warning_title(
                    t("oneclient.components.incompatible_install.title"),
                    clusters.as_deref(),
                    prompt.cluster_id,
                    prompt.world.as_deref(),
                ),
                tf(
                    "oneclient.components.incompatible_install.body",
                    &[&prompt.name],
                ),
                None,
                move || close.dismiss_incompatible_install(),
                [
                    Button::new()
                        .secondary()
                        .on_press(move |_| dispatch.install_incompatible_anyway(prompt.clone()))
                        .text(t("oneclient.components.incompatible_install.install"))
                        .into_element(),
                    Button::new()
                        .primary()
                        .on_press(move |_| cancel.dismiss_incompatible_install())
                        .text(t("oneclient.common.close"))
                        .into_element(),
                ],
            ))
            .into_element()
    }
}

/// Several warnings can wait at once, so each says where the install goes
pub(super) fn install_warning_title(
    title: &str,
    clusters: Option<&[Cluster]>,
    cluster_id: i64,
    world: Option<&str>,
) -> String {
    let instance = clusters
        .unwrap_or_default()
        .iter()
        .find(|cluster| cluster.id == cluster_id)
        .map(Cluster::display_name);
    [Some(title.to_string()), instance, world.map(str::to_string)]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ")
}
