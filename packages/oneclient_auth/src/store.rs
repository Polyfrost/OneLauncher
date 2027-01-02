use std::collections::HashMap;
use std::path::Path;
use std::time::SystemTime;

use uuid::Uuid;

use oneclient_common::paths;

use crate::data::{AccountKind, MinecraftAccount};
use crate::error::{AuthError, AuthResult, MinecraftAuthError};
use crate::offline::{offline_account, validate_offline_username};

#[derive(Debug, serde::Serialize, serde::Deserialize, Default)]
pub struct CredentialsStore {
    pub users: HashMap<Uuid, MinecraftAccount>,
    pub default_user: Option<Uuid>,
    #[serde(skip)]
    disk_backed: bool,
    #[serde(skip)]
    disk_stamp: Option<(SystemTime, u64)>,
}

impl CredentialsStore {
    #[tracing::instrument(level = "debug")]
    pub async fn load() -> AuthResult<Self> {
        let path = paths::auth_file()?;
        let disk_stamp = stamp(&path);
        let mut store = Self::read(&path).await.unwrap_or_default();
        #[cfg(windows)]
        store.migrate_legacy(&path, disk_stamp.is_none()).await?;
        store.disk_backed = true;
        store.disk_stamp = disk_stamp;
        Ok(store)
    }

    async fn read(path: &Path) -> Option<Self> {
        if !path.exists() {
            return Some(Self::default());
        }

        // Older builds left the file readable by everyone
        if let Err(err) = polyio::set_owner_only(path) {
            tracing::warn!("failed to restrict the auth file to its owner: {err}");
        }

        #[cfg(windows)]
        let result = crate::windows_storage::read(path).await;
        #[cfg(not(windows))]
        let result = polyio::read_json(path).await.map_err(AuthError::from);

        match result {
            Ok(store) => Some(store),
            Err(err) => {
                tracing::warn!("failed to read auth file: {err}");
                None
            }
        }
    }

    #[cfg(windows)]
    async fn migrate_legacy(&mut self, path: &Path, missing: bool) -> AuthResult<()> {
        let legacy = paths::legacy_auth_file()?;
        if !polyio::try_exists(&legacy).await? {
            return Ok(());
        }

        if missing {
            let old: Self = match polyio::read_json(&legacy).await {
                Ok(store) => store,
                Err(_) => {
                    tracing::warn!("could not read legacy account storage for migration");
                    return Ok(());
                }
            };
            if crate::windows_storage::write_new(path, &old).await? {
                *self = old;
            } else {
                // A different launcher created the file after our first read.
                *self = Self::read(path).await.unwrap_or_default();
            }
        }

        if !crate::windows_storage::remove_legacy_copy(&legacy, self).await? {
            tracing::warn!(
                "legacy account data differs from protected account data; left it in place"
            );
        }
        Ok(())
    }

