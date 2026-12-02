//! Custom cosmetic colors. The backend only offers them over the websocket, so requests go
//! through the live session: a second connection would show the player as online.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::{PlusError, plus_blocked};

const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
const QUEUE: usize = 16;

/// RGB by palette slot id
pub type Palette = BTreeMap<String, i32>;

/// The palette slot an aura's particle color is kept in
pub const AURA_SLOT: &str = "aura";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedColors {
    /// Every saved palette by cosmetic id, shown or not
    pub palettes: HashMap<i32, Palette>,
    pub active: HashSet<i32>,
}

impl SavedColors {
    /// The palette others see, empty while the cosmetic shows its own colors
    pub fn worn(&self, cosmetic: i32) -> Palette {
        self.palettes
            .get(&cosmetic)
            .filter(|_| self.active.contains(&cosmetic))
            .cloned()
            .unwrap_or_default()
    }
}

pub(crate) struct Request {
    packet: Value,
    reply: oneshot::Sender<Result<Reply, PlusError>>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct Reply {
    #[serde(rename = "type")]
    kind: String,
    request_id: u64,
    #[serde(default)]
    saved_colors: Option<HashMap<i32, Palette>>,
    #[serde(default)]
    saved_colors_active: Option<HashSet<i32>>,
    #[serde(default)]
    error_code: String,
    #[serde(default)]
    message: String,
}

static SESSION: Mutex<Option<(Uuid, mpsc::Sender<Request>)>> = Mutex::new(None);

/// Opens the live session to requests for as long as the receiver is held
pub(crate) fn open(account: Uuid) -> mpsc::Receiver<Request> {
    let (sender, receiver) = mpsc::channel(QUEUE);
    if let Ok(mut session) = SESSION.lock() {
        *session = Some((account, sender));
    }
    receiver
}

/// The session's requests that wait for an answer
#[derive(Default)]
pub(crate) struct Pending {
    next: u64,
    waiting: HashMap<u64, oneshot::Sender<Result<Reply, PlusError>>>,
}

impl Pending {
    /// Numbers a request and returns the packet to send for it
    pub(crate) fn begin(&mut self, request: Request) -> String {
        self.waiting.retain(|_, reply| !reply.is_closed());
        self.next += 1;
        let mut packet = request.packet;
        packet["request_id"] = self.next.into();
        self.waiting.insert(self.next, request.reply);
        packet.to_string()
    }

    /// Takes a packet that answers a request, returning whether it was a snapshot
    pub(crate) fn answer(&mut self, payload: &str) -> Option<bool> {
        if self.waiting.is_empty() {
            return None;
        }
        let reply: Reply = serde_json::from_str(payload).ok()?;
        let waiting = self.waiting.remove(&reply.request_id)?;
        let snapshot = reply.kind == "SubscriptionSnapshot";
        let result = if reply.kind == "Error" {
            Err(PlusError::Rejected {
                code: reply.error_code,
                message: reply.message,
            })
        } else {
            Ok(reply)
        };
        let _ = waiting.send(result);
        Some(snapshot)
    }
}

async fn request(account: Uuid, packet: Value) -> Result<Reply, PlusError> {
    if plus_blocked() {
        return Err(PlusError::ConsentRequired);
    }
    let session = SESSION.lock().ok().and_then(|session| session.clone());
    let sender = session
        .filter(|(owner, _)| *owner == account)
        .map(|(_, sender)| sender)
        .ok_or(PlusError::NotConnected)?;
    let (reply, answered) = oneshot::channel();
    sender
        .send(Request { packet, reply })
        .await
        .map_err(|_| PlusError::NotConnected)?;
    tokio::time::timeout(REPLY_TIMEOUT, answered)
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(PlusError::NotConnected)?
}

pub async fn saved(account: Uuid) -> Result<SavedColors, PlusError> {
    let packet = json!({ "type": "SubscribePlayers", "players": [account] });
    let reply = request(account, packet).await?;
    // Absent from backends that don't have custom colors yet
    let palettes = reply.saved_colors.ok_or(PlusError::NotConnected)?;
    Ok(SavedColors {
        active: reply
            .saved_colors_active
            .unwrap_or_else(|| palettes.keys().copied().collect()),
        palettes,
    })
}

pub async fn save(
    account: Uuid,
    cosmetic: i32,
    colors: &Palette,
    active: bool,
) -> Result<(), PlusError> {
    let colors = (!colors.is_empty()).then_some(colors);
    let packet = json!({
        "type": "SetCosmeticColors",
        "cosmetic_id": cosmetic,
        "colors": colors,
        "active": active,
    });
    request(account, packet).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn begin(pending: &mut Pending) -> (Value, oneshot::Receiver<Result<Reply, PlusError>>) {
        let (reply, answered) = oneshot::channel();
        let packet = json!({ "type": "SetCosmeticColors" });
        let sent = pending.begin(Request { packet, reply });
        (serde_json::from_str(&sent).unwrap(), answered)
    }

    #[test]
    fn answers_reach_the_request_they_name() {
        let mut pending = Pending::default();
        let (first, mut first_answer) = begin(&mut pending);
        let (second, mut second_answer) = begin(&mut pending);
        assert_eq!(
            (&first["request_id"], &second["request_id"]),
            (&json!(1), &json!(2))
        );

        // Other traffic is left for the rest of the session
        assert_eq!(
            pending.answer(r#"{"type":"SubscriptionSnapshot","request_id":null}"#),
            None
        );
        assert_eq!(
            pending.answer(r#"{"type":"SharedEmoteResolved","request_id":"00000000-0000-0000-0000-000000000000"}"#),
            None
        );

        let error =
            r#"{"type":"Error","error_code":"rate_limited","message":"slow down","request_id":2}"#;
        assert_eq!(pending.answer(error), Some(false));
        assert!(matches!(
            second_answer.try_recv().unwrap(),
            Err(PlusError::Rejected { code, .. }) if code == "rate_limited"
        ));

        let snapshot = r#"{"type":"SubscriptionSnapshot","request_id":1,"users":[],
            "saved_colors":{"4":{"felt":255},"5":{"felt":1}},"saved_colors_active":[4]}"#;
        assert_eq!(pending.answer(snapshot), Some(true));
        let reply = first_answer.try_recv().unwrap().unwrap();
        let saved = SavedColors {
            palettes: reply.saved_colors.unwrap(),
            active: reply.saved_colors_active.unwrap(),
        };
        assert_eq!(saved.worn(4), Palette::from([("felt".into(), 255)]));
        assert!(saved.worn(5).is_empty());
        assert_eq!(pending.answer(snapshot), None);
    }
}
