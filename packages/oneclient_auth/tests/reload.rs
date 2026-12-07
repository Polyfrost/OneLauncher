use oneclient_auth::{AccountKind, CredentialsStore, offline_account};
use uuid::Uuid;

fn fake_microsoft_account(username: &str) -> oneclient_auth::MinecraftAccount {
    let mut account = offline_account(username.to_string());
    account.kind = AccountKind::Microsoft;
    account.access_token = "access".into();
    account.refresh_token = "refresh".into();
    account
}

#[tokio::test]
async fn default_user_switched_by_the_game_is_picked_up() {
    let dir = std::env::temp_dir().join(format!("oneclient-auth-reload-test-{}", Uuid::new_v4()));
    oneclient_common::paths::set_launcher_dir(dir.clone());

    let first = fake_microsoft_account("First");
    let second = fake_microsoft_account("Second");
    let third = fake_microsoft_account("Third");
    let (first_id, second_id, third_id) = (first.id, second.id, third.id);
    let mut store = CredentialsStore::default();
    store.users.insert(first_id, first);
    store.users.insert(second_id, second);
    store.default_user = Some(first_id);
    store.save().await.unwrap();

    let mut launcher = CredentialsStore::load().await.unwrap();

    let path = oneclient_common::paths::auth_file().unwrap();
    let saved_at = std::fs::metadata(&path).unwrap().modified().unwrap();
    let mut json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    json["users"][third_id.to_string()] = serde_json::to_value(&third).unwrap();
    json["default_user"] = serde_json::json!(third_id);
    std::fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(saved_at)
        .unwrap();

    launcher.reload_if_changed().await;
    let default = launcher.resolve_default_id().await.unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(default, Some(third_id));
}
