use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_core::{ImportTarget, MigrationSource};

use crate::hooks::{
    Actions, invalidate_cluster_queries, migration_detection, try_default_account,
    use_current_account, use_dispatch, use_migration, use_onboarding_selection,
    use_settings_snapshot,
};
use crate::i18n::t;
use crate::routes::Route;
use crate::theme::theme_display_name;

mod view;
use view::{SummaryView, summary_view};

#[derive(PartialEq)]
pub struct OnboardingSummary;

impl Component for OnboardingSummary {
    fn render(&self) -> impl IntoElement {
        let dispatch = use_dispatch();
        let migration_query = use_migration();
        let selection = use_onboarding_selection();
        let settings = use_settings_snapshot().settings;
        let account_query = use_current_account();

        let mut finishing = use_state(|| false);

        let language = selection.language.read().clone();
        let reduce_motion = *selection.reduce_motion.read();
        let account_name = try_default_account(&account_query)
            .map(|account| account.username.clone())
            .unwrap_or_else(|| t("oneclient.onboarding.summary.not_signed_in").to_string());

        let import_folder = selection.import_folder;
        let import_detection = migration_detection(&migration_query);

        let migration_summary = import_detection.as_ref().map(|detection| {
            let source_name = detection.source.display_name().to_string();
            let is_vanilla = detection.source == MigrationSource::Vanilla;
            match import_folder.read().clone() {
                Some(folder) => {
                    let files = if is_vanilla {
                        t("oneclient.onboarding.summary.minecraft_folder").to_string()
                    } else {
                        folder
                    };
                    (
                        source_name,
                        files,
                        t("oneclient.onboarding.migration.target.shared.title").to_string(),
                    )
                }
                None => (
                    source_name,
                    t("oneclient.onboarding.summary.no_files").to_string(),
                    String::new(),
                ),
            }
        });

        summary_view(
            SummaryView {
                language: &language,
                theme: theme_display_name(&settings.theme),
                reduce_motion,
                account_name,
                migration: migration_summary,
                finishing: *finishing.read(),
            },
            move |_| {
                if *finishing.peek() {
                    return;
                }
                finishing.set(true);
                if let (Some(detection), Some(folder)) =
                    (import_detection.as_ref(), import_folder.peek().clone())
                {
                    dispatch.import_launcher(detection.source, folder, ImportTarget::Shared);
                }
                finish_setup(dispatch.clone());
            },
        )
        .into_element()
    }
}

fn finish_setup(dispatch: Actions) {
    spawn(async move {
        invalidate_cluster_queries().await;
        dispatch.mark_onboarding_seen();
        let _ = RouterContext::get().replace(Route::Home {});
    });
}
