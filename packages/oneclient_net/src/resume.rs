use std::time::Duration;

use bytes::Bytes;
use futures_util::StreamExt;
use futures_util::stream::{BoxStream, Stream, try_unfold};
use reqwest::header::{CONTENT_ENCODING, CONTENT_RANGE, ETAG, RANGE};
use reqwest::{Method, Response, StatusCode};

use crate::error::RequestError;
use crate::request::HttpRequest;
use crate::service::RequestClient;

pub(crate) const STALL_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_millis(150)
} else {
    Duration::from_secs(5)
};

/// A connection that delivered less than this before stalling made no progress
pub(crate) const MIN_PIECE: u64 = 4 * 1024;
const MAX_PIECE: u64 = 1024 * 1024;
const MAX_MISSES: u32 = 3;
const FIRST_GROWTH_AFTER: u32 = 8;

/// Some networks freeze every connection after the first few KB. Once two
/// connections in a row freeze after about as many bytes, later requests ask
/// for no more than that so they finish instead of each waiting out a stall.
/// One stall alone only means a reconnect for the whole remainder
#[derive(Debug)]
pub(crate) struct FreezeTracker {
    piece: Option<u64>,
    last_freeze: Option<u64>,
    misses: u32,
    finished: u32,
    grow_after: u32,
    grown: bool,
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
        if delivered < MIN_PIECE {
            return self.missed();
        }
        self.misses = 0;
        let previous = self.last_freeze.replace(delivered);
        if delivered >= MAX_PIECE {
            self.last_freeze = None;
        } else if self.piece.is_some() {
            if self.grown {
                self.grow_after = self.grow_after.saturating_mul(4);
            }
            self.set_piece(delivered);
        } else if previous.is_some_and(|previous| similar(previous, delivered)) {
            self.set_piece(delivered);
        }
        true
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
        self.misses >= MAX_MISSES
    }

    /// Records a request limited to [`Self::piece`] that arrived whole. After
    /// enough of them the pieces double, in case the network got better
    pub(crate) fn finished_piece(&mut self) {
        self.misses = 0;
        self.grown = false;
        let Some(piece) = self.piece else {
            return;
        };
        self.finished += 1;
        if self.finished >= self.grow_after && piece < MAX_PIECE {
            self.piece = Some((piece * 2).min(MAX_PIECE));
            self.finished = 0;
            self.grown = true;
        }
    }

    fn set_piece(&mut self, piece: u64) {
        self.piece = Some(piece);
        self.finished = 0;
        self.grown = false;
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

/// Compression weakens an `ETag` without the content behind it changing
fn etag(response: &Response) -> Option<String> {
    let value = response.headers().get(ETAG)?.to_str().ok()?;
    Some(value.strip_prefix("W/").unwrap_or(value).to_string())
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

/// The body of `response`, which carries on from the last byte on a new
/// connection when it stalls. `request` is the one that was answered, `None`
/// turns resuming off.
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
    let request = request.filter(|request| {
        response.status() == StatusCode::OK
            && request.request.method() == Method::GET
            && !request.request.headers().contains_key(RANGE)
            && (verified || etag.is_some())
    });
    let body = ResumableBody {
        client: client.clone(),
        request,
        verified,
        etag,
        url: response.url().to_string(),
        stream: response.bytes_stream().boxed(),
        got: 0,
        opened_at: 0,
        total: None,
        freezes: FreezeTracker::default(),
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
                    Err(_stalled) => {
                        if !self.resume().await? {
                            self.request = None;
                        }
                        continue;
                    }
                }
            } else {
                self.stream.next().await
            };

            match item {
                Some(Ok(chunk)) => {
                    self.got += chunk.len() as u64;
                    return Ok(Some(chunk));
                }
                Some(Err(err)) => {
                    if !self.resume().await? {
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
                    if !self.open().await {
                        return Err(self.incomplete());
                    }
                }
            }
        }
    }

    /// `Ok(false)` when the body can't be continued from where it stopped
    async fn resume(&mut self) -> Result<bool, RequestError> {
        if self.request.is_none() {
            return Ok(false);
        }
        if !self.freezes.froze(self.got - self.opened_at) {
            return Err(self.incomplete());
        }
        Ok(self.open().await)
    }

    fn incomplete(&self) -> RequestError {
        RequestError::IncompleteBody {
            source_desc: self.url.clone(),
            expected: self.total.unwrap_or(self.got),
            actual: self.got,
        }
    }

    /// Leaves the current stream in place unless the server continues the same
    /// file where it stopped
    async fn open(&mut self) -> bool {
        loop {
            let Some(request) = self.range_request() else {
                return false;
            };
            match self.client.send(request).await {
                Ok(response) => {
                    let Some(total) = self.continues(&response) else {
                        return false;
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
                    return true;
                }
                Err(RequestError::ReqwestError(err)) if worth_resuming(&err) => {
                    if !self.freezes.missed() {
                        return false;
                    }
                    tokio::time::sleep(resume_delay(self.freezes.misses())).await;
                }
                Err(_) => return false,
            }
        }
    }

    fn range_request(&self) -> Option<HttpRequest> {
        let original = self.request.as_ref()?;
        let mut request = original.request.try_clone()?;
        let range = match self.freezes.piece() {
            Some(piece) => format!("bytes={}-{}", self.got, self.got + piece - 1),
            None => format!("bytes={}-", self.got),
        };
        request.headers_mut().insert(RANGE, range.parse().ok()?);
        Some(HttpRequest {
            request,
            options: original.options.clone().fresh_connection(true),
        })
    }

    fn continues(&self, response: &Response) -> Option<u64> {
        let (first, total) = served_range(response)?;
        let same_file = match (&self.etag, etag(response)) {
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
