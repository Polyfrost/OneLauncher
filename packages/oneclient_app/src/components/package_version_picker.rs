use freya::prelude::*;
use oneclient_content::packages::{ContentType, ProviderId, VersionSummary};
use oneclient_core::BrowserPackageUpdate;

use crate::components::Dropdown;
use crate::hooks::{
    VERSIONS_PAGE_SIZE, query_error, settled_or_loading, use_cluster, use_dispatch,
    use_package_versions_when,
};
use crate::i18n::{t, tf};

const MENU_W: f32 = 240.;

#[derive(Clone, PartialEq)]
pub struct PackageVersionPicker {
    pub cluster_id: i64,
    pub content_type: ContentType,
    pub provider: ProviderId,
    pub project_id: String,
    pub hash: String,
    pub name: String,
    pub version_id: String,
    pub version_label: String,
    pub bundle_name: String,
    pub bundle_version_id: Option<String>,
}

fn version_label(version: &VersionSummary) -> String {
    if version.version_number.is_empty() {
        version.name.clone()
    } else {
        version.version_number.clone()
    }
}

impl Component for PackageVersionPicker {
    fn render(&self) -> impl IntoElement {
        let mut armed = use_state(|| false);
        let cluster = use_cluster(self.cluster_id);
        let dispatch = use_dispatch();

        let game_version = cluster.as_ref().map(|c| c.mc_version.clone());
        let loader = cluster
            .as_ref()
            .map(|c| c.mc_loader)
            .filter(|loader| self.content_type == ContentType::Mod && loader.is_modded());
        let query = use_package_versions_when(
            *armed.read() && cluster.is_some(),
            self.provider,
            self.project_id.clone(),
            game_version,
            loader,
            0,
            VERSIONS_PAGE_SIZE,
        );

        let versions: Vec<VersionSummary> = settled_or_loading(&query)
            .map(|page| page.items)
            .unwrap_or_default()
            .into_iter()
            .filter(|version| !version.blocked)
            .collect();

        let mut choices: Vec<(String, String)> = versions
            .iter()
            .map(|version| {
                let label = version_label(version);
                let label = if version.version_id == self.version_id {
                    tf(
                        "oneclient.components.package_version_picker.installed",
                        &[&label],
                    )
                } else if self.bundle_version_id.as_deref() == Some(&version.version_id) {
                    tf(
                        "oneclient.components.package_version_picker.bundled",
                        &[&label],
                    )
                } else {
                    label
                };
                (version.version_id.clone(), label)
            })
            .collect();
        if let Some(bundled) = self.bundle_version_id.as_ref().filter(|id| {
            (settled_or_loading(&query).is_some() || query_error(&query).is_some())
                && !choices.iter().any(|(v, _)| v == *id)
        }) {
            choices.push((
                bundled.clone(),
                t("oneclient.components.package_version_picker.bundled_unlisted").to_string(),
            ));
        }

        let options: Vec<String> = if !choices.is_empty() {
            choices.iter().map(|(_, label)| label.clone()).collect()
        } else if query_error(&query).is_some() {
            vec![t("oneclient.components.package_version_picker.failed").to_string()]
        } else if settled_or_loading(&query).is_some() {
            vec![t("oneclient.components.package_version_picker.none").to_string()]
        } else {
            vec![t("oneclient.components.package_version_picker.loading").to_string()]
        };

        let picker = self.clone();
        Dropdown::new(self.version_label.clone(), options)
            .fit(MENU_W)
            .height(Size::px(20.))
            .tooltip(t("oneclient.components.package_version_picker.tooltip"))
            .on_open(move |()| armed.set_if_modified(true))
            .on_select(move |idx: usize| {
                let Some((version_id, label)) = choices.get(idx) else {
                    return;
                };
                if *version_id == picker.version_id
                    && picker.bundle_version_id.as_ref() != Some(version_id)
                {
                    return;
                }
                dispatch.switch_package_version(
                    BrowserPackageUpdate {
                        cluster_id: picker.cluster_id,
                        hash: picker.hash.clone(),
                        provider: picker.provider,
                        project_id: picker.project_id.clone(),
                        installed_version_id: picker.version_id.clone(),
                        installed_version_name: picker.version_label.clone(),
                        latest_version_id: version_id.clone(),
                        latest_version_name: label.clone(),
                        display_name: picker.name.clone(),
                        skipped: false,
                    },
                    picker.bundle_name.clone(),
                    picker.bundle_version_id.clone(),
                );
            })
    }
}
