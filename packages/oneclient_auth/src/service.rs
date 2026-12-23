use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime};

use oneclient_events::EventBus;
use oneclient_net::RequestClient;
use reqwest::StatusCode;
use tokio::sync::{Mutex, MutexGuard};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::data::{LoginPageCopy, MicrosoftLoginSession, MinecraftAccount};
use crate::error::{AuthError, AuthResult, MinecraftAuthError, MinecraftAuthStep};
use crate::msa::{self, PendingBrowserLogin};
use crate::store::{self, CredentialsStore};

/// Stable id for the Microsoft login's progress so a front-end can recognise
/// it among everything else on the bus
pub const MICROSOFT_LOGIN_PROGRESS: Uuid =
    Uuid::from_u128(0x4D53_4141_5554_4800_0000_0000_0000_0001);

/// `finish_microsoft_login` takes the listener and runs with it while the
/// token stays here so a cancel from the UI has something to flip
struct PendingLogin {
    /// `None` once a flow owns the listener or once a cancel freed the port
    /// before any flow got that far
    browser: Option<PendingBrowserLogin>,
    cancel: CancellationToken,
}

pub struct AuthService {
    store: Mutex<CredentialsStore>,
    /// Keyed by CSRF state token
    pending_logins: Mutex<HashMap<String, PendingLogin>>,
    /// Serialises token renewal per account Microsoft rotates the refresh token
    /// on every use so concurrent renewals would sign the account out
    refresh_guards: StdMutex<HashMap<Uuid, Arc<Mutex<()>>>>,
    renewal_failures: StdMutex<HashMap<Uuid, RenewalFailure>>,
    net: RequestClient,
    events: EventBus,
}

struct RenewalFailure {
    step: MinecraftAuthStep,
    status_code: StatusCode,
    delay: Duration,
    failed_at: SystemTime,
}

impl RenewalFailure {
    const FIRST_DELAY: Duration = Duration::from_secs(30);
    const MAX_DELAY: Duration = Duration::from_secs(60 * 60);

    fn after(previous: Option<&Self>, step: MinecraftAuthStep, status_code: StatusCode) -> Self {
        let delay = previous
            .filter(|previous| {
                previous
                    .failed_at
                    .elapsed()
                    .is_ok_and(|since| since.saturating_sub(previous.delay) < Self::MAX_DELAY)
            })
            .map_or(Self::FIRST_DELAY, |previous| {
                (previous.delay * 2).min(Self::MAX_DELAY)
            });
        Self {
            step,
            status_code,
            delay,
            failed_at: SystemTime::now(),
        }
    }

    fn error(&self) -> MinecraftAuthError {
        MinecraftAuthError::ServiceError {
            step: self.step,
            status_code: self.status_code,
        }
    }
}

impl AuthService {
    /// A missing or unreadable `auth.json` yields an empty store rather than
    /// failing so a corrupt file means "sign in again" not "will not start"
    pub async fn load(net: RequestClient, events: EventBus) -> AuthResult<Self> {
        Ok(Self::with_store(
            CredentialsStore::load().await?,
            net,
            events,
        ))
    }

    #[must_use]
    pub fn with_store(store: CredentialsStore, net: RequestClient, events: EventBus) -> Self {
        Self {
            store: Mutex::new(store),
            pending_logins: Mutex::new(HashMap::new()),
            refresh_guards: StdMutex::new(HashMap::new()),
            renewal_failures: StdMutex::new(HashMap::new()),
            net,
            events,
        }
    }

