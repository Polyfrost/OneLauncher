use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use uuid::Uuid;

use oneclient_common::paths;

use crate::data::{AccountKind, MinecraftAccount};
use crate::error::{AuthError, AuthResult};
use crate::offline::{offline_account, validate_offline_username};
use crate::vault::{AccountSecrets, Secrets, Vault};

/// Account records persist to `auth.json`; their tokens persist to the
/// [`Vault`]. Older `auth.json` files that still hold tokens are migrated on
/// the first load
#[derive(Debug, serde::Serialize, serde::Deserialize, Default)]
pub struct CredentialsStore {
    pub users: HashMap<Uuid, MinecraftAccount>,
    pub default_user: Option<Uuid>,
    #[serde(skip)]
    backing: Backing,
}

#[derive(Default)]
struct Backing {
    /// Both unset means the default locations, resolved on first save
    file: Option<PathBuf>,
    vault: Option<Vault>,
    /// The file as last read or written, to notice when the game changes it
    stamp: Option<(SystemTime, u64)>,
}

impl std::fmt::Debug for Backing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backing")
            .field("file", &self.file)
            .field("vault", &self.vault.as_ref().map(Vault::backend_name))
            .finish()
    }
}

#[derive(serde::Serialize)]
struct StoredFile<'a> {
    users: HashMap<Uuid, MinecraftAccount>,
    default_user: &'a Option<Uuid>,
}

impl CredentialsStore {
    #[tracing::instrument(level = "debug")]
    pub async fn load() -> AuthResult<Self> {
        let vault = Vault::for_platform(paths::config_dir()?);
        Self::load_from(paths::auth_file()?, vault).await
    }

    pub async fn load_from(path: PathBuf, mut vault: Vault) -> AuthResult<Self> {
        let stamp = stamp(&path);
        let mut store = Self::read(&path).await.unwrap_or_default();

        let secrets = vault.load().await;
        let mut migrate = false;
        for account in store.users.values_mut() {
            migrate |= !account.access_token.is_empty() || !account.refresh_token.is_empty();
            if let Some(stored) = secrets.get(&account.id).filter(|s| !s.is_empty()) {
                account.access_token = stored.access_token.clone();
                account.refresh_token = stored.refresh_token.clone();
            }
        }

        tracing::debug!(backend = vault.backend_name(), "loaded account secrets");
        store.backing = Backing {
            file: Some(path),
            vault: Some(vault),
            stamp,
        };

        if migrate {
            tracing::info!("moving account tokens out of auth.json into the secret store");
            store.save().await?;
        }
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

        match polyio::read_json(path).await {
            Ok(store) => Some(store),
            Err(err) => {
                tracing::warn!("failed to read auth file: {err}");
                None
            }
        }
    }

    /// Picks up accounts and the default the game changed in `auth.json`.
    /// The file holds no tokens, so an account keeps the ones already known
    /// unless the game wrote its own, which then move to the vault
    pub async fn reload_if_changed(&mut self) {
        let Some(path) = self.backing.file.clone() else {
            return;
        };
        let disk_stamp = stamp(&path);
        if disk_stamp.is_none() || disk_stamp == self.backing.stamp {
            return;
        }

        tracing::debug!("auth file changed on disk, reloading");
        self.backing.stamp = disk_stamp;
        let Some(mut fresh) = Self::read(&path).await else {
            return;
        };

        let mut migrate = false;
        for account in fresh.users.values_mut() {
            let wrote_tokens =
                !account.access_token.is_empty() || !account.refresh_token.is_empty();
            migrate |= wrote_tokens;
            if !wrote_tokens && let Some(known) = self.users.get(&account.id) {
                account.access_token = known.access_token.clone();
                account.refresh_token = known.refresh_token.clone();
            }
        }
        self.users = fresh.users;
        self.default_user = fresh.default_user;

        if migrate {
            tracing::info!("moving account tokens the game wrote into the secret store");
            if let Err(err) = self.save().await {
                tracing::warn!("failed to move account tokens into the secret store: {err}");
            }
        }
    }

