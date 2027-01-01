use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::{BoxStream, Stream, iter, try_unfold};
use reqwest::header::{ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, ETAG, HeaderValue, RANGE};
use reqwest::{Method, Response, StatusCode};

use crate::error::RequestError;
use crate::request::HttpRequest;
use crate::service::RequestClient;

pub(crate) const STALL_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(150)
} else {
    Duration::from_secs(5)
};

/// Headers stuck behind a frozen TLS record never arrive, and asking again
/// for the whole file freezes the same way
pub(crate) const HEADER_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(10)
};

/// A connection that delivered less than this before stalling made no progress
pub(crate) const MIN_PIECE: u64 = 4 * 1024;
/// Small enough to fit in the first TLS record after the handshake
const PROBE: u64 = MIN_PIECE;
const MAX_PIECE: u64 = 1024 * 1024;
const MAX_MISSES: u32 = 3;
const FIRST_GROWTH_AFTER: u32 = 8;
const REMEMBER_FOR: Duration = Duration::from_mins(10);

#[derive(Debug, Clone, Copy)]
struct Learned {
    piece: u64,
    grow_after: u32,
    at: Instant,
}

/// Piece sizes learned per host, so each file on a freezing network doesn't
/// wait out the same stalls again
#[derive(Debug, Clone, Default)]
pub(crate) struct PieceMemory(Arc<Mutex<HashMap<String, Learned>>>);

impl PieceMemory {
    fn get(&self, host: &str) -> Option<Learned> {
        let mut hosts = self.0.lock().unwrap_or_else(|err| err.into_inner());
        let learned = *hosts.get(host)?;
        if learned.at.elapsed() < REMEMBER_FOR {
            return Some(learned);
        }
        hosts.remove(host);
        None
    }

    fn set(&self, host: &str, piece: Option<(u64, u32)>) {
        let mut hosts = self.0.lock().unwrap_or_else(|err| err.into_inner());
        match piece {
            Some((piece, grow_after)) => {
                hosts.insert(
                    host.to_string(),
                    Learned {
                        piece,
                        grow_after,
                        at: Instant::now(),
                    },
                );
            }
            None => {
                hosts.remove(host);
            }
        }
    }
}

/// Some networks freeze every connection after the first few KB. Once two
/// connections in a row freeze after about as many bytes, later requests ask
/// for no more than that so they finish instead of each waiting out a stall.
/// One stall alone only means a reconnect for the whole remainder, unless it
/// delivered next to nothing, as when the freeze hides a whole TLS record:
/// then a small probe follows and grows from there
#[derive(Debug)]
pub(crate) struct FreezeTracker {
    piece: Option<u64>,
    last_freeze: Option<u64>,
    misses: u32,
    finished: u32,
    grow_after: u32,
    grown: bool,
    thawed: bool,
    /// Learned pieces are shared with later requests to the host only once
    /// freezes repeated, so one hiccup doesn't slow the host down
    proven: bool,
    memory: Option<(PieceMemory, String)>,
}

impl Default for FreezeTracker {
    fn default() -> Self {
        Self {
            piece: None,
            last_freeze: None,
            misses: 0,
            finished: 0,
            grow_after: FIRST_GROWTH_AFTER,
            grown: false,
            thawed: false,
            proven: false,
            memory: None,
        }
    }
}

fn similar(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= a.max(b) / 4
}

impl FreezeTracker {
    /// Most bytes the next request should ask for, `None` for all that is left
    pub(crate) fn piece(&self) -> Option<u64> {
        self.piece
    }

