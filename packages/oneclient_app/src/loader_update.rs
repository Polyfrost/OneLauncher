use oneclient_core::clusters::{
    LoaderCheck, LoaderUpdateText, answer_loader_update, loader_update_check, loader_update_prompt,
};
use oneclient_db::models::ClusterId;

use crate::hooks::Actions;
use crate::i18n::{t, tf};
use crate::launcher;
use crate::launcher::off_ui;

const TEXT: LoaderUpdateText = LoaderUpdateText {
    title: || t("oneclient.loader_update.title").to_string(),
    body: |latest, current| tf("oneclient.loader_update.body", &[&latest, &current]),
    always: || t("oneclient.loader_update.always").to_string(),
    once: || t("oneclient.loader_update.once").to_string(),
    never: || t("oneclient.loader_update.never").to_string(),
    not_now: || t("oneclient.loader_update.not_now").to_string(),
};

pub async fn offer_before_launch(
    actions: &Actions,
    cluster_id: ClusterId,
    manual: bool,
) -> Option<bool> {
    let state = launcher::state().ok()?;

    let check = off_ui({
        let state = state.clone();
        async move { loader_update_check(&state, cluster_id, manual).await }
    })
    .await?;
    let (current, latest) = match check {
        LoaderCheck::Nothing => return Some(false),
        LoaderCheck::Updated(loader) => {
            actions
                .notify(t("oneclient.loader_update.updated.title"))
                .body(tf("oneclient.loader_update.updated.body", &[&loader]))
                .send();
            return Some(true);
        }
        LoaderCheck::Offer(current, latest) => (current, latest),
    };

    let prompt = loader_update_prompt(&current, &latest, &TEXT);
    let answer = match actions.events().ask(prompt).await {
        Ok(Some(chosen)) => chosen.value,
        Ok(None) => return Some(true),
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "loader update offer failed");
            return None;
        }
    };

    let result =
        off_ui(
            async move { answer_loader_update(&state, cluster_id, latest, answer, manual).await },
        )
        .await;
    if let Err(err) = result {
        tracing::warn!(cluster_id, error = %err, "could not apply the loader update choice");
        return None;
    }
    Some(true)
}
