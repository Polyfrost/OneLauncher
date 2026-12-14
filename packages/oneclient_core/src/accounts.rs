use std::time::Duration;

use oneclient_auth::AuthService;
use uuid::Uuid;

const SIGN_OUT_LEAVE_LIMIT: Duration = Duration::from_secs(10);

pub async fn leave_party_before_sign_out(auth: &AuthService, id: Uuid) {
    let left = tokio::time::timeout(SIGN_OUT_LEAVE_LIMIT, async {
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
    .and_then(|left| left);

    if let Err(err) = left {
        tracing::warn!(%id, "could not leave the party before signing out: {err}");
    }
}
