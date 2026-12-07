use std::sync::{Mutex, PoisonError};

use freya::query::{
    Mutation, MutationCapability, MutationStateData, QueriesStorage, Query, QueryCapability,
    UseMutation, UseQuery, use_mutation, use_query,
};
use oneclient_auth::{AccountKind, LoginPageCopy, MicrosoftLoginSession, MinecraftAccount};
use oneclient_core::LauncherError;
use uuid::Uuid;

use crate::i18n::{t, tf};

const SIGN_OUT_LEAVE_LIMIT: std::time::Duration = std::time::Duration::from_secs(10);

fn login_page_copy() -> LoginPageCopy {
    LoginPageCopy {
        waiting_heading: t("oneclient.components.microsoft_login.page.waiting_heading").into(),
        waiting_body: t("oneclient.components.microsoft_login.page.waiting_body").into(),
        success_heading: t("oneclient.components.microsoft_login.page.success_heading").into(),
        success_body: t("oneclient.components.microsoft_login.page.success_body").into(),
        failed_heading: t("oneclient.components.microsoft_login.page.failed_heading").into(),
        failed_body: t("oneclient.components.microsoft_login.page.failed_body").into(),
    }
}

static HANDLED_LOGIN_CODE: Mutex<Option<String>> = Mutex::new(None);

pub fn login_code_already_handled(user_code: &str) -> bool {
    let mut handled = HANDLED_LOGIN_CODE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if handled.as_deref() == Some(user_code) {
        return true;
    }
    *handled = Some(user_code.to_string());
    false
}

