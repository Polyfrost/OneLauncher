#![cfg(windows)]

use oneclient_auth::{AccountKind, CredentialsStore, offline_account};
use uuid::Uuid;

#[tokio::test]
async fn account_tokens_round_trip_without_plaintext_on_disk() {
    let (_guard, dir) = isolated_launcher_dir().await;

    let mut account = offline_account("ProtectedUser".into());
    account.kind = AccountKind::Microsoft;
    account.access_token = "test-account-access-token".into();
    account.refresh_token = "test-account-refresh-token".into();

    let mut store = CredentialsStore::default();
    store.commit_account(account.clone()).await.unwrap();
    let path = oneclient_common::paths::auth_file().unwrap();
    let persisted = std::fs::read(&path).unwrap();
    let loaded = CredentialsStore::load().await.unwrap();
    std::fs::remove_dir_all(dir).unwrap();

    assert_eq!(loaded.default_user, Some(account.id));
    let restored = loaded.get_account(account.id).unwrap();
    assert_eq!(restored.access_token, account.access_token);
    assert_eq!(restored.refresh_token, account.refresh_token);
    let bytes = String::from_utf8_lossy(&persisted);
    assert!(!bytes.contains(&account.access_token));
    assert!(!bytes.contains(&account.refresh_token));
}

#[tokio::test]
async fn legacy_migration_preserves_accounts_and_rejects_plaintext_in_the_protected_store() {
    // This file's tests share the current process's OnceLock. Use the same
    // launcher directory and serialize tests that access it.
    let (_guard, dir) = isolated_launcher_dir().await;
    let mut account = offline_account("LegacyUser".into());
    account.kind = AccountKind::Microsoft;
    account.access_token = "test-legacy-access-token".into();
    account.refresh_token = "test-legacy-refresh-token".into();
    let mut legacy = CredentialsStore::default();
    legacy.default_user = Some(account.id);
    legacy.users.insert(account.id, account.clone());
    let legacy_bytes = serde_json::to_vec(&legacy).unwrap();

    let legacy_path = oneclient_common::paths::legacy_auth_file().unwrap();
    let protected_path = oneclient_common::paths::auth_file().unwrap();
    std::fs::write(&legacy_path, &legacy_bytes).unwrap();

    let restored = CredentialsStore::load().await.unwrap();
    assert_eq!(restored.default_user, Some(account.id));
    assert_eq!(restored.get_account(account.id), Some(&account));
    assert!(!legacy_path.exists());
    let bytes = std::fs::read(&protected_path).unwrap();
    let raw = String::from_utf8_lossy(&bytes);
    assert!(!raw.contains(&account.access_token));
    assert!(!raw.contains(&account.refresh_token));

    // Simulate a migration interrupted after the encrypted file was written.
    std::fs::write(&legacy_path, &legacy_bytes).unwrap();
    assert_eq!(
        CredentialsStore::load().await.unwrap().default_user,
        Some(account.id)
    );
    assert!(!legacy_path.exists());

    // An independent legacy writer must not modify the encrypted account data.
    legacy.default_user = None;
    std::fs::write(&legacy_path, serde_json::to_vec(&legacy).unwrap()).unwrap();
    assert_eq!(
        CredentialsStore::load().await.unwrap().default_user,
        Some(account.id)
    );
    assert!(legacy_path.exists());

    // The protected path must reject plaintext, even alongside a legacy file.
    std::fs::write(&protected_path, &legacy_bytes).unwrap();
    assert!(CredentialsStore::load().await.unwrap().users.is_empty());
    assert!(legacy_path.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

async fn isolated_launcher_dir() -> (
    tokio::sync::MutexGuard<'static, ()>,
    &'static std::path::Path,
) {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let guard = LOCK.lock().await;
    let dir = DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("oneclient-protected-auth-{}", Uuid::new_v4()));
        oneclient_common::paths::set_launcher_dir(dir.clone());
        dir
    });
    std::fs::create_dir_all(dir).unwrap();
    (guard, dir)
}
