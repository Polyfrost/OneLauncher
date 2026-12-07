use freya::prelude::*;
use oneclient_auth::{AuthResult, MinecraftAccount};
use oneclient_core::LauncherState;
use oneclient_core::clusters::{account_prompt_skipped, last_account, set_account_prompt_skipped};
use oneclient_db::models::ClusterId;
use oneclient_events::{Choice, Prompt};
use uuid::Uuid;

use crate::hooks::{Actions, invalidate_auth_queries};
use crate::i18n::{t, tf};
use crate::launcher::{self, off_ui};
use crate::theme::MINECRAFT_FONT;

pub const ACCOUNT_CHOICE_SWITCH: &str = "account.switch";
pub const ACCOUNT_CHOICE_NEVER: &str = "account.never";

pub const NICK_MARK: char = '\u{2}';

enum AccountAnswer {
    Switch,
    Keep,
    Never,
}

pub async fn load_account_prompt_skipped(cluster_id: ClusterId) -> bool {
    let Ok(state) = launcher::state() else {
        return false;
    };
    match off_ui(async move { account_prompt_skipped(&state, cluster_id).await }).await {
        Ok(skipped) => skipped,
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "could not read whether the account prompt is skipped");
            false
        }
    }
}

pub async fn save_account_prompt_skipped(cluster_id: ClusterId, skipped: bool) {
    let Ok(state) = launcher::state() else {
        return;
    };
    if let Err(err) =
        off_ui(async move { set_account_prompt_skipped(&state, cluster_id, skipped).await }).await
    {
        tracing::warn!(cluster_id, error = %err, "could not save whether the account prompt is skipped");
    }
}

pub async fn choose_before_launch(
    actions: &Actions,
    state: &LauncherState,
    cluster_id: ClusterId,
    current: MinecraftAccount,
) -> AuthResult<Option<MinecraftAccount>> {
    match account_prompt_skipped(state, cluster_id).await {
        Ok(true) => return Ok(Some(current)),
        Ok(false) => {}
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "could not read whether the account prompt is skipped");
        }
    }
    let remembered = match last_account(state, cluster_id).await {
        Ok(remembered) => remembered,
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "could not read the last played account");
            None
        }
    };
    let accounts = state.auth.list_accounts().await;
    let Some(last) = account_to_offer(remembered, current.id, &accounts) else {
        return Ok(Some(current));
    };
    let Ok(cluster) = state.clusters.get(cluster_id).await else {
        return Ok(Some(current));
    };

    let prompt = switch_prompt(&cluster.name, &last.username, &current.username);
    let account = match actions.events().ask(prompt).await {
        Ok(Some(chosen)) => match chosen.value {
            AccountAnswer::Switch => last.clone(),
            AccountAnswer::Keep => return Ok(Some(current)),
            AccountAnswer::Never => {
                if let Err(err) = set_account_prompt_skipped(state, cluster_id, true).await {
                    tracing::warn!(cluster_id, error = %err, "could not stop asking about the account");
                }
                return Ok(Some(current));
            }
        },
        Ok(None) => return Ok(None),
        Err(err) => {
            tracing::warn!(cluster_id, error = %err, "account switch offer failed");
            return Ok(None);
        }
    };
    state.auth.set_default_account(Some(account.id)).await?;
    invalidate_auth_queries(Some(account.id)).await;
    actions.refresh_cloud_sync().await;
    Ok(Some(account))
}

fn account_to_offer(
    remembered: Option<Uuid>,
    current: Uuid,
    accounts: &[MinecraftAccount],
) -> Option<&MinecraftAccount> {
    let last = accounts.iter().find(|account| {
        Some(account.id) == remembered && account.id != current && !account.needs_sign_in()
    })?;
    let playable = last.is_microsoft() || accounts.iter().any(MinecraftAccount::is_microsoft);
    playable.then_some(last)
}

fn mark_nick(nick: &str) -> String {
    format!("{NICK_MARK}{nick}{NICK_MARK}")
}

fn nick_parts(text: &str) -> impl Iterator<Item = (&str, bool)> {
    text.split(NICK_MARK)
        .enumerate()
        .map(|(index, part)| (part, index % 2 == 1))
        .filter(|(part, _)| !part.is_empty())
}

pub fn nick_paragraph(text: &str) -> Paragraph {
    nick_parts(text).fold(paragraph(), |text, (part, is_nick)| {
        let span = Span::new(part.to_string());
        text.span(if is_nick {
            span.font_family(MINECRAFT_FONT)
                .font_weight(FontWeight::BOLD)
        } else {
            span
        })
    })
}

fn switch_prompt(cluster: &str, last: &str, current: &str) -> Prompt<AccountAnswer> {
    let last = mark_nick(last);
    let current = mark_nick(current);
    Prompt::new(
        t("oneclient.account_prompt.title"),
        tf(
            "oneclient.account_prompt.body",
            &[&cluster, &last, &current],
        ),
    )
    .option(
        Choice::primary(
            ACCOUNT_CHOICE_SWITCH,
            tf("oneclient.account_prompt.switch", &[&last]),
        ),
        AccountAnswer::Switch,
    )
    .option(
        Choice::new(
            "account.keep",
            tf("oneclient.account_prompt.keep", &[&current]),
        ),
        AccountAnswer::Keep,
    )
    .option(
        Choice::new(ACCOUNT_CHOICE_NEVER, t("oneclient.account_prompt.never")),
        AccountAnswer::Never,
    )
    .dismiss(t("oneclient.account_prompt.cancel"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneclient_auth::{AccountKind, offline_account};

    #[test]
    fn only_a_playable_account_that_differs_is_offered() {
        let offline = offline_account("Steve".to_string());
        let mut microsoft = offline_account("Alex".to_string());
        microsoft.kind = AccountKind::Microsoft;
        let other = offline_account("Other".to_string());
        let offer = |remembered, current: &MinecraftAccount, accounts: &[MinecraftAccount]| {
            account_to_offer(remembered, current.id, accounts).map(|account| account.id)
        };
        let both = [offline.clone(), microsoft.clone()];

        assert_eq!(offer(None, &microsoft, &both), None);
        assert_eq!(offer(Some(microsoft.id), &microsoft, &both), None);
        assert_eq!(offer(Some(other.id), &microsoft, &both), None);
        assert_eq!(offer(Some(offline.id), &microsoft, &both), Some(offline.id));
        assert_eq!(
            offer(Some(microsoft.id), &offline, &both),
            Some(microsoft.id)
        );
        assert_eq!(
            offer(Some(offline.id), &other, &[offline.clone(), other.clone()]),
            None
        );

        microsoft.signed_out = true;
        assert_eq!(
            offer(
                Some(microsoft.id),
                &offline,
                &[offline.clone(), microsoft.clone()]
            ),
            None
        );
    }

    #[test]
    fn only_the_nicks_are_marked() {
        let text = format!("{} or {}", mark_nick("Steve"), mark_nick("Alex"));
        let parts: Vec<_> = nick_parts(&text).collect();
        assert_eq!(parts, [("Steve", true), (" or ", false), ("Alex", true)]);
    }
}