pub fn reset_login_code_dedup() {
    *HANDLED_LOGIN_CODE
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ListAccountsKeys;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DefaultAccountKeys {
    pub fallback: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AccountKeys {
    pub id: Uuid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ListAccountsQuery;

impl QueryCapability for ListAccountsQuery {
    type Ok = Vec<MinecraftAccount>;
    type Err = LauncherError;
    type Keys = ListAccountsKeys;

    async fn run(&self, _keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        Ok(crate::launcher::state()?.auth.list_accounts().await)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DefaultAccountQuery;

impl QueryCapability for DefaultAccountQuery {
    type Ok = Option<MinecraftAccount>;
    type Err = LauncherError;
    type Keys = DefaultAccountKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let account = state.auth.default_account().await?;
        if account.is_some() || !keys.fallback {
            return Ok(account);
        }

        let accounts = state.auth.list_accounts().await;
        Ok(accounts.into_iter().next())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AccountQuery;

impl QueryCapability for AccountQuery {
    type Ok = Option<MinecraftAccount>;
    type Err = LauncherError;
    type Keys = AccountKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        Ok(crate::launcher::state()?.auth.get_account(keys.id).await)
    }
}

pub fn use_accounts() -> UseQuery<ListAccountsQuery> {
    use_query(Query::new(ListAccountsKeys, ListAccountsQuery))
}

pub fn use_default_account(fallback: bool) -> UseQuery<DefaultAccountQuery> {
    use_query(Query::new(
        DefaultAccountKeys { fallback },
        DefaultAccountQuery,
    ))
}

pub fn use_current_account() -> UseQuery<DefaultAccountQuery> {
    use_default_account(true)
}

pub fn use_account(id: Uuid) -> UseQuery<AccountQuery> {
    use_query(Query::new(AccountKeys { id }, AccountQuery))
}

pub fn try_accounts(query: &UseQuery<ListAccountsQuery>) -> Option<Vec<MinecraftAccount>> {
    super::state::settled_or_loading(query)
}

pub fn try_default_account(query: &UseQuery<DefaultAccountQuery>) -> Option<MinecraftAccount> {
    super::state::settled_or_loading(query).flatten()
}

pub fn try_account(query: &UseQuery<AccountQuery>) -> Option<MinecraftAccount> {
    super::state::settled_or_loading(query).flatten()
}

pub async fn invalidate_auth_queries(account_id: Option<Uuid>) {
    QueriesStorage::<ListAccountsQuery>::invalidate_matching(ListAccountsKeys).await;
    for fallback in [false, true] {
        QueriesStorage::<DefaultAccountQuery>::invalidate_matching(DefaultAccountKeys { fallback })
            .await;
    }
    if let Some(id) = account_id {
        QueriesStorage::<AccountQuery>::invalidate_matching(AccountKeys { id }).await;
    }
}

async fn notify_account_added(account: &MinecraftAccount) {
    let Ok(state) = crate::launcher::state() else {
        return;
    };
    state
        .services
        .events
        .notify(t("oneclient.mutations.accounts.added.title"))
        .body(tf(
            "oneclient.mutations.accounts.added.body",
            &[&account.username],
        ))
        .send();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BeginMicrosoftLoginMutation;

impl MutationCapability for BeginMicrosoftLoginMutation {
    type Ok = MicrosoftLoginSession;
    type Err = LauncherError;
    type Keys = ();

    async fn run(&self, _keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        Ok(crate::launcher::state()?
            .auth
            .begin_microsoft_login(login_page_copy())
            .await?)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FinishMicrosoftLoginMutation;

impl MutationCapability for FinishMicrosoftLoginMutation {
    type Ok = MinecraftAccount;
    type Err = LauncherError;
    type Keys = MicrosoftLoginSession;

    async fn run(&self, flow: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        Ok(crate::launcher::state()?
            .auth
            .finish_microsoft_login(flow.clone())
            .await?)
    }

    async fn on_settled(&self, _keys: &Self::Keys, result: &Result<Self::Ok, Self::Err>) {
        if let Ok(account) = result {
            invalidate_auth_queries(Some(account.id)).await;
            notify_account_added(account).await;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct CancelMicrosoftLoginMutation;

/// Keyed by the session's CSRF state token
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CancelMicrosoftLoginKeys {
    pub state_token: String,
}

impl MutationCapability for CancelMicrosoftLoginMutation {
    type Ok = ();
    type Err = LauncherError;
    type Keys = CancelMicrosoftLoginKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        crate::launcher::state()?
            .auth
            .cancel_microsoft_login(&keys.state_token)
            .await;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AddMicrosoftAccountMutation;

impl MutationCapability for AddMicrosoftAccountMutation {
    type Ok = MinecraftAccount;
    type Err = LauncherError;
    type Keys = ();

    async fn run(&self, _keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        let flow = state
            .auth
            .begin_microsoft_login(login_page_copy())
            .await?;
        Ok(state.auth.finish_microsoft_login(flow).await?)
    }

    async fn on_settled(&self, _keys: &Self::Keys, result: &Result<Self::Ok, Self::Err>) {
        if let Ok(account) = result {
            invalidate_auth_queries(Some(account.id)).await;
            notify_account_added(account).await;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AddOfflineAccountMutation;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AddOfflineAccountKeys {
    pub username: String,
}

impl MutationCapability for AddOfflineAccountMutation {
    type Ok = MinecraftAccount;
    type Err = LauncherError;
    type Keys = AddOfflineAccountKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        Ok(crate::launcher::state()?
            .auth
            .add_offline_account(keys.username.clone())
            .await?)
    }

    async fn on_settled(&self, _keys: &Self::Keys, result: &Result<Self::Ok, Self::Err>) {
        if let Ok(account) = result {
            invalidate_auth_queries(Some(account.id)).await;
        }
    }
}

async fn leave_party_before_sign_out(auth: std::sync::Arc<oneclient_auth::AuthService>, id: Uuid) {
    let left = crate::launcher::off_ui(async move {
        tokio::time::timeout(SIGN_OUT_LEAVE_LIMIT, async {
            let account = auth
                .account_for_launch(id)
                .await
                .map_err(|err| err.to_string())?;
            oneclient_polyplus::party::leave_for_sign_out(&account)
                .await
                .map_err(|err| err.to_string())
        })
        .await
        .map_err(|_| "timed out".to_string())
        .and_then(|left| left)
    })
    .await;

    if let Err(err) = left {
        tracing::warn!(%id, "could not leave the party before signing out: {err}");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RemoveAccountMutation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RemoveAccountKeys {
    pub id: Uuid,
}

impl MutationCapability for RemoveAccountMutation {
    type Ok = ();
    type Err = LauncherError;
    type Keys = RemoveAccountKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let state = crate::launcher::state()?;
        leave_party_before_sign_out(state.auth.clone(), keys.id).await;
        Ok(state.auth.remove_account(keys.id).await?)
    }

    async fn on_settled(&self, keys: &Self::Keys, result: &Result<Self::Ok, Self::Err>) {
        if result.is_ok() {
            invalidate_auth_queries(Some(keys.id)).await;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SetDefaultAccountMutation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SetDefaultAccountKeys {
    pub id: Option<Uuid>,
}

impl MutationCapability for SetDefaultAccountMutation {
    type Ok = ();
    type Err = LauncherError;
    type Keys = SetDefaultAccountKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        Ok(crate::launcher::state()?
            .auth
            .set_default_account(keys.id)
            .await?)
    }

    async fn on_settled(&self, keys: &Self::Keys, result: &Result<Self::Ok, Self::Err>) {
        if result.is_ok() {
            invalidate_auth_queries(keys.id).await;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RefreshAccountMutation;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RefreshAccountKeys {
    pub id: Uuid,
}

impl MutationCapability for RefreshAccountMutation {
    type Ok = MinecraftAccount;
    type Err = LauncherError;
    type Keys = RefreshAccountKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        Ok(crate::launcher::state()?
            .auth
            .refresh_account(keys.id)
            .await?)
    }

    /// A failure can still change the account a rejected token marks it
    /// signed out
    async fn on_settled(&self, keys: &Self::Keys, _result: &Result<Self::Ok, Self::Err>) {
        invalidate_auth_queries(Some(keys.id)).await;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RefreshAllAccountsMutation;

impl MutationCapability for RefreshAllAccountsMutation {
    type Ok = Vec<MinecraftAccount>;
    type Err = LauncherError;
    type Keys = ();

    async fn run(&self, _keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        Ok(crate::launcher::state()?
            .auth
            .refresh_all_accounts()
            .await?)
    }

    async fn on_settled(&self, _keys: &Self::Keys, _result: &Result<Self::Ok, Self::Err>) {
        invalidate_auth_queries(None).await;
    }
}

pub type UseSetDefaultAccount = UseMutation<SetDefaultAccountMutation>;
pub type UseRemoveAccount = UseMutation<RemoveAccountMutation>;
pub type UseRefreshAccount = UseMutation<RefreshAccountMutation>;
pub type UseSetOfflineAppearance = UseMutation<SetOfflineAppearanceMutation>;

pub fn use_begin_microsoft_login() -> UseMutation<BeginMicrosoftLoginMutation> {
    use_mutation(Mutation::new(BeginMicrosoftLoginMutation))
}

pub fn use_finish_microsoft_login() -> UseMutation<FinishMicrosoftLoginMutation> {
    use_mutation(Mutation::new(FinishMicrosoftLoginMutation))
}

pub fn use_cancel_microsoft_login() -> UseMutation<CancelMicrosoftLoginMutation> {
    use_mutation(Mutation::new(CancelMicrosoftLoginMutation))
}

pub fn use_add_microsoft_account() -> UseMutation<AddMicrosoftAccountMutation> {
    use_mutation(Mutation::new(AddMicrosoftAccountMutation))
}

pub fn use_add_offline_account() -> UseMutation<AddOfflineAccountMutation> {
    use_mutation(Mutation::new(AddOfflineAccountMutation))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SetOfflineAppearanceMutation;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SetOfflineAppearanceKeys {
    pub id: Uuid,
    pub skin_url: Option<String>,
    pub skin_model: Option<String>,
    pub cape_url: Option<String>,
}

impl MutationCapability for SetOfflineAppearanceMutation {
    type Ok = ();
    type Err = LauncherError;
    type Keys = SetOfflineAppearanceKeys;

    async fn run(&self, keys: &Self::Keys) -> Result<Self::Ok, Self::Err> {
        let appearance = oneclient_auth::AccountAppearance {
            skin: keys
                .skin_url
                .clone()
                .map(|source| oneclient_auth::CustomTexture {
                    source,
                    model: keys.skin_model.clone(),
                }),
            cape: keys
                .cape_url
                .clone()
                .map(|source| oneclient_auth::CustomTexture {
                    source,
                    model: None,
                }),
        };

        Ok(crate::launcher::state()?
            .auth
            .set_offline_appearance(keys.id, appearance)
            .await?)
    }

    async fn on_settled(&self, keys: &Self::Keys, _result: &Result<Self::Ok, Self::Err>) {
        invalidate_auth_queries(Some(keys.id)).await;
    }
}

pub fn use_remove_account() -> UseMutation<RemoveAccountMutation> {
    use_mutation(Mutation::new(RemoveAccountMutation))
}

pub fn use_set_default_account() -> UseMutation<SetDefaultAccountMutation> {
    use_mutation(Mutation::new(SetDefaultAccountMutation))
}

pub fn use_refresh_account() -> UseMutation<RefreshAccountMutation> {
    use_mutation(Mutation::new(RefreshAccountMutation))
}

pub fn use_set_offline_appearance() -> UseMutation<SetOfflineAppearanceMutation> {
    use_mutation(Mutation::new(SetOfflineAppearanceMutation))
}

pub fn use_refresh_all_accounts() -> UseMutation<RefreshAllAccountsMutation> {
    use_mutation(Mutation::new(RefreshAllAccountsMutation))
}

/// True before it has ever been run as well as while running For button
/// disabled state use [`mutation_is_running`] instead
pub fn mutation_is_pending<M: MutationCapability>(mutation: &UseMutation<M>) -> bool {
    matches!(
        &*mutation.read().state(),
        MutationStateData::Pending | MutationStateData::Loading { .. }
    )
}

pub fn mutation_is_running<M: MutationCapability>(mutation: &UseMutation<M>) -> bool {
    mutation.read().state().is_loading()
}

pub fn mutation_ok<M>(mutation: &UseMutation<M>) -> Option<M::Ok>
where
    M: MutationCapability,
    M::Ok: Clone,
{
    let reader = mutation.read();
    match &*reader.state() {
        MutationStateData::Settled { res: Ok(ok), .. } => Some(ok.clone()),
        _ => None,
    }
}

pub fn mutation_error<M>(mutation: &UseMutation<M>) -> Option<M::Err>
where
    M: MutationCapability,
    M::Err: Clone,
{
    let reader = mutation.read();
    match &*reader.state() {
        MutationStateData::Settled { res: Err(err), .. } => Some(err.clone()),
        MutationStateData::Loading {
            res: Some(Err(err)),
        } => Some(err.clone()),
        _ => None,
    }
}

pub fn accounts_have_microsoft(accounts: &[MinecraftAccount]) -> bool {
    accounts.iter().any(|a| a.kind == AccountKind::Microsoft)
}