    async fn store(&self) -> MutexGuard<'_, CredentialsStore> {
        let mut store = self.store.lock().await;
        store.reload_if_changed().await;
        store
    }

    #[tracing::instrument(skip_all)]
    pub async fn begin_microsoft_login(
        &self,
        page_copy: LoginPageCopy,
    ) -> AuthResult<MicrosoftLoginSession> {
        tracing::info!("beginning Microsoft login");
        let client = self.net.http();

        let (browser, pending) = msa::begin_browser_login(page_copy).await?;
        let device = msa::begin_device_login(client).await?;

        let mut logins = self.pending_logins.lock().await;
        // A login cancelled before its flow ever started has nobody left to remove
        // it so the next login sweeps it up
        logins.retain(|_, login| !login.cancel.is_cancelled());
        logins.insert(
            browser.state.clone(),
            PendingLogin {
                browser: Some(pending),
                cancel: CancellationToken::new(),
            },
        );

        Ok(MicrosoftLoginSession { browser, device })
    }

    /// Only one caller can ever claim a login
    async fn claim_pending_login(
        &self,
        state_token: &str,
    ) -> AuthResult<(PendingBrowserLogin, CancellationToken)> {
        let mut logins = self.pending_logins.lock().await;

        // Cancelled between `begin` and here the listener is already gone and
        // there is nothing to run
        if logins
            .get(state_token)
            .is_some_and(|login| login.cancel.is_cancelled())
        {
            logins.remove(state_token);
            return Err(AuthError::LoginCancelled);
        }

        let login = logins.get_mut(state_token).ok_or(AuthError::Minecraft(
            MinecraftAuthError::BrowserLoginNotFound,
        ))?;
        let cancel = login.cancel.clone();
        let browser = login.browser.take().ok_or(AuthError::Minecraft(
            MinecraftAuthError::BrowserLoginNotFound,
        ))?;

        Ok((browser, cancel))
    }

    #[tracing::instrument(skip_all)]
    pub async fn finish_microsoft_login(
        &self,
        session: MicrosoftLoginSession,
    ) -> AuthResult<MinecraftAccount> {
        tracing::info!("finishing Microsoft login");

        let (pending, cancel) = self.claim_pending_login(&session.browser.state).await?;

        let events = self.events.clone();
        let flow = msa::finish_dual_login(
            self.net.http(),
            pending,
            &session.device,
            |label, current, total| {
                events.progress(MICROSOFT_LOGIN_PROGRESS, label, current, total);
            },
        );

        // Losing the race drops `flow` and with it the device-code poll the
        // loopback listener and whichever request was mid-flight
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(AuthError::LoginCancelled),
            res = flow => res.map_err(AuthError::from),
        };

        // Whoever runs the flow owns the cleanup a cancel only flips the token
        self.pending_logins
            .lock()
            .await
            .remove(&session.browser.state);

        // Drives the card to 100% so the front-end can clear it a cancelled flow
        // needs this as much as a successful one
        self.events
            .progress(MICROSOFT_LOGIN_PROGRESS, "Signed in", 1, 1);

        // Re-read rather than trusting `result` the last handshake step can
        // complete in the same breath as a cancel
        if cancel.is_cancelled() {
            tracing::info!("Microsoft login cancelled by the user");
            return Err(AuthError::LoginCancelled);
        }

        if let Err(err) = &result {
            let mut chain = String::new();
            let mut source = std::error::Error::source(err);
            while let Some(cause) = source {
                chain.push_str(&format!("\n  caused by: {cause}"));
                source = cause.source();
            }
            tracing::warn!("Microsoft login failed: {err}{chain}");
        }

        let account = result?;
        tracing::info!(username = %account.username, "Microsoft login succeeded");
        self.store().await.commit_account(account).await
    }

    /// The entry is deliberately left in the map `finish_microsoft_login` may
    /// not have claimed it yet and must find the cancelled token not a hole
    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn cancel_microsoft_login(&self, state_token: &str) {
        let mut logins = self.pending_logins.lock().await;
        let Some(login) = logins.get_mut(state_token) else {
            return;
        };

        login.cancel.cancel();
        // Frees the port now if no flow ever took the listener once one has the
        // flow drops it as it unwinds
        login.browser = None;
    }

    #[tracing::instrument(skip(self), fields(username = %username))]
    pub async fn add_offline_account(&self, username: String) -> AuthResult<MinecraftAccount> {
        self.store()
            .await
            .add_offline_account_and_save(username)
            .await
    }

    pub async fn list_accounts(&self) -> Vec<MinecraftAccount> {
        self.store().await.list_accounts()
    }

    pub async fn get_account(&self, id: Uuid) -> Option<MinecraftAccount> {
        self.store().await.get_account(id).cloned()
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn default_account(&self) -> AuthResult<Option<MinecraftAccount>> {
        self.store().await.default_account().await
    }

    #[tracing::instrument(level = "debug", skip(self), fields(?id))]
    pub async fn set_default_account(&self, id: Option<Uuid>) -> AuthResult<()> {
        self.store().await.set_default_user(id).await
    }

    #[tracing::instrument(skip(self), fields(%id))]
    pub async fn remove_account(&self, id: Uuid) -> AuthResult<()> {
        self.store().await.remove_account(id).await?;
        Ok(())
    }

    /// Debug aid puts the account straight into the state a rejected refresh
    /// token leaves behind
    #[tracing::instrument(skip(self), fields(%id))]
    pub async fn mark_signed_out(&self, id: Uuid) -> AuthResult<()> {
        let guard = self.refresh_guard(id);
        let _serialised = guard.lock().await;
        self.store().await.mark_signed_out(id).await
    }

    /// Debug aid see [`CredentialsStore::corrupt_refresh_token`]
    #[tracing::instrument(skip(self), fields(%id))]
    pub async fn corrupt_refresh_token(&self, id: Uuid) -> AuthResult<()> {
        let guard = self.refresh_guard(id);
        let _serialised = guard.lock().await;
        self.store().await.corrupt_refresh_token(id).await
    }

    pub async fn has_microsoft_account(&self) -> bool {
        self.store().await.has_microsoft_account()
    }

    fn refresh_guard(&self, id: Uuid) -> Arc<Mutex<()>> {
        Arc::clone(
            self.refresh_guards
                .lock()
                .expect("refresh guard registry poisoned")
                .entry(id)
                .or_default(),
        )
    }

    fn recent_renewal_failure(&self, id: Uuid) -> Option<MinecraftAuthError> {
        self.renewal_failures
            .lock()
            .expect("renewal failure registry poisoned")
            .get(&id)
            .filter(|failure| {
                failure
                    .failed_at
                    .elapsed()
                    .is_ok_and(|since| since < failure.delay)
            })
            .map(RenewalFailure::error)
    }

    fn note_renewal(&self, id: Uuid, result: &Result<MinecraftAccount, MinecraftAuthError>) {
        let mut failures = self
            .renewal_failures
            .lock()
            .expect("renewal failure registry poisoned");
        match result {
            Err(MinecraftAuthError::ServiceError { step, status_code }) => {
                let failure = RenewalFailure::after(failures.get(&id), *step, *status_code);
                tracing::warn!(
                    ?step,
                    %status_code,
                    "token renewal failed; not retrying for {:?}",
                    failure.delay
                );
                failures.insert(id, failure);
            }
            Err(err) if store::is_transient_auth_error(err) => {}
            _ => {
                failures.remove(&id);
            }
        }
    }

    async fn account_snapshot(&self, id: Uuid) -> AuthResult<MinecraftAccount> {
        self.store()
            .await
            .get_account(id)
            .cloned()
            .ok_or(AuthError::AccountNotFound(id))
    }

    /// The store lock is never held across the Microsoft handshake only around
    /// the reads and the final write
    #[tracing::instrument(level = "debug", skip(self), fields(%id))]
    async fn renew_token(&self, id: Uuid, force: bool) -> AuthResult<MinecraftAccount> {
        let existing = self.account_snapshot(id).await?;
        if existing.needs_sign_in() && existing.refresh_token.is_empty() {
            return Err(AuthError::SessionExpired {
                username: existing.username,
            });
        }
        if !existing.is_microsoft()
            || (!force && !existing.needs_sign_in() && !existing.is_expired())
        {
            return Ok(existing);
        }

        let guard = self.refresh_guard(id);
        let _serialised = guard.lock().await;

        // Re-read under the guard whoever held it may have just refreshed
        let existing = self.account_snapshot(id).await?;
        if existing.needs_sign_in() && existing.refresh_token.is_empty() {
            return Err(AuthError::SessionExpired {
                username: existing.username,
            });
        }
        if !existing.is_microsoft()
            || (!force && !existing.needs_sign_in() && !existing.is_expired())
        {
            return Ok(existing);
        }

        if !force && let Some(err) = self.recent_renewal_failure(id) {
            return Err(err.into());
        }

        tracing::info!(username = %existing.username, "renewing Microsoft access token");
        let result = self.refresh_with_microsoft(&existing).await;
        self.note_renewal(id, &result);
        match result {
            Ok(refreshed) => {
                self.store()
                    .await
                    .commit_refreshed_account(refreshed.clone())
                    .await?;
                Ok(refreshed)
            }
            Err(MinecraftAuthError::RefreshTokenRevoked { .. }) => {
                let mut store = self.store().await;
                if let Some(current) = store
                    .get_account(id)
                    .filter(|current| {
                        current.refresh_token != existing.refresh_token && !current.needs_sign_in()
                    })
                    .cloned()
                {
                    return Ok(current);
                }
                tracing::warn!(username = %existing.username, "refresh token rejected, marking account signed out");
                store.mark_signed_out(id).await?;
                Err(AuthError::SessionExpired {
                    username: existing.username,
                })
            }
            Err(err) => {
                if !force && store::is_transient_auth_error(&err) {
                    tracing::warn!("keeping existing token after transient renewal failure: {err}");
                    Ok(existing)
                } else {
                    Err(err.into())
                }
            }
        }
    }

    async fn refresh_with_microsoft(
        &self,
        existing: &MinecraftAccount,
    ) -> Result<MinecraftAccount, MinecraftAuthError> {
        let client = self.net.http();
        let msa = msa::refresh_msa_token(client, &existing.refresh_token).await?;
        if let Err(err) = self
            .store()
            .await
            .rotate_refresh_token(existing.id, &existing.refresh_token, &msa.refresh_token)
            .await
        {
            tracing::warn!("could not save the new refresh token: {err}");
        }

        let mut account = msa::account_from_msa_token(client, msa, |_, _, _| {}).await?;
        account.id = existing.id;
        Ok(account)
    }

    #[tracing::instrument(level = "debug", skip(self), fields(%id))]
    pub async fn refresh_account(&self, id: Uuid) -> AuthResult<MinecraftAccount> {
        self.renew_token(id, true).await
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn refresh_all_accounts(&self) -> Vec<(String, AuthResult<MinecraftAccount>)> {
        let accounts = self.list_accounts().await;
        let mut results = Vec::with_capacity(accounts.len());

        for account in accounts.into_iter().filter(MinecraftAccount::is_microsoft) {
            let result = self.renew_token(account.id, true).await;
            results.push((account.username, result));
        }

        results
    }

    /// A revoked refresh token is only discovered by trying it doing so at
    /// startup surfaces the sign-out before the user presses play
    /// Only lapsed tokens are tried a live one needs no renewal yet
    /// Returns whether any account was newly marked signed out
    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn check_expired_sessions(&self) -> bool {
        let ids: Vec<Uuid> = self
            .store()
            .await
            .users
            .values()
            .filter(|a| a.is_microsoft() && !a.needs_sign_in() && a.is_expired())
            .map(|a| a.id)
            .collect();

        let mut signed_out = false;
        for id in ids {
            match self.renew_token(id, false).await {
                Ok(_) => {}
                Err(AuthError::SessionExpired { .. }) => signed_out = true,
                Err(err) => tracing::warn!(%id, "startup session check failed: {err}"),
            }
        }
        signed_out
    }

    #[tracing::instrument(level = "debug", skip(self), fields(%id))]
    pub async fn account_for_launch(&self, id: Uuid) -> AuthResult<MinecraftAccount> {
        let account = match self.renew_token(id, false).await {
            Ok(account) => account,
            // A signed-out account still plays under its saved name and uuid
            // with an empty token like an offline account singleplayer works
            // and the UI keeps asking for a sign-in
            Err(AuthError::SessionExpired { username }) => {
                tracing::info!(%username, "launching signed-out account without a token");
                self.account_snapshot(id).await?
            }
            Err(err) => return Err(err),
        };

        if account.is_offline() && !self.has_microsoft_account().await {
            return Err(AuthError::OfflineRequiresMicrosoft);
        }

        Ok(account)
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn default_account_for_launch(&self) -> AuthResult<Option<MinecraftAccount>> {
        let Some(id) = self.store().await.resolve_default_id().await? else {
            return Ok(None);
        };
        Ok(Some(self.account_for_launch(id).await?))
    }
}

#[cfg(test)]
mod tests {
    use oneclient_net::NetConfig;

    use super::*;
    use crate::data::DeviceCodeLogin;

    fn service(events: EventBus) -> AuthService {
        let net = RequestClient::new(NetConfig::default()).expect("net client");
        AuthService::with_store(CredentialsStore::default(), net, events)
    }

    /// Registers a login the way `begin_microsoft_login` does minus the device
    /// code request which is the only half that needs the network
    async fn register_login(service: &AuthService) -> MicrosoftLoginSession {
        let page_copy = LoginPageCopy {
            waiting_heading: "".into(),
            waiting_body: "".into(),
            success_heading: "".into(),
            success_body: "".into(),
            failed_heading: "".into(),
            failed_body: "".into(),
        };
        let (browser, pending) = msa::begin_browser_login(page_copy)
            .await
            .expect("loopback bind");

        service.pending_logins.lock().await.insert(
            browser.state.clone(),
            PendingLogin {
                browser: Some(pending),
                cancel: CancellationToken::new(),
            },
        );

        MicrosoftLoginSession {
            browser,
            device: DeviceCodeLogin {
                user_code: "ABCD-EFGH".to_string(),
                device_code: "device-code".to_string(),
                verification_uri: "https://microsoft.com/link".to_string(),
                expires_in: 900,
                interval: 5,
                message: String::new(),
            },
        }
    }

    #[tokio::test]
    async fn a_cancel_that_beats_the_flow_is_still_a_cancel() {
        // A quick cancel can land before the flow claims the login
        let (events, _rx) = EventBus::channel();
        let service = service(events);
        let session = register_login(&service).await;

        service.cancel_microsoft_login(session.dedupe_key()).await;
        let err = service.finish_microsoft_login(session).await.unwrap_err();

        assert!(matches!(err, AuthError::LoginCancelled), "{err}");
        assert!(service.pending_logins.lock().await.is_empty());
        assert!(service.store.lock().await.list_accounts().is_empty());
    }

    #[tokio::test]
    async fn a_cancel_frees_the_loopback_port_it_was_holding() {
        let (events, _rx) = EventBus::channel();
        let service = service(events);
        let session = register_login(&service).await;

        service.cancel_microsoft_login(session.dedupe_key()).await;

        let logins = service.pending_logins.lock().await;
        let login = logins
            .get(session.dedupe_key())
            .expect("the entry is what a flow starting late reads the cancel from");
        assert!(login.cancel.is_cancelled());
        assert!(
            login.browser.is_none(),
            "the listener should be dropped rather than left bound"
        );
    }

    #[tokio::test]
    async fn a_cancel_reaches_a_flow_that_has_already_claimed_the_login() {
        // Once claimed the entry is the only channel a cancel has to the flow
        let (events, _rx) = EventBus::channel();
        let service = service(events);
        let session = register_login(&service).await;

        let (_listener, cancel) = service
            .claim_pending_login(session.dedupe_key())
            .await
            .expect("claim");
        service.cancel_microsoft_login(session.dedupe_key()).await;

        assert!(cancel.is_cancelled());
    }

    #[tokio::test]
    async fn a_login_can_only_be_claimed_once() {
        let (events, _rx) = EventBus::channel();
        let service = service(events);
        let session = register_login(&service).await;

        service
            .claim_pending_login(session.dedupe_key())
            .await
            .expect("claim");
        let claimed_again = service.claim_pending_login(session.dedupe_key()).await;

        assert!(matches!(
            claimed_again,
            Err(AuthError::Minecraft(
                MinecraftAuthError::BrowserLoginNotFound
            ))
        ));
    }

    fn signed_out_service() -> (AuthService, Uuid) {
        let mut account = crate::offline::offline_account("MsaUser".to_string());
        account.kind = crate::data::AccountKind::Microsoft;
        account.signed_out = true;
        let id = account.id;

        let mut store = CredentialsStore::default();
        store.users.insert(id, account);
        store.default_user = Some(id);

        let (events, _rx) = EventBus::channel();
        let net = RequestClient::new(NetConfig::default()).expect("net client");
        (AuthService::with_store(store, net, events), id)
    }

    #[tokio::test]
    async fn a_signed_out_account_still_launches_without_touching_the_network() {
        let (service, id) = signed_out_service();

        let account = service
            .default_account_for_launch()
            .await
            .expect("a signed-out account must still launch")
            .expect("the only account is the default");
        assert_eq!(account.id, id);
        assert!(account.needs_sign_in());
        assert!(account.access_token.is_empty());
    }

    #[tokio::test]
    async fn refresh_all_reports_every_account() {
        let (service, id) = signed_out_service();
        let mut second = service.get_account(id).await.unwrap();
        second.id = Uuid::from_u128(2);
        second.username = "Second".to_string();
        let offline = crate::offline::offline_account("Offline".to_string());
        {
            let mut store = service.store.lock().await;
            store.users.insert(second.id, second);
            store.users.insert(offline.id, offline);
        }

        let results = service.refresh_all_accounts().await;
        assert_eq!(results.len(), 2);
        assert!(
            results
                .iter()
                .all(|(_, result)| matches!(result, Err(AuthError::SessionExpired { .. })))
        );
        assert!(
            service.get_account(id).await.is_some(),
            "the entry must stay listed"
        );
    }

    fn expired_service() -> (AuthService, Uuid) {
        let mut account = crate::offline::offline_account("MsaUser".to_string());
        account.kind = crate::data::AccountKind::Microsoft;
        account.refresh_token = "refresh-token".to_string();
        account.access_token = "access-token".to_string();
        account.expires = chrono::DateTime::UNIX_EPOCH;
        let id = account.id;

        let mut store = CredentialsStore::default();
        store.users.insert(id, account);
        store.default_user = Some(id);

        let (events, _rx) = EventBus::channel();
        let net = RequestClient::new(NetConfig::default()).expect("net client");
        (AuthService::with_store(store, net, events), id)
    }

    fn rate_limited() -> Result<MinecraftAccount, MinecraftAuthError> {
        Err(MinecraftAuthError::ServiceError {
            step: MinecraftAuthStep::MinecraftToken,
            status_code: StatusCode::TOO_MANY_REQUESTS,
        })
    }

    #[tokio::test]
    async fn a_failed_renewal_is_not_retried_by_every_caller() {
        let (service, id) = expired_service();
        service.note_renewal(id, &rate_limited());

        for _ in 0..3 {
            let err = service.default_account_for_launch().await.unwrap_err();
            assert!(
                matches!(
                    err,
                    AuthError::Minecraft(MinecraftAuthError::ServiceError {
                        step: MinecraftAuthStep::MinecraftToken,
                        status_code: StatusCode::TOO_MANY_REQUESTS,
                    })
                ),
                "{err}"
            );
        }
        assert!(!service.get_account(id).await.unwrap().needs_sign_in());
    }

    #[test]
    fn renewal_backoff_grows_and_any_other_answer_clears_it() {
        let (service, id) = expired_service();

        service.note_renewal(id, &rate_limited());
        let first = service.renewal_failures.lock().unwrap()[&id].delay;
        service.note_renewal(id, &rate_limited());
        let second = service.renewal_failures.lock().unwrap()[&id].delay;
        assert_eq!(first, RenewalFailure::FIRST_DELAY);
        assert_eq!(second, first * 2);

        service.note_renewal(id, &Err(MinecraftAuthError::HashError));
        assert!(service.recent_renewal_failure(id).is_none());

        service.note_renewal(id, &rate_limited());
        let account = service.store.try_lock().unwrap().users[&id].clone();
        service.note_renewal(id, &Ok(account));
        assert!(service.recent_renewal_failure(id).is_none());
    }

    #[tokio::test]
    async fn rotating_saves_the_token_and_ignores_a_spent_one() {
        let dir = std::env::temp_dir().join(format!("oneclient-auth-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        oneclient_common::paths::set_launcher_dir(dir.clone());

        let (service, id) = expired_service();
        let mut store = service.store.lock().await;
        store
            .rotate_refresh_token(id, "refresh-token", "rotated")
            .await
            .unwrap();
        store
            .rotate_refresh_token(id, "refresh-token", "late")
            .await
            .unwrap();

        assert_eq!(store.users[&id].refresh_token, "rotated");
        assert_eq!(store.users[&id].access_token, "access-token");
        let saved: CredentialsStore = polyio::read_json(dir.join("auth.json")).await.unwrap();
        assert_eq!(saved.users[&id].refresh_token, "rotated");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_revoked_token_clears_the_backoff() {
        let (service, id) = expired_service();
        service.note_renewal(id, &rate_limited());

        service.note_renewal(
            id,
            &Err(MinecraftAuthError::RefreshTokenRevoked {
                error: "invalid_grant".to_string(),
            }),
        );

        assert!(service.recent_renewal_failure(id).is_none());
    }

    #[test]
    fn a_failure_long_after_the_last_starts_the_backoff_over() {
        let stale = RenewalFailure {
            step: MinecraftAuthStep::MinecraftToken,
            status_code: StatusCode::TOO_MANY_REQUESTS,
            delay: RenewalFailure::MAX_DELAY,
            failed_at: SystemTime::now() - RenewalFailure::MAX_DELAY * 3,
        };
        let next = RenewalFailure::after(
            Some(&stale),
            MinecraftAuthStep::MinecraftToken,
            StatusCode::TOO_MANY_REQUESTS,
        );
        assert_eq!(next.delay, RenewalFailure::FIRST_DELAY);
    }

    #[tokio::test]
    async fn the_startup_check_leaves_live_and_signed_out_accounts_alone() {
        let (service, signed_out_id) = signed_out_service();

        let mut live = crate::offline::offline_account("LiveUser".to_string());
        live.kind = crate::data::AccountKind::Microsoft;
        live.expires = chrono::Utc::now() + chrono::TimeDelta::hours(12);
        let live_id = live.id;
        service.store.lock().await.users.insert(live_id, live);

        // Neither account qualifies so this must return without a request
        assert!(!service.check_expired_sessions().await);
        assert!(!service.get_account(live_id).await.unwrap().needs_sign_in());
        assert!(
            service
                .get_account(signed_out_id)
                .await
                .unwrap()
                .needs_sign_in()
        );
    }
}