    /// Records a connection that went silent after `delivered` bytes. `false`
    /// once too many in a row delivered next to nothing
    pub(crate) fn froze(&mut self, delivered: u64) -> bool {
        let previous = self.last_freeze.replace(delivered);
        let repeated = delivered < MAX_PIECE
            && previous.is_some_and(|previous| {
                similar(previous, delivered) || previous.max(delivered) < MIN_PIECE
            });
        let going = if delivered < MIN_PIECE {
            match self.piece {
                None => {
                    self.grow_after = 1;
                    self.set_piece(PROBE);
                    true
                }
                Some(piece) if piece > PROBE => {
                    self.fall_back((piece / 2).max(PROBE));
                    true
                }
                Some(_) => self.missed(),
            }
        } else {
            self.misses = 0;
            if delivered >= MAX_PIECE {
                self.last_freeze = None;
            } else if self.piece.is_some() {
                self.fall_back(delivered);
            } else if repeated {
                self.set_piece(delivered);
            }
            true
        };
        if repeated && !self.proven {
            self.proven = true;
            self.remember(self.piece.map(|piece| (piece, self.grow_after)));
        }
        going
    }

    /// Records a connection that could not be opened. `false` once too many
    /// in a row failed
    pub(crate) fn missed(&mut self) -> bool {
        self.misses += 1;
        self.misses <= MAX_MISSES
    }

    pub(crate) fn misses(&self) -> u32 {
        self.misses
    }

    /// New connections keep delivering next to nothing, so another one won't
    /// help and the current one should be waited out until its read times out
    pub(crate) fn exhausted(&self) -> bool {
        self.thawed || self.misses >= MAX_MISSES
    }

    /// Records a connection that was waited out and delivered again. Its
    /// stalls are pauses, not freezes, so it isn't cut into pieces any more
    pub(crate) fn thawed(&mut self) {
        self.thawed = true;
        self.misses = 0;
        self.piece = None;
        self.remember(None);
    }

    /// Records a request limited to [`Self::piece`] that arrived whole. After
    /// enough of them the pieces double, in case the network got better
    pub(crate) fn finished_piece(&mut self) {
        if self.thawed {
            return;
        }
        self.misses = 0;
        self.grown = false;
        let Some(piece) = self.piece else {
            return;
        };
        self.finished += 1;
        if self.finished >= self.grow_after && piece < MAX_PIECE {
            let piece = (piece * 2).min(MAX_PIECE);
            self.piece = Some(piece);
            self.finished = 0;
            self.grown = true;
            self.remember((piece < MAX_PIECE).then_some((piece, self.grow_after)));
        }
    }

    /// A piece that froze after growing is grown more slowly from then on
    fn fall_back(&mut self, piece: u64) {
        if self.grown {
            self.grow_after = (self.grow_after.saturating_mul(4)).max(FIRST_GROWTH_AFTER);
        }
        self.set_piece(piece);
    }

    fn set_piece(&mut self, piece: u64) {
        self.piece = Some(piece);
        self.finished = 0;
        self.grown = false;
        self.remember(Some((piece, self.grow_after)));
    }

    fn remember(&self, piece: Option<(u64, u32)>) {
        if self.proven
            && let Some((memory, host)) = &self.memory
        {
            memory.set(host, piece);
        }
    }

    /// Starts from what earlier requests to the same host learned
    pub(crate) fn for_url(client: &RequestClient, url: &reqwest::Url) -> Self {
        let Some(host) = url.host_str() else {
            return Self::default();
        };
        let memory = client.pieces().clone();
        let learned = memory.get(host);
        Self {
            piece: learned.map(|learned| learned.piece),
            grow_after: learned.map_or(FIRST_GROWTH_AFTER, |learned| learned.grow_after),
            proven: learned.is_some(),
            memory: Some((memory, host.to_string())),
            ..Self::default()
        }
    }
}

pub(crate) fn resume_delay(misses: u32) -> Duration {
    let base = if cfg!(test) {
        Duration::from_millis(10)
    } else {
        Duration::from_secs(1)
    };
    base * (1 << misses.saturating_sub(1).min(4))
}

pub(crate) fn worth_resuming(err: &reqwest::Error) -> bool {
    (err.is_connect() || err.is_timeout() || err.is_request())
        && crate::error::classify_network_failure(err) == crate::error::NetworkFailure::Generic
}

