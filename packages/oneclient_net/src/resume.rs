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
const MIN_PIECE: u64 = 4 * 1024;
const MAX_PIECE: u64 = 1024 * 1024;
const MAX_MISSES: u32 = 3;

/// Some networks freeze every connection after the first few KB. Asking for no
/// more than a frozen connection delivered lets the next ones finish instead of
/// each waiting out a stall
pub(crate) fn piece_after_stall(current: Option<u64>, delivered: u64) -> Option<u64> {
    if (MIN_PIECE..MAX_PIECE).contains(&delivered) {
        Some(current.map_or(delivered, |piece| piece.min(delivered)))
    } else {
        current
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
    piece: Option<u64>,
    misses: u32,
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
        piece: None,
        misses: 0,
    };
    try_unfold(body, |mut body| async move {
        Ok(body.next().await?.map(|chunk| (chunk, body)))
    })
}

impl ResumableBody {
    async fn next(&mut self) -> Result<Option<Bytes>, RequestError> {
        loop {
            let item = if self.request.is_some() {
                match tokio::time::timeout(STALL_TIMEOUT, self.stream.next()).await {
                    Ok(item) => item,
                    Err(_stalled) => {
                        if !self.resume().await {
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
                    if !self.resume().await {
                        return Err(err.into());
                    }
                }
                None => {
                    let Some(total) = self.total.filter(|total| *total != self.got) else {
                        return Ok(None);
                    };
                    self.misses = 0;
                    if self.got > total || self.got == self.opened_at || !self.open().await {
                        return Err(RequestError::IncompleteBody {
                            source_desc: self.url.clone(),
                            expected: total,
                            actual: self.got,
                        });
                    }
                }
            }
        }
    }

    async fn resume(&mut self) -> bool {
        // The first connection may have been reused, with part of what the
        // network lets through already spent on earlier files
        if self.total.is_some() {
            let delivered = self.got - self.opened_at;
            self.piece = piece_after_stall(self.piece, delivered);
            if delivered >= MIN_PIECE {
                self.misses = 0;
            } else {
                self.misses += 1;
            }
        }
        self.open().await
    }

    /// Leaves the current stream in place unless the server continues the same
    /// file where it stopped
    async fn open(&mut self) -> bool {
        while self.misses <= MAX_MISSES {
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
                    self.misses += 1;
                    tokio::time::sleep(resume_delay(self.misses)).await;
                }
                Err(_) => return false,
            }
        }
        false
    }

    fn range_request(&self) -> Option<HttpRequest> {
        let original = self.request.as_ref()?;
        let mut request = original.request.try_clone()?;
        let range = match self.piece {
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
