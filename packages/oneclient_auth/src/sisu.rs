//! Xbox only authorizes child accounts through an app it has registered as a game.
//! The SISU endpoint does that for a device that signs its requests.

use base64::Engine;
use base64::prelude::{BASE64_STANDARD, BASE64_URL_SAFE_NO_PAD};
use chrono::{DateTime, Utc};
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use p256::elliptic_curve::Generate;
use reqwest::{Client, Response};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::{MinecraftAuthError, MinecraftAuthStep};
use crate::msa::{XboxTokenResponse, auth_retry, check_xbox_error, parse_json_text};
use oneclient_common::constants::MINECRAFT_LAUNCHER_CLIENT_ID;

const POLICY_VERSION: [u8; 4] = 1u32.to_be_bytes();
const UNIX_TO_FILETIME_SECS: i64 = 11_644_473_600;

pub struct Device {
    key: SigningKey,
    token: String,
}

impl Device {
    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn register(client: &Client) -> Result<Self, MinecraftAuthError> {
        let step = MinecraftAuthStep::DeviceToken;
        let key = SigningKey::generate();
        let id = Uuid::new_v4().to_string().to_uppercase();

        let res = signed_post(
            client,
            &key,
            "https://device.auth.xboxlive.com",
            "/device/authenticate",
            Some("1"),
            &json!({
                "Properties": {
                    "AuthMethod": "ProofOfPossession",
                    "Id": format!("{{{id}}}"),
                    "DeviceType": "Win32",
                    "Version": "10.16.0",
                    "ProofKey": proof_key(&key)
                },
                "RelyingParty": "http://auth.xboxlive.com",
                "TokenType": "JWT"
            }),
            step,
        )
        .await?;

        let response: XboxTokenResponse = parse_xbox_response(res, step).await?;
        check_xbox_error(step, &response)?;
        let token = response.token.ok_or(MinecraftAuthError::HashError)?;
        Ok(Self { key, token })
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn authorize(
        &self,
        client: &Client,
        msa_access_token: &str,
    ) -> Result<XboxTokenResponse, MinecraftAuthError> {
        let step = MinecraftAuthStep::SisuAuthorize;
        let res = signed_post(
            client,
            &self.key,
            "https://sisu.xboxlive.com",
            "/authorize",
            None,
            &json!({
                "AccessToken": format!("t={msa_access_token}"),
                "AppId": MINECRAFT_LAUNCHER_CLIENT_ID,
                "DeviceToken": self.token,
                "ProofKey": proof_key(&self.key),
                "Sandbox": "RETAIL",
                "SiteName": "user.auth.xboxlive.com",
                "RelyingParty": "rp://api.minecraftservices.com/",
                "UseModernGamertag": true
            }),
            step,
        )
        .await?;

        let response: SisuResponse = parse_xbox_response(res, step).await?;
        check_xbox_error(step, &response.authorization_token)?;
        Ok(response.authorization_token)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SisuResponse {
    authorization_token: XboxTokenResponse,
}

fn proof_key(key: &SigningKey) -> Value {
    let point = key.verifying_key().to_sec1_point(false);
    let coordinate =
        |bytes: Option<&[u8]>| BASE64_URL_SAFE_NO_PAD.encode(bytes.unwrap_or_default());
    json!({
        "kty": "EC",
        "x": coordinate(point.x().map(AsRef::as_ref)),
        "y": coordinate(point.y().map(AsRef::as_ref)),
        "crv": "P-256",
        "alg": "ES256",
        "use": "sig"
    })
}

async fn signed_post(
    client: &Client,
    key: &SigningKey,
    host: &str,
    path: &str,
    contract_version: Option<&str>,
    body: &Value,
    step: MinecraftAuthStep,
) -> Result<Response, MinecraftAuthError> {
    let body = body.to_string();
    let signature = sign_request(key, path, &body, Utc::now());

    auth_retry(|| {
        let mut request = client.post(format!("{host}{path}"));
        if let Some(version) = contract_version {
            request = request.header("x-xbl-contract-version", version);
        }
        request
            .header("Accept", "application/json")
            .header("Content-Type", "application/json; charset=utf-8")
            .header("Signature", &signature)
            .body(body.clone())
            .send()
    })
    .await
    .map_err(|source| MinecraftAuthError::RequestError { step, source })
}

fn sign_request(key: &SigningKey, path: &str, body: &str, now: DateTime<Utc>) -> String {
    let filetime = ((now.timestamp() + UNIX_TO_FILETIME_SECS) * 10_000_000).to_be_bytes();
    let signature: Signature = key.sign(&signed_message(filetime, path, body));

    let mut header = POLICY_VERSION.to_vec();
    header.extend(filetime);
    header.extend(signature.to_bytes());
    BASE64_STANDARD.encode(header)
}

/// Every field ends in a zero byte. The empty one is the `Authorization` header.
fn signed_message(filetime: [u8; 8], path: &str, body: &str) -> Vec<u8> {
    let fields: [&[u8]; 6] = [
        &POLICY_VERSION,
        &filetime,
        b"POST",
        path.as_bytes(),
        b"",
        body.as_bytes(),
    ];
    let mut message = Vec::new();
    for field in fields {
        message.extend_from_slice(field);
        message.push(0);
    }
    message
}

/// These endpoints put the error code in a header and may leave the body empty
async fn parse_xbox_response<T: for<'de> Deserialize<'de>>(
    res: Response,
    step: MinecraftAuthStep,
) -> Result<T, MinecraftAuthError> {
    let status = res.status();
    let header_code = res
        .headers()
        .get("x-err")
        .and_then(|value| value.to_str().ok())
        .and_then(parse_error_code);
    let text = res
        .text()
        .await
        .map_err(|source| MinecraftAuthError::RequestError { step, source })?;

    if !status.is_success() {
        let mut error: XboxTokenResponse = serde_json::from_str(&text).unwrap_or_default();
        if error.x_err == 0 {
            error.x_err = header_code.unwrap_or_default();
        }
        check_xbox_error(step, &error)?;
        tracing::error!(sentry = false, ?step, %status, body = %text, "Xbox endpoint returned a non-success status");
        return Err(MinecraftAuthError::ServiceError {
            step,
            status_code: status,
        });
    }

    parse_json_text(status, text, step)
}

fn parse_error_code(value: &str) -> Option<u64> {
    value.strip_prefix("0x").map_or_else(
        || value.parse().ok(),
        |hex| u64::from_str_radix(hex, 16).ok(),
    )
}

#[cfg(test)]
mod tests {
    use p256::ecdsa::signature::Verifier;

    use super::*;

    #[test]
    fn the_signature_header_carries_the_time_it_signed() {
        let key = SigningKey::generate();
        let now = DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let header = BASE64_STANDARD
            .decode(sign_request(&key, "/authorize", "{}", now))
            .unwrap();

        assert_eq!(header.len(), 4 + 8 + 64);
        assert_eq!(header[..4], POLICY_VERSION);
        let filetime: [u8; 8] = header[4..12].try_into().unwrap();
        assert_eq!(i64::from_be_bytes(filetime), 133_444_736_000_000_000);

        let signature = Signature::from_slice(&header[12..]).unwrap();
        key.verifying_key()
            .verify(&signed_message(filetime, "/authorize", "{}"), &signature)
            .expect("signed with the proof key");
    }

    #[test]
    fn error_codes_are_read_in_either_base() {
        assert_eq!(parse_error_code("2148916238"), Some(2_148_916_238));
        assert_eq!(parse_error_code("0x8015DC0E"), Some(2_148_916_238));
        assert_eq!(parse_error_code("oops"), None);
    }
}