/// First byte and full length of a partial response
pub(crate) fn served_range(response: &Response) -> Option<(u64, u64)> {
    if response.status() != StatusCode::PARTIAL_CONTENT {
        return None;
    }
    let value = response.headers().get(CONTENT_RANGE)?.to_str().ok()?;
    let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (first, _) = range.split_once('-')?;
    Some((first.parse().ok()?, total.parse().ok()?))
}

/// Length of the whole file, also for a partial response
pub(crate) fn full_length(response: &Response) -> Option<u64> {
    match served_range(response) {
        Some((_, total)) => Some(total),
        None => response.content_length(),
    }
}

/// Compression weakens an `ETag` without the content behind it changing
fn etag(response: &Response) -> Option<String> {
    let value = response.headers().get(ETAG)?.to_str().ok()?;
    Some(value.strip_prefix("W/").unwrap_or(value).to_string())
}

fn strong_etag(response: &Response) -> Option<String> {
    let value = response.headers().get(ETAG)?.to_str().ok()?;
    (!value.starts_with("W/")).then(|| value.to_string())
}

/// `request` limited to `piece` bytes from `from`, or all from there, on a
/// connection of its own
fn range_request(original: &HttpRequest, from: u64, piece: Option<u64>) -> Option<HttpRequest> {
    let mut request = original.request.try_clone()?;
    let range = match piece {
        Some(piece) => format!("bytes={from}-{}", from + piece - 1),
        None => format!("bytes={from}-"),
    };
    let headers = request.headers_mut();
    headers.insert(RANGE, range.parse().ok()?);
    // Offsets count decoded bytes
    headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("identity"));
    let mut options = original.options.clone().fresh_connection(true);
    options.header_timeout = Some(HEADER_TIMEOUT);
    Some(HttpRequest { request, options })
}

/// Sends a GET whose body is then read with [`resumable_body`], which
/// carries on from a partial answer to it. When the headers time out, or the
/// host's connections were seen freezing, a small first piece is asked for on
/// a fresh connection instead. A host that stays silent for both fails with
/// the first timeout. Otherwise anything wrong with the piece falls back to the
/// plain request
pub(crate) async fn send_first(
    client: &RequestClient,
    request: HttpRequest,
    verified: bool,
) -> Result<Response, RequestError> {
    let original = (request.request.method() == Method::GET
        && !request.request.headers().contains_key(RANGE))
    .then(|| request.request.try_clone())
    .flatten();
    let Some(original) = original else {
        return client.send(request).await;
    };
    let original = HttpRequest {
        request: original,
        options: request.options.clone(),
    };
    let mut freezes = FreezeTracker::for_url(client, request.request.url());
    let mut timed_out = None;
    if freezes.piece().is_none() {
        match client.send(request).await {
            Err(RequestError::ReqwestError(err)) if err.is_timeout() && !err.is_connect() => {
                tracing::info!(url = %original.request.url(), "response headers timed out, asking for a small piece");
                freezes.froze(0);
                timed_out = Some(err);
            }
            sent => return sent,
        }
    }
    let probed = match range_request(&original, 0, freezes.piece()) {
        Some(probe) => client.send(probe).await.ok(),
        None => None,
    };
    if let Some(response) = probed {
        // An empty file has no first piece
        let empty = response.status() == StatusCode::RANGE_NOT_SATISFIABLE;
        if !empty && response.status() != StatusCode::PARTIAL_CONTENT {
            return Ok(response);
        }
        // Only a body known to be the same file can be stitched together
        if served_range(&response).is_some_and(|(first, _)| first == 0)
            && (verified || strong_etag(&response).is_some())
        {
            return Ok(response);
        }
    } else if let Some(err) = timed_out {
        return Err(err.into());
    }
    client.send(original).await
}

struct ResumableBody {
    client: RequestClient,
    /// `None` once the body can only be read to its end as it is
    request: Option<HttpRequest>,
    verified: bool,
    etag: Option<String>,
    url: String,
    stream: BoxStream<'static, reqwest::Result<Bytes>>,
    /// Decoded bytes, so also the offset into the uncompressed file
    got: u64,
    opened_at: u64,
    /// Known once a range was served
    total: Option<u64>,
    freezes: FreezeTracker,
}