    /// Secrets first, then the stripped records: a crash in between leaves
    /// tokens in both places rather than in neither
    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn save(&mut self) -> AuthResult<()> {
        let path = match &self.backing.file {
            Some(path) => path.clone(),
            None => paths::auth_file()?,
        };
        if self.backing.vault.is_none() {
            self.backing.vault = Some(Vault::for_platform(paths::config_dir()?));
        }

        let secrets: Secrets = self
            .users
            .values()
            .map(|account| {
                (
                    account.id,
                    AccountSecrets {
                        access_token: account.access_token.clone(),
                        refresh_token: account.refresh_token.clone(),
                    },
                )
            })
            .filter(|(_, secrets)| !secrets.is_empty())
            .collect();
        if let Some(vault) = self.backing.vault.as_mut() {
            vault.save(&secrets).await?;
        }

        let stripped = StoredFile {
            users: self
                .users
                .iter()
                .map(|(id, account)| {
                    let mut account = account.clone();
                    account.access_token.clear();
                    account.refresh_token.clear();
                    (*id, account)
                })
                .collect(),
            default_user: &self.default_user,
        };
        polyio::write_json_atomic_private(&path, &stripped).await?;
        self.backing.stamp = stamp(&path);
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
pub(crate) fn is_transient_auth_error(err: &AuthError) -> bool {
    matches!(
        err,
        AuthError::Minecraft(crate::error::MinecraftAuthError::RequestError { source, .. })
            if source.is_connect() || source.is_timeout()
    )
}

fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use chrono::Utc;

    use super::*;
    use crate::vault::tests::MemoryBackend;

    const ID: Uuid = Uuid::from_u128(7);

    fn account(refresh: &str) -> MinecraftAccount {
        MinecraftAccount {
            id: ID,
            username: "Steve".into(),
            access_token: "access-value".into(),
            refresh_token: refresh.into(),
            expires: Utc::now(),
            kind: AccountKind::Microsoft,
            signed_out: false,
        }
    }

    fn vault(dir: &std::path::Path, backend: &MemoryBackend) -> Vault {
        Vault::new(
            Some(Arc::new(backend.clone())),
            dir.join("auth.secrets.json"),
        )
    }

    #[tokio::test]
    async fn legacy_tokens_move_out_of_auth_json() {
        let dir = polyio::tempdir().await.unwrap();
        let path = dir.dir_path().join("auth.json");
        let mut legacy = HashMap::new();
        legacy.insert(ID, account("legacy-refresh"));
        polyio::write_json_atomic(
            &path,
            serde_json::json!({ "users": legacy, "default_user": null }),
        )
        .await
        .unwrap();
        let backend = MemoryBackend::default();

        let store = CredentialsStore::load_from(path.clone(), vault(dir.dir_path(), &backend))
            .await
            .unwrap();

        assert_eq!(store.users[&ID].refresh_token, "legacy-refresh");
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains("legacy-refresh"), "{on_disk}");
        assert!(!on_disk.contains("access-value"), "{on_disk}");

        let reloaded = CredentialsStore::load_from(path, vault(dir.dir_path(), &backend))
            .await
            .unwrap();
        assert_eq!(reloaded.users[&ID].refresh_token, "legacy-refresh");
        assert_eq!(reloaded.users[&ID].access_token, "access-value");
    }

    #[tokio::test]
    async fn removing_an_account_removes_its_secrets() {
        let dir = polyio::tempdir().await.unwrap();
        let path = dir.dir_path().join("auth.json");
        let backend = MemoryBackend::default();
        let mut store = CredentialsStore::load_from(path, vault(dir.dir_path(), &backend))
            .await
            .unwrap();
        store.users.insert(ID, account("refresh-value"));
        store.save().await.unwrap();
        let stored = String::from_utf8(backend.data.lock().unwrap().clone().unwrap()).unwrap();
        assert!(stored.contains("refresh-value"));

        store.remove_account(ID).await.unwrap();

        let stored = String::from_utf8(backend.data.lock().unwrap().clone().unwrap()).unwrap();
        assert!(!stored.contains("refresh-value"), "{stored}");
    }

    /// What a game does when it switches accounts: rewrite the file in place
    fn rewrite_as_the_game(path: &std::path::Path, edit: impl FnOnce(&mut serde_json::Value)) {
        let saved_at = std::fs::metadata(path).unwrap().modified().unwrap();
        let mut json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        edit(&mut json);
        std::fs::write(path, serde_json::to_vec(&json).unwrap()).unwrap();
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(saved_at)
            .unwrap();
    }

    #[tokio::test]
    async fn default_user_switched_by_the_game_is_picked_up() {
        let dir = polyio::tempdir().await.unwrap();
        let path = dir.dir_path().join("auth.json");
        let backend = MemoryBackend::default();
        let mut store = CredentialsStore::load_from(path.clone(), vault(dir.dir_path(), &backend))
            .await
            .unwrap();
        store.users.insert(ID, account("refresh-value"));
        store.default_user = Some(ID);
        store.save().await.unwrap();

        let mut third = account("");
        third.id = Uuid::from_u128(9);
        third.username = "Third".into();
        third.access_token.clear();
        rewrite_as_the_game(&path, |json| {
            json["users"][third.id.to_string()] = serde_json::to_value(&third).unwrap();
            json["default_user"] = serde_json::json!(third.id);
        });
        store.reload_if_changed().await;

        assert_eq!(store.resolve_default_id().await.unwrap(), Some(third.id));
        assert_eq!(store.users[&ID].refresh_token, "refresh-value");
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains("refresh-value"), "{on_disk}");
    }

    #[tokio::test]
    async fn tokens_a_game_writes_move_to_the_vault() {
        let dir = polyio::tempdir().await.unwrap();
        let path = dir.dir_path().join("auth.json");
        let backend = MemoryBackend::default();
        let mut store = CredentialsStore::load_from(path.clone(), vault(dir.dir_path(), &backend))
            .await
            .unwrap();
        store.users.insert(ID, account("refresh-value"));
        store.save().await.unwrap();

        rewrite_as_the_game(&path, |json| {
            json["users"][ID.to_string()]["refresh_token"] = serde_json::json!("rotated");
        });
        store.reload_if_changed().await;

        assert_eq!(store.users[&ID].refresh_token, "rotated");
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(!on_disk.contains("rotated"), "{on_disk}");
        let stored = String::from_utf8(backend.data.lock().unwrap().clone().unwrap()).unwrap();
        assert!(stored.contains("rotated"), "{stored}");
    }
}
