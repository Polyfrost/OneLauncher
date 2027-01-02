use oneclient_auth::{AccountKind, CredentialsStore, offline_account};
use uuid::Uuid;

#[tokio::test]
async fn a_rename_changes_only_the_name_of_the_session_it_was_read_with() {
    let dir = std::env::temp_dir().join(format!("oneclient-auth-rename-test-{}", Uuid::new_v4()));
    oneclient_common::paths::set_launcher_dir(dir.clone());

    let mut account = offline_account("OldName".to_string());
    account.kind = AccountKind::Microsoft;
    account.access_token = "access".into();
    account.refresh_token = "refresh".into();
    let id = account.id;
    let mut store = CredentialsStore::default();
    store.users.insert(id, account.clone());

    let unchanged = store.rename_account(id, "access", "OldName".into()).await;
    let superseded = store.rename_account(id, "older", "NewName".into()).await;
    let removed = store
        .rename_account(Uuid::new_v4(), "access", "NewName".into())
        .await;
    let wrote_early = oneclient_common::paths::auth_file().unwrap().exists();
    let name_before = store.users[&id].username.clone();

    let renamed = store.rename_account(id, "access", "NewName".into()).await;
    let saved = CredentialsStore::load().await.unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    assert!(!unchanged.unwrap());
    assert!(!superseded.unwrap());
    assert!(!removed.unwrap());
    assert!(!wrote_early);
    assert_eq!(name_before, "OldName");

    assert!(renamed.unwrap());
    let saved = &saved.users[&id];
    assert_eq!(saved.username, "NewName");
    assert_eq!(saved.access_token, account.access_token);
    assert_eq!(saved.refresh_token, account.refresh_token);
    assert_eq!(saved.expires, account.expires);
    assert!(!saved.signed_out);
}