enum Opened {
    New,
    /// The stream that stalled carried on or ended before a new one was ready
    Recovered(Option<reqwest::Result<Bytes>>),
    Failed,
}

/// The body of `response`, which carries on from the last byte on a new
/// connection when it stalls. `request` is the one that was answered, `None`
/// turns resuming off. A partial `response` from byte 0, as [`send_first`]
/// may return, is continued to the end of the file.
///
/// Without `verified`, which promises that the caller checks a hash, only a
/// body whose `ETag` still matches is continued
pub(crate) fn resumable_body(
    client: &RequestClient,
    request: Option<HttpRequest>,
    response: Response,
    verified: bool,
) -> impl Stream<Item = Result<Bytes, RequestError>> + Send + use<> {
    let etag = etag(&response);
    // Keyed by the asked-for host, as `send_first` looks it up
    let freezes = FreezeTracker::for_url(
        client,
        request
            .as_ref()
            .map_or(response.url(), |request| request.request.url()),
    );
    let total = served_range(&response)
        .filter(|(first, _)| *first == 0)
        .map(|(_, total)| total);
    let request = request.filter(|request| {
        (response.status() == StatusCode::OK || total.is_some())
            && request.request.method() == Method::GET
            && !request.request.headers().contains_key(RANGE)
            && (verified || etag.is_some())
    });
    let body = ResumableBody {
        freezes,
        client: client.clone(),
        total: total.filter(|_| request.is_some()),
        request,
        verified,
        etag,
        url: response.url().to_string(),
        stream: response.bytes_stream().boxed(),
        got: 0,
        opened_at: 0,
    };
    try_unfold(body, |mut body| async move {
        Ok(body.next().await?.map(|chunk| (chunk, body)))
    })
}

impl ResumableBody {
    async fn next(&mut self) -> Result<Option<Bytes>, RequestError> {
        loop {
            let item = if self.request.is_some() && !self.freezes.exhausted() {
                match tokio::time::timeout(STALL_TIMEOUT, self.stream.next()).await {
                    Ok(item) => item,
                    Err(_stalled) => match self.resume(true).await? {
                        Opened::New => continue,
                        Opened::Recovered(item) => {
                            self.freezes.thawed();
                            item
                        }
                        Opened::Failed => {
                            self.request = None;
                            continue;
                        }
                    },
                }
            } else {
                let waited = Instant::now();
                let item = self.stream.next().await;
                if self.freezes.exhausted() && waited.elapsed() >= STALL_TIMEOUT {
                    self.freezes.thawed();
                }
                item
            };

            match item {
                Some(Ok(chunk)) => {
                    self.got += chunk.len() as u64;
                    return Ok(Some(chunk));
                }
                Some(Err(err)) => {
                    if !matches!(self.resume(false).await?, Opened::New) {
                        return Err(err.into());
                    }
                }
                None => {
                    let Some(total) = self.total.filter(|total| *total != self.got) else {
                        return Ok(None);
                    };
                    if self.got > total || self.got == self.opened_at {
                        return Err(self.incomplete());
                    }
                    self.freezes.finished_piece();
                    if !matches!(self.open(false).await, Opened::New) {
                        return Err(self.incomplete());
                    }
                }
            }
        }
    }

    /// `alive` when the current stream may still deliver
    async fn resume(&mut self, alive: bool) -> Result<Opened, RequestError> {
        if self.request.is_none() {
            return Ok(Opened::Failed);
        }
        if !self.freezes.froze(self.got - self.opened_at) {
            return Err(self.incomplete());
        }
        Ok(self.open(alive).await)
    }

    fn incomplete(&self) -> RequestError {
        RequestError::IncompleteBody {
            source_desc: self.url.clone(),
            expected: self.total.unwrap_or(self.got),
            actual: self.got,
        }
    }