    pub async fn reload_if_changed(&mut self) {
        if !self.disk_backed {
            return;
        }
        let Ok(path) = paths::auth_file() else {
            return;
        };
        let disk_stamp = stamp(&path);
        if disk_stamp.is_none() || disk_stamp == self.disk_stamp {
            return;
        }

        tracing::debug!("auth file changed on disk, reloading");
        self.disk_stamp = disk_stamp;
        if let Some(fresh) = Self::read(&path).await {
            self.users = fresh.users;
            self.default_user = fresh.default_user;
        }
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn save(&mut self) -> AuthResult<()> {
        let path = paths::auth_file()?;

        #[cfg(windows)]
        crate::windows_storage::write(&path, self).await?;
        #[cfg(not(windows))]
        polyio::write_json_atomic_private(&path, &*self).await?;
        self.disk_stamp = stamp(&path);
        Ok(())
    }

    pub fn has_microsoft_account(&self) -> bool {
        self.users
            .values()
            .any(|account| account.kind == AccountKind::Microsoft)
    }

    pub fn list_accounts(&self) -> Vec<MinecraftAccount> {
        self.users.values().cloned().collect()
    }

    pub fn get_account(&self, id: Uuid) -> Option<&MinecraftAccount> {
        self.users.get(&id)
    }

    #[tracing::instrument(level = "debug", skip_all, fields(username = %account.username))]
    pub async fn commit_account(
        &mut self,
        account: MinecraftAccount,
    ) -> AuthResult<MinecraftAccount> {
        self.users.insert(account.id, account.clone());

        if self.default_user.is_none() {
            self.default_user = Some(account.id);
        }

        self.save().await?;
        tracing::debug!("committed account to credentials store");
        Ok(account)
    }

    pub fn add_offline_account(&mut self, username: String) -> AuthResult<MinecraftAccount> {
        let account = self.insert_offline_account(username)?;
        Ok(account)
    }

    #[tracing::instrument(level = "debug", skip(self), fields(username = %username))]
    pub async fn add_offline_account_and_save(
        &mut self,
        username: String,
    ) -> AuthResult<MinecraftAccount> {
        let account = self.insert_offline_account(username)?;
        self.save().await?;
        Ok(account)
    }

    fn insert_offline_account(&mut self, username: String) -> AuthResult<MinecraftAccount> {
        if !self.has_microsoft_account() {
            return Err(AuthError::OfflineRequiresMicrosoft);
        }

        validate_offline_username(&username)?;

        if self
            .users
            .values()
            .any(|u| u.username.eq_ignore_ascii_case(&username))
        {
            return Err(AuthError::DuplicateUsername { username });
        }

        let account = offline_account(username);
        self.users.insert(account.id, account.clone());
        Ok(account)
    }

    #[tracing::instrument(level = "debug", skip_all, fields(%account.id))]
    pub async fn commit_refreshed_account(&mut self, account: MinecraftAccount) -> AuthResult<()> {
        self.users.insert(account.id, account);
        self.save().await?;
        tracing::debug!("stored refreshed Microsoft account");
        Ok(())
    }

    /// Keeps the entry and its default slot so the UI can offer a sign-in for
    /// this exact account The refresh token is kept too Microsoft sometimes
    /// rejects a good one and the next renewal retries it
    #[tracing::instrument(level = "debug", skip(self), fields(%id))]
    pub async fn mark_signed_out(&mut self, id: Uuid) -> AuthResult<()> {
        let Some(account) = self.users.get_mut(&id) else {
            return Err(AuthError::AccountNotFound(id));
        };

        account.signed_out = true;
        account.access_token.clear();
        self.save().await?;
        Ok(())
    }

    /// Debug aid swaps in a token Microsoft will reject and backdates expiry so
    /// the next launch walks the real `invalid_grant` path
    #[tracing::instrument(level = "debug", skip(self), fields(%id))]
    pub async fn corrupt_refresh_token(&mut self, id: Uuid) -> AuthResult<()> {
        let Some(account) = self.users.get_mut(&id) else {
            return Err(AuthError::AccountNotFound(id));
        };

        account.refresh_token = "oneclient-debug-invalid-refresh-token".to_string();
        account.expires = chrono::DateTime::UNIX_EPOCH;
        self.save().await?;
        Ok(())
    }

    #[tracing::instrument(level = "debug", skip(self), fields(%id))]
    pub async fn remove_account(&mut self, id: Uuid) -> AuthResult<Option<MinecraftAccount>> {
        let removed = self.users.remove(&id);

        if self.default_user == Some(id) {
            self.default_user = self.users.keys().copied().next();
        }

        self.save().await?;
        Ok(removed)
    }

    #[tracing::instrument(level = "debug", skip(self), fields(?id))]
    pub async fn set_default_user(&mut self, id: Option<Uuid>) -> AuthResult<()> {
        if let Some(id) = id
            && !self.users.contains_key(&id)
        {
            return Err(AuthError::AccountNotFound(id));
        }

        self.default_user = id;
        self.save().await?;
        Ok(())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn resolve_default_id(&mut self) -> AuthResult<Option<Uuid>> {
        let id = self
            .default_user
            .or_else(|| self.users.keys().copied().next());

        let Some(id) = id else {
            return Ok(None);
        };

        if !self.users.contains_key(&id) {
            return Ok(None);
        }

        if self.default_user != Some(id) {
            self.default_user = Some(id);
            self.save().await?;
        }

        Ok(Some(id))
    }

    /// Never touches the network callers that need a usable token go through
    /// [`crate::AuthService::account_for_launch`]
    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn default_account(&mut self) -> AuthResult<Option<MinecraftAccount>> {
        let Some(id) = self.resolve_default_id().await? else {
            return Ok(None);
        };
        let Some(account) = self.users.get(&id).cloned() else {
            return Ok(None);
        };

        if account.is_offline() && !self.has_microsoft_account() {
            return Err(AuthError::OfflineRequiresMicrosoft);
        }

        Ok(Some(account))
    }
}

/// A transient failure must keep the existing token discarding it because
/// Wi-Fi dropped would sign the user out of a working account
pub(crate) fn is_transient_auth_error(err: &MinecraftAuthError) -> bool {
    matches!(
        err,
        MinecraftAuthError::RequestError { source, .. }
            if source.is_connect() || source.is_timeout()
    )
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}
