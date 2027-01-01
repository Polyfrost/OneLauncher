use freya::prelude::*;

use crate::account_prompt::{load_account_prompt_skipped, save_account_prompt_skipped};
use crate::components::{IconType, toggle_controlled};
use crate::hooks::use_game_snapshot;
use crate::i18n::t;
use crate::view::app::settings::{resettable_when, settings_row};

#[derive(PartialEq)]
pub(super) struct AccountPromptRow {
    pub(super) cluster_id: i64,
}

impl Component for AccountPromptRow {
    fn render(&self) -> impl IntoElement {
        let cluster_id = self.cluster_id;
        let game = use_game_snapshot();
        let launching = game.is_launch_pending(cluster_id) || game.is_active(cluster_id);
        let mut asking = use_state(|| true);
        let mut saving = use_state(|| false);
        use_side_effect_with_deps(&launching, move |_| {
            spawn(async move {
                asking.set(!load_account_prompt_skipped(cluster_id).await);
            });
        });

        let enabled = *asking.read();
        let on_toggle: EventHandler<()> = (move |()| {
            if *saving.peek() {
                return;
            }
            saving.set(true);
            asking.set(!enabled);
            spawn(async move {
                save_account_prompt_skipped(cluster_id, enabled).await;
                saving.set(false);
            });
        })
        .into();

        settings_row(
            IconType::Users01,
            t("oneclient.cluster.settings.account_prompt.title"),
            t("oneclient.cluster.settings.account_prompt.description"),
            // Asking is the default
            resettable_when(
                toggle_controlled(enabled, on_toggle.clone()),
                !enabled,
                on_toggle,
            ),
        )
    }
}