    /// Leaves the current stream in place unless the server continues the same
    /// file where it stopped. While a new connection opens the current stream
    /// is still read, or its read timeout would end it if it recovers
    async fn open(&mut self, mut alive: bool) -> Opened {
        let Some(original) = self.request.as_ref() else {
            return Opened::Failed;
        };
        let (client, got, freezes) = (&self.client, self.got, &mut self.freezes);
        let response = {
            let connect = async {
                loop {
                    let request = range_request(original, got, freezes.piece())?;
                    match client.send(request).await {
                        Ok(response) => return Some(response),
                        Err(RequestError::HeadersStalled { .. }) => {
                            if !freezes.froze(0) {
                                return None;
                            }
                        }
                        Err(RequestError::ReqwestError(err)) if worth_resuming(&err) => {
                            if !freezes.missed() {
                                return None;
                            }
                        }
                        Err(_) => return None,
                    }
                    if freezes.misses() > 0 {
                        tokio::time::sleep(resume_delay(freezes.misses())).await;
                    }
                }
            };
            let mut connect = std::pin::pin!(connect);
            loop {
                tokio::select! {
                    response = &mut connect => break response,
                    item = self.stream.next(), if alive => match item {
                        Some(Err(err)) => {
                            alive = false;
                            self.stream = iter([Err(err)]).boxed();
                        }
                        item => return Opened::Recovered(item),
                    },
                }
            }
        };
        let Some(response) = response else {
            return Opened::Failed;
        };
        let Some(total) = self.continues(&response) else {
            return Opened::Failed;
        };
        if self.total.is_none() {
            tracing::info!(
                url = %self.url,
                got = self.got,
                total,
                "response body stopped, resuming on a new connection"
            );
        }
        self.total = Some(total);
        self.opened_at = self.got;
        self.stream = response.bytes_stream().boxed();
        Opened::New
    }

    fn continues(&self, response: &Response) -> Option<u64> {
        let (first, total) = served_range(response)?;
        let same_file = match (&self.etag, strong_etag(response)) {
            (Some(before), Some(now)) => *before == now,
            _ => self.verified,
        };
        (first == self.got
            && self.total.is_none_or(|known| known == total)
            && !response.headers().contains_key(CONTENT_ENCODING)
            && same_file)
            .then_some(total)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_freeze_leaves_requests_whole() {
        let mut freezes = FreezeTracker::default();
        assert!(freezes.froze(16 * 1024));
        assert_eq!(freezes.piece(), None);
        assert!(freezes.froze(200 * 1024));
        assert_eq!(freezes.piece(), None);
    }

    #[test]
    fn two_similar_freezes_in_a_row_set_the_piece() {
        let mut freezes = FreezeTracker::default();
        assert!(freezes.froze(15 * 1024));
        assert!(freezes.froze(16 * 1024));
        assert_eq!(freezes.piece(), Some(16 * 1024));
    }

    #[test]
    fn connections_that_deliver_nothing_run_out() {
        let mut freezes = FreezeTracker::default();
        assert!(freezes.froze(16 * 1024));
        assert!(freezes.froze(16 * 1024));
        while freezes.piece() != Some(PROBE) {
            assert!(freezes.froze(0));
        }
        for _ in 0..MAX_MISSES {
            assert!(!freezes.exhausted());
            assert!(freezes.froze(0));
        }
        assert!(freezes.exhausted());
        assert!(!freezes.froze(0));
    }

    #[test]
    fn a_piece_that_grew_too_far_falls_back() {
        let mut freezes = FreezeTracker::default();
        freezes.froze(16 * 1024);
        freezes.froze(16 * 1024);
        for _ in 0..FIRST_GROWTH_AFTER {
            freezes.finished_piece();
        }
        assert_eq!(freezes.piece(), Some(32 * 1024));
        assert!(freezes.froze(16 * 1024));
        assert_eq!(freezes.piece(), Some(16 * 1024));
        for _ in 0..FIRST_GROWTH_AFTER {
            freezes.finished_piece();
        }
        assert_eq!(freezes.piece(), Some(16 * 1024));
    }
}
