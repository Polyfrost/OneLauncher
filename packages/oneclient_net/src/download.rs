use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use oneclient_events::{EventBus, GroupedProgressChild, TaskPhase};
use polyio::{Checksum, ChecksumStream, normalize_hash};
use reqwest::Method;
use reqwest::header::{ACCEPT_RANGES, HeaderMap, RANGE};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

use crate::error::RequestError;
use crate::request::{HttpRequest, RequestOptions};
use crate::response::{ResponseNotifyOptions, ResponseOptions, with_progress};
use crate::resume::{
    FreezeTracker, HEADER_TIMEOUT, MIN_PIECE, STALL_TIMEOUT, full_length, resumable_body,
    resume_delay, send_first, served_range, worth_resuming,
};
use crate::service::RequestClient;

/// [`RequestClient::send`] only retries failures before the response headers
/// land this covers failures mid-body which would otherwise silently leave an
/// install incomplete
const MAX_DOWNLOAD_ATTEMPTS: u32 = 3;

const DOWNLOAD_TIMEOUT: Duration = Duration::from_hours(1);

const SINGLE_STREAM_TIMEOUT: Duration = if cfg!(test) {
    Duration::from_secs(3)
} else {
    Duration::from_mins(10)
};

const RANGED_MIN_SIZE: u64 = 16 * 1024 * 1024;
const RANGED_PARTS: u64 = 4;
const RANGED_PROGRESS_INTERVAL: Duration = Duration::from_millis(200);

const RESUMABLE_MIN_SIZE: u64 = 1024 * 1024;

const SLOW_WINDOW: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(10)
};
const SLOW_FLOOR_BYTES_PER_SEC: u64 = 64 * 1024;
const MAX_SLOW_RECONNECTS: u32 = 3;
const MAX_PART_RESUMES: u32 = 5;
const RESUME_PROGRESS_BYTES: u64 = 1024 * 1024;

fn file_request(
    url: &str,
    headers: &HeaderMap,
    range: Option<(u64, u64)>,
) -> Result<HttpRequest, RequestError> {
    let mut request = reqwest::Request::new(Method::GET, url.parse()?);
    request.headers_mut().extend(headers.clone());
    if let Some((start, end)) = range {
        request
            .headers_mut()
            .insert(RANGE, format!("bytes={start}-{}", end - 1).parse()?);
    }
    *request.timeout_mut() = Some(DOWNLOAD_TIMEOUT);
    Ok(HttpRequest {
        request,
        options: RequestOptions::default().own_connection(true),
    })
}

/// Only errors meaning the bytes arrived wrong are retried a 404 bad URL or
/// full disk fails identically every time
fn worth_retrying(err: &RequestError) -> bool {
    matches!(
        err,
        RequestError::ReqwestError(_)
            | RequestError::HeadersStalled { .. }
            | RequestError::HashMismatch { .. }
            | RequestError::IncompleteBody { .. }
    )
}

fn retry_delay(attempt: u32) -> std::time::Duration {
    std::time::Duration::from_millis(300 * u64::from(attempt))
}

/// Returns `false` when the file is missing or unreadable
pub async fn matches_on_disk(path: &Path, expected_sha1: &str) -> bool {
    if !path.is_file() {
        return false;
    }

    match polyio::sha1_file(path).await {
        Ok(actual) => normalize_hash(&actual) == normalize_hash(expected_sha1),
        Err(err) => {
            tracing::debug!("could not hash {}: {err}", path.display());
            false
        }
    }
}

/// `dest` is only created once the hash matches so a failed attempt leaves
/// nothing behind for a later `exists()` check to trip over
pub async fn download_verified(
    client: &RequestClient,
    events: &EventBus,
    url: &str,
    dest: &Path,
    expected: Option<&Checksum>,
    expected_size: u64,
    notify: Option<ResponseNotifyOptions>,
) -> Result<(), RequestError> {
    download_verified_with_headers(
        client,
        events,
        url,
        &HeaderMap::new(),
        dest,
        expected,
        expected_size,
        notify,
    )
    .await
}

/// [`download_verified`] with extra headers sent on every request for the file
#[allow(clippy::too_many_arguments)]
#[tracing::instrument(level = "debug", skip(client, events, headers, notify), fields(%url))]
pub async fn download_verified_with_headers(
    client: &RequestClient,
    events: &EventBus,
    url: &str,
    headers: &HeaderMap,
    dest: &Path,
    expected: Option<&Checksum>,
    expected_size: u64,
    notify: Option<ResponseNotifyOptions>,
) -> Result<(), RequestError> {
    // Callers fanning out over thousands of files pre-create the tree so this
    // stat avoids a blocking-pool round trip per file
    if let Some(parent) = dest.parent()
        && !parent.is_dir()
    {
        polyio::create_dir_all(parent).await?;
    }

    // Needs a fixed id up front or each retry opens a new UI entry
    let notify = notify.map(ResponseNotifyOptions::pinned);

    let mut attempt = 1;
    loop {
        match Box::pin(download_attempt(
            client,
            events,
            url,
            headers,
            dest,
            expected,
            expected_size,
            notify.as_ref(),
            attempt < MAX_DOWNLOAD_ATTEMPTS,
        ))
        .await
        {
            Ok(()) => break,
            Err(err) if attempt < MAX_DOWNLOAD_ATTEMPTS && worth_retrying(&err) => {
                tracing::warn!(
                    attempt,
                    %url,
                    "download failed, retrying: {err}"
                );
                tokio::time::sleep(retry_delay(attempt)).await;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }

    Ok(())
}

/// The progress child is shared across attempts and reports absolute byte
/// counts so a restarted attempt rewinds its bar rather than double-counting
#[allow(clippy::too_many_arguments)]
async fn download_attempt(
    client: &RequestClient,
    events: &EventBus,
    url: &str,
    headers: &HeaderMap,
    dest: &Path,
    expected: Option<&Checksum>,
    expected_size: u64,
    notify: Option<&ResponseNotifyOptions>,
    allow_ranged: bool,
) -> Result<(), RequestError> {
    let child = notify.and_then(ResponseNotifyOptions::child);
    if let Some(child) = child {
        child.set_phase(TaskPhase::Downloading);
    }

    let started = Instant::now();
    let request = file_request(url, headers, None)?;
    let response = if allow_ranged {
        send_first(client, request, expected.is_some()).await?
    } else {
        client.send(request).await?
    };
    let version = response.version();
    let remote = response.remote_addr();

    // Without this an error body is written to disk under the requested file's name
    let status = response.status();
    if !status.is_success() {
        let bytes = response.bytes().await.unwrap_or_default();
        return Err(RequestError::HttpStatus {
            status: status.as_u16(),
            url: url.to_string(),
            snippet: crate::error::body_snippet(&bytes),
        });
    }

    if allow_ranged
        && let Some(expected) = expected
        && let Some(length) = full_length(&response)
        && length >= RESUMABLE_MIN_SIZE
        && (expected_size == 0 || expected_size == length)
        && (served_range(&response).is_some()
            || response
                .headers()
                .get(ACCEPT_RANGES)
                .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"bytes")))
    {
        return download_ranged(
            client, events, url, headers, dest, expected, length, response, notify,
        )
        .await;
    }

    // Prefer the manifest size Content-Length is absent for compressed or chunked bodies
    let declared = if expected_size > 0 {
        Some(expected_size)
    } else {
        full_length(&response)
    };
    let total = declared.unwrap_or(0).max(1);

    let options = ResponseOptions {
        notify: notify.cloned(),
    };
    let resume = if allow_ranged {
        Some(file_request(url, headers, None)?)
    } else {
        None
    };
    let length = full_length(&response).unwrap_or(0).max(1);
    let stream = with_progress(
        resumable_body(client, resume, response, expected.is_some()),
        length,
        options,
        events,
    );

    let tmp = polyio::temp_sibling(dest);
    let mut hasher = expected.map(|expected| ChecksumStream::new(expected.algorithm));
    let mut received = 0u64;
    // Waiting for the headers has limits of its own
    let deadline = Instant::now() + SINGLE_STREAM_TIMEOUT;
    {
        let stream = futures_lite::StreamExt::map(stream, |item| {
            if let Ok(chunk) = &item {
                if Instant::now() >= deadline {
                    return Err(RequestError::IncompleteBody {
                        source_desc: format!("{url} (timed out)"),
                        expected: declared.unwrap_or(0),
                        actual: received,
                    });
                }
                received += chunk.len() as u64;
                if let Some(hasher) = hasher.as_mut() {
                    hasher.update(chunk);
                }
            }
            item
        });
        let stream = std::pin::pin!(stream);
        // Writes to a scratch sibling and renames so `dest` is never truncated
        let written = polyio::write_stream(&tmp, stream, Some(total)).await;
        let secs = started.elapsed().as_secs_f64();
        tracing::debug!(
            bytes = received,
            secs,
            kib_per_sec = (received as f64 / 1024.0 / secs.max(0.001)) as u64,
            ?version,
            ?remote,
            ok = written.is_ok(),
            "download body ended"
        );
        written?;
    }

    if let (Some(expected), Some(hasher)) = (expected, hasher) {
        if let Some(child) = child {
            child.set_phase(TaskPhase::Verifying);
        }

        let actual = hasher.finish();
        if !expected.matches(&actual) {
            let _ = polyio::remove_file(&tmp).await;
            return Err(RequestError::HashMismatch {
                source_desc: dest.display().to_string(),
                expected: format!("{} {}", expected.algorithm.name(), expected.hex),
                actual,
            });
        }
    } else if let Some(declared) = declared
        && received != declared
    {
        // With no hash the byte count is the only evidence the transfer finished
        let _ = polyio::remove_file(&tmp).await;
        return Err(RequestError::IncompleteBody {
            source_desc: dest.display().to_string(),
            expected: declared,
            actual: received,
        });
    }

    if let Err(err) = polyio::rename(&tmp, dest).await {
        let _ = polyio::remove_file(&tmp).await;
        return Err(err.into());
    }

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_ranged(
    client: &RequestClient,
    events: &EventBus,
    url: &str,
    headers: &HeaderMap,
    dest: &Path,
    expected: &Checksum,
    length: u64,
    probe: reqwest::Response,
    notify: Option<&ResponseNotifyOptions>,
) -> Result<(), RequestError> {
    let started = Instant::now();
    let tmp = polyio::temp_sibling(dest);
    let mut scratch = Scratch {
        path: Some(&tmp),
        dropped: Arc::default(),
    };
    let parts = if length >= RANGED_MIN_SIZE {
        RANGED_PARTS
    } else {
        1
    };
    let mut probe = Some(probe);
    let received = AtomicU64::new(0);

    let result = async {
        let dropped = scratch.dropped.clone();
        let path = tmp.clone();
        tokio::task::spawn_blocking(move || create_scratch(&path, length, &dropped))
            .await
            .map_err(std::io::Error::other)
            .flatten()
            .map_err(polyio::IOError::from)?;

        let part = length.div_ceil(parts);
        let parts = (0..parts)
            .map(|i| (i * part, ((i + 1) * part).min(length)))
            .filter(|(start, end)| start < end)
            .map(|(start, end)| {
                let first = if start == 0 { probe.take() } else { None };
                download_part(
                    client, events, url, headers, &tmp, start, end, length, &received, first,
                    notify,
                )
            });
        futures_util::future::try_join_all(parts).await?;

        if let Some(child) = notify.and_then(ResponseNotifyOptions::child) {
            child.set_phase(TaskPhase::Verifying);
        }
        let actual = checksum_file(&tmp, expected).await?;
        if !expected.matches(&actual) {
            return Err(RequestError::HashMismatch {
                source_desc: dest.display().to_string(),
                expected: format!("{} {}", expected.algorithm.name(), expected.hex),
                actual,
            });
        }

        polyio::rename(&tmp, dest).await?;
        scratch.path = None;
        Ok(())
    }
    .await;

    let bytes = received.load(Ordering::Relaxed);
    let secs = started.elapsed().as_secs_f64();
    tracing::debug!(
        bytes,
        secs,
        kib_per_sec = (bytes as f64 / 1024.0 / secs.max(0.001)) as u64,
        parts,
        ok = result.is_ok(),
        "ranged download ended"
    );

    result
}

struct Scratch<'a> {
    path: Option<&'a Path>,
    dropped: Arc<AtomicBool>,
}

fn create_scratch(path: &Path, length: u64, dropped: &AtomicBool) -> std::io::Result<()> {
    let created = std::fs::File::create(path).and_then(|file| file.set_len(length));
    if dropped.load(Ordering::SeqCst) {
        let _ = std::fs::remove_file(path);
    }
    created
}

impl Drop for Scratch<'_> {
    fn drop(&mut self) {
        if let Some(path) = self.path {
            self.dropped.store(true, Ordering::SeqCst);
            let _ = std::fs::remove_file(path);
        }
    }
}

fn serves_range(response: &reqwest::Response, start: u64, length: u64) -> bool {
    served_range(response) == Some((start, length))
}

#[allow(clippy::too_many_arguments)]
async fn download_part(
    client: &RequestClient,
    events: &EventBus,
    url: &str,
    headers: &HeaderMap,
    tmp: &Path,
    start: u64,
    end: u64,
    length: u64,
    received: &AtomicU64,
    first: Option<reqwest::Response>,
    notify: Option<&ResponseNotifyOptions>,
) -> Result<(), RequestError> {
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .open(tmp)
        .await
        .map_err(polyio::IOError::from)?;
    file.seek(std::io::SeekFrom::Start(start))
        .await
        .map_err(polyio::IOError::from)?;
    let mut writer = tokio::io::BufWriter::with_capacity(256 * 1024, file);

    let wanted = end - start;
    let mut got = 0u64;
    let mut first = first;
    let mut reconnects = 0u32;
    let mut drops = 0u32;
    let mut freezes = FreezeTracker::for_url(client, &url.parse()?);
    let mut froze_before = false;
    let mut last_report = Instant::now();
    while got < wanted {
        let until = freezes
            .piece()
            .map_or(wanted, |piece| wanted.min(got + piece));
        let response = match first.take() {
            // A small first piece from `send_first` means the whole part froze
            Some(response)
                if freezes.piece().is_none()
                    && response
                        .content_length()
                        .is_some_and(|served| served < wanted) =>
            {
                froze_before = true;
                freezes.froze(0);
                response
            }
            Some(response) => response,
            None => {
                let mut request = file_request(url, headers, Some((start + got, start + until)))?;
                let freezing = froze_before || freezes.piece().is_some();
                request.options.fresh_connection = reconnects > 0 || drops > 0 || freezing;
                if freezing && !freezes.exhausted() {
                    request.options.header_timeout = Some(HEADER_TIMEOUT);
                }
                let response = match client.send(request).await {
                    Ok(response) => response,
                    Err(err @ RequestError::HeadersStalled { .. }) => {
                        froze_before = true;
                        if !freezes.froze(0) {
                            return Err(err);
                        }
                        tracing::debug!(%url, start, end, got, piece = ?freezes.piece(), "range headers stalled, asking for less");
                        continue;
                    }
                    Err(RequestError::ReqwestError(err))
                        if drops < MAX_PART_RESUMES && worth_resuming(&err) =>
                    {
                        drops += 1;
                        tracing::debug!(%url, start, end, got, drops, "range request failed, retrying: {err}");
                        tokio::time::sleep(resume_delay(drops)).await;
                        continue;
                    }
                    Err(err) => return Err(err),
                };
                if !serves_range(&response, start + got, length) {
                    return Err(RequestError::IncompleteBody {
                        source_desc: format!(
                            "{url} (range {}-{end} got {})",
                            start + got,
                            response.status()
                        ),
                        expected: wanted,
                        actual: got,
                    });
                }
                response
            }
        };

        let until = response
            .content_length()
            .map_or(until, |served| until.min(got + served));
        let mut stream = response.bytes_stream();
        let mut window_start = Instant::now();
        let mut window_bytes = 0u64;
        let mut last_byte = Instant::now();
        let mut slow = false;
        let mut frozen = false;
        let mut dropped = None;
        let connected_at = got;
        while got < until {
            let window_end = window_start + SLOW_WINDOW;
            let wake = if freezes.exhausted() {
                window_end
            } else {
                window_end.min(last_byte + STALL_TIMEOUT)
            };
            let next =
                tokio::time::timeout_at(tokio::time::Instant::from_std(wake), stream.next()).await;
            match next {
                Ok(None) => break,
                Ok(Some(Err(err))) => {
                    dropped = Some(err);
                    break;
                }
                Ok(Some(Ok(chunk))) => {
                    if freezes.exhausted() && last_byte.elapsed() >= STALL_TIMEOUT {
                        freezes.thawed();
                    }
                    let take = chunk.len().min((until - got) as usize);
                    writer
                        .write_all(&chunk[..take])
                        .await
                        .map_err(polyio::IOError::from)?;
                    got += take as u64;
                    window_bytes += take as u64;
                    last_byte = Instant::now();
                    let total = received.fetch_add(take as u64, Ordering::Relaxed) + take as u64;
                    if let Some(notify) = notify
                        && last_report.elapsed() >= RANGED_PROGRESS_INTERVAL
                    {
                        last_report = Instant::now();
                        notify.report(events, total, length);
                    }
                }
                Err(_window_elapsed) => {}
            }
            if got < until && !freezes.exhausted() && last_byte.elapsed() >= STALL_TIMEOUT {
                frozen = true;
                break;
            }
            if Instant::now() >= window_end {
                let floor = SLOW_FLOOR_BYTES_PER_SEC * SLOW_WINDOW.as_millis() as u64 / 1000;
                if window_bytes < floor && reconnects < MAX_SLOW_RECONNECTS && !freezes.exhausted()
                {
                    slow = true;
                    break;
                }
                window_start = Instant::now();
                window_bytes = 0;
            }
        }

        if got >= until {
            if until < wanted {
                freezes.finished_piece();
            }
            drops = 0;
            continue;
        }
        if frozen {
            froze_before = true;
            freezes.froze(got - connected_at);
            tracing::debug!(%url, start, end, got, piece = ?freezes.piece(), "connection froze, resuming on a new one");
            continue;
        }
        if !slow {
            if got - connected_at >= RESUME_PROGRESS_BYTES {
                drops = 0;
            }
            let starved =
                freezes.exhausted() && freezes.misses() > 0 && got - connected_at < MIN_PIECE;
            if drops >= MAX_PART_RESUMES || starved {
                return Err(match dropped {
                    Some(err) => err.into(),
                    None => RequestError::IncompleteBody {
                        source_desc: format!("{url} (range {start}-{end})"),
                        expected: wanted,
                        actual: got,
                    },
                });
            }
            drops += 1;
            tracing::debug!(%url, start, end, got, drops, ?dropped, "connection dropped, resuming on a new one");
            tokio::time::sleep(resume_delay(drops)).await;
            continue;
        }
        reconnects += 1;
        tracing::debug!(
            %url,
            start,
            end,
            got,
            reconnects,
            "connection under the speed floor, resuming on a new one"
        );
    }
    writer.flush().await.map_err(polyio::IOError::from)?;

    if let Some(notify) = notify {
        notify.report(events, received.load(Ordering::Relaxed), length);
    }
    Ok(())
}

async fn checksum_file(path: &Path, expected: &Checksum) -> Result<String, RequestError> {
    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(polyio::IOError::from)?;
    let mut hasher = ChecksumStream::new(expected.algorithm);
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buf).await.map_err(polyio::IOError::from)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hasher.finish())
}

#[tracing::instrument(level = "debug", skip(client, events, progress), fields(%url))]
pub async fn fetch_verified(
    client: &RequestClient,
    events: &EventBus,
    url: &str,
    expected_sha1: &str,
    progress: Option<GroupedProgressChild>,
) -> Result<Vec<u8>, RequestError> {
    let mut attempt = 1;
    let bytes = loop {
        match Box::pin(fetch_attempt(
            client,
            events,
            url,
            expected_sha1,
            progress.as_ref(),
            attempt < MAX_DOWNLOAD_ATTEMPTS,
        ))
        .await
        {
            Ok(bytes) => break bytes,
            Err(err) if attempt < MAX_DOWNLOAD_ATTEMPTS && worth_retrying(&err) => {
                tracing::warn!(attempt, %url, "fetch failed, retrying: {err}");
                tokio::time::sleep(retry_delay(attempt)).await;
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    };

    if let Some(child) = progress {
        child.finish();
    }

    Ok(bytes)
}

async fn fetch_attempt(
    client: &RequestClient,
    events: &EventBus,
    url: &str,
    expected_sha1: &str,
    progress: Option<&GroupedProgressChild>,
    allow_resume: bool,
) -> Result<Vec<u8>, RequestError> {
    if let Some(child) = progress {
        child.set_phase(TaskPhase::Downloading);
    }

    let request = reqwest::Request::new(Method::GET, url.parse()?);
    let resume = allow_resume
        .then(|| request.try_clone())
        .flatten()
        .map(HttpRequest::from);
    let response = match resume {
        Some(_) => send_first(client, request.into(), true).await?,
        None => client.send(request).await?,
    };

    let status = response.status();
    if !status.is_success() {
        let bytes = response.bytes().await.unwrap_or_default();
        return Err(RequestError::HttpStatus {
            status: status.as_u16(),
            url: url.to_string(),
            snippet: crate::error::body_snippet(&bytes),
        });
    }

    let options = ResponseOptions {
        notify: progress.cloned().map(ResponseNotifyOptions::grouped),
    };
    let length = full_length(&response).unwrap_or(0).max(1);
    let stream = with_progress(
        resumable_body(client, resume, response, true),
        length,
        options,
        events,
    );

    let mut stream = std::pin::pin!(stream);
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        bytes.extend_from_slice(&chunk?);
    }

    if let Some(child) = progress {
        child.set_phase(TaskPhase::Verifying);
    }

    let actual = polyio::sha1_bytes(&bytes);
    if normalize_hash(&actual) != normalize_hash(expected_sha1) {
        return Err(RequestError::HashMismatch {
            source_desc: url.to_string(),
            expected: expected_sha1.to_string(),
            actual,
        });
    }

    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    use oneclient_events::{
        Event, GroupedProgressEvent, GroupedProgressSession, ProgressEvent, TaskCategory,
    };
    use tokio::io::{AsyncBufReadExt, BufReader};

    use super::*;

    type RangeLabel = (&'static str, fn(usize, usize, usize) -> String);

    async fn serve(
        body: Arc<Vec<u8>>,
        ranged_hits: Arc<AtomicUsize>,
        stall_probe: bool,
        pause: Option<Duration>,
    ) -> String {
        serve_labelled(
            body,
            ranged_hits,
            Arc::default(),
            stall_probe,
            pause,
            |a, b, length| format!("bytes {a}-{b}/{length}"),
        )
        .await
    }

    async fn serve_labelled(
        body: Arc<Vec<u8>>,
        ranged_hits: Arc<AtomicUsize>,
        probes: Arc<AtomicUsize>,
        stall_probe: bool,
        pause: Option<Duration>,
        label: fn(usize, usize, usize) -> String,
    ) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let body = body.clone();
                let ranged_hits = ranged_hits.clone();
                let probes = probes.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(socket);
                    let mut range = None;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap() == 0 {
                            return;
                        }
                        let line = line.trim_end();
                        if line.is_empty() {
                            break;
                        }
                        if let Some(spec) = line.to_ascii_lowercase().strip_prefix("range: bytes=")
                        {
                            let (a, b) = spec.split_once('-').unwrap();
                            range =
                                Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                        }
                    }
                    let (status, slice, content_range) = match range {
                        Some((a, b)) => {
                            ranged_hits.fetch_add(1, Ordering::Relaxed);
                            (
                                "206 Partial Content",
                                &body[a..=b],
                                format!("Content-Range: {}\r\n", label(a, b, body.len())),
                            )
                        }
                        None => {
                            probes.fetch_add(1, Ordering::Relaxed);
                            ("200 OK", &body[..], String::new())
                        }
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{content_range}Accept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        slice.len()
                    );
                    let mut socket = reader.into_inner();
                    let _ = socket.write_all(head.as_bytes()).await;
                    if stall_probe && range.is_none() {
                        let _ = socket.write_all(&slice[..2 * MIN_PIECE as usize]).await;
                        tokio::time::sleep(Duration::from_secs(3600)).await;
                        return;
                    }
                    if let Some(pause) = pause {
                        let _ = socket.write_all(&slice[..1000]).await;
                        tokio::time::sleep(pause).await;
                        let _ = socket.write_all(&slice[1000..]).await;
                        return;
                    }
                    let _ = socket.write_all(slice).await;
                });
            }
        });
        format!("http://{addr}/big.jar")
    }

    #[tokio::test]
    async fn a_download_leaves_finishing_its_progress_to_the_caller() {
        let body = Arc::new(b"small file".to_vec());
        let url = serve(body.clone(), Arc::new(AtomicUsize::new(0)), false, None).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let session = GroupedProgressSession::start(&events, "test");
        let child = session.child("small.jar", 1, TaskCategory::Packages);
        let dest = std::env::temp_dir().join(format!("oneclient-owned-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        let result = download_verified(
            &client,
            &events,
            &url,
            &dest,
            Some(&expected),
            0,
            Some(ResponseNotifyOptions::grouped(child.clone())),
        )
        .await;
        let _ = tokio::fs::remove_file(&dest).await;
        result.unwrap();

        while let Ok(event) = rx.try_recv() {
            assert!(
                !matches!(
                    event,
                    Event::Progress(ProgressEvent::Grouped(
                        GroupedProgressEvent::FinishChild { .. }
                    ))
                ),
                "the caller still holds the child"
            );
        }
    }

    #[tokio::test]
    async fn large_files_download_in_ranges_and_verify() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RANGED_MIN_SIZE as usize + 12345)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let ranged_hits = Arc::new(AtomicUsize::new(0));
        let url = serve(body.clone(), ranged_hits.clone(), false, None).await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dest =
            std::env::temp_dir().join(format!("oneclient-ranged-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        download_verified(&client, &events, &url, &dest, Some(&expected), 0, None)
            .await
            .unwrap();

        let written = tokio::fs::read(&dest).await.unwrap();
        let _ = tokio::fs::remove_file(&dest).await;
        assert!(written == *body, "reassembled file differs from the source");
        assert_eq!(
            ranged_hits.load(Ordering::Relaxed),
            RANGED_PARTS as usize - 1
        );
    }

    #[tokio::test]
    async fn ranged_progress_counts_every_part() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RANGED_MIN_SIZE as usize + 12345)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let ranged_hits = Arc::new(AtomicUsize::new(0));
        let pause = RANGED_PROGRESS_INTERVAL + Duration::from_millis(50);
        let url = serve(body.clone(), ranged_hits.clone(), false, Some(pause)).await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dest = std::env::temp_dir().join(format!(
            "oneclient-ranged-progress-{}.jar",
            std::process::id()
        ));
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        let result = download_verified(
            &client,
            &events,
            &url,
            &dest,
            Some(&expected),
            0,
            Some(ResponseNotifyOptions::standalone("big.jar").pinned()),
        )
        .await;
        let _ = tokio::fs::remove_file(&dest).await;
        result.unwrap();

        let mut reported = Vec::new();
        while let Ok(event) = rx.try_recv() {
            if let Event::Progress(ProgressEvent::Update { current, total, .. }) = event {
                assert_eq!(total, body.len() as u64);
                reported.push(current);
            }
        }
        assert!(ranged_hits.load(Ordering::Relaxed) >= RANGED_PARTS as usize - 1);
        assert!(
            reported
                .iter()
                .any(|&current| current > 0 && current < body.len() as u64),
            "no intermediate progress in {reported:?}"
        );
        assert_eq!(reported.last(), Some(&(body.len() as u64)));
    }

    #[tokio::test]
    async fn a_trickling_connection_is_resumed_on_a_new_one() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RESUMABLE_MIN_SIZE as usize * 2)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let ranged_hits = Arc::new(AtomicUsize::new(0));
        let url = serve(body.clone(), ranged_hits.clone(), true, None).await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dest =
            std::env::temp_dir().join(format!("oneclient-trickle-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        let started = Instant::now();
        let download = download_verified(&client, &events, &url, &dest, Some(&expected), 0, None);
        let finished = tokio::time::timeout(Duration::from_secs(10), download).await;

        let written = tokio::fs::read(&dest).await;
        let _ = tokio::fs::remove_file(&dest).await;
        finished
            .expect("stalled connection was never replaced")
            .unwrap();
        assert!(
            written.unwrap() == *body,
            "resumed file differs from the source"
        );
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "took {:?}",
            started.elapsed()
        );
        assert_eq!(ranged_hits.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_link_slow_on_every_connection_stops_reconnecting() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RESUMABLE_MIN_SIZE as usize * 2)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let ranged_hits = Arc::new(AtomicUsize::new(0));
        let url = serve(
            body.clone(),
            ranged_hits.clone(),
            false,
            Some(SLOW_WINDOW * 2 + Duration::from_millis(100)),
        )
        .await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dest =
            std::env::temp_dir().join(format!("oneclient-slow-link-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        let download = download_verified(&client, &events, &url, &dest, Some(&expected), 0, None);
        let finished = tokio::time::timeout(Duration::from_secs(10), download).await;

        let written = tokio::fs::read(&dest).await;
        let _ = tokio::fs::remove_file(&dest).await;
        finished.expect("kept reconnecting").unwrap();
        assert!(written.unwrap() == *body);
        // A probe and three replacements, then the one waited out shows the
        // stalls are pauses and the rest comes in one request
        assert_eq!(ranged_hits.load(Ordering::Relaxed), 5);
    }

    #[tokio::test]
    async fn a_ranged_body_that_fails_verification_is_not_published() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RESUMABLE_MIN_SIZE as usize * 2)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let url = serve(body, Arc::new(AtomicUsize::new(0)), false, None).await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dest =
            std::env::temp_dir().join(format!("oneclient-corrupt-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(b"another file"));

        let err = download_verified(&client, &events, &url, &dest, Some(&expected), 0, None)
            .await
            .unwrap_err();

        assert!(matches!(err, RequestError::HashMismatch { .. }), "{err}");
        assert!(
            !dest.exists(),
            "a file that failed verification was published"
        );
    }

    #[tokio::test]
    async fn a_cancelled_ranged_download_leaves_no_scratch_file() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RESUMABLE_MIN_SIZE as usize * 2)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let ranged_hits = Arc::new(AtomicUsize::new(0));
        let pause = Some(Duration::from_secs(3600));
        let url = serve(body.clone(), ranged_hits.clone(), true, pause).await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dir = std::env::temp_dir().join(format!("oneclient-cancel-{}", std::process::id()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let dest = dir.join("big.jar");
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        let download = download_verified(&client, &events, &url, &dest, Some(&expected), 0, None);
        tokio::select! {
            result = download => panic!("the download ended early: {result:?}"),
            () = async {
                while ranged_hits.load(Ordering::Relaxed) == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            } => {}
        }

        let mut entries = tokio::fs::read_dir(&dir).await.unwrap();
        let left = entries
            .next_entry()
            .await
            .unwrap()
            .map(|entry| entry.path());
        let _ = tokio::fs::remove_dir_all(&dir).await;
        assert_eq!(left, None);
    }

    #[test]
    fn a_download_dropped_while_its_scratch_is_created_leaves_no_file() {
        let dir = std::env::temp_dir().join(format!("oneclient-scratch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tmp = dir.join("big.jar.tmp");
        let scratch = Scratch {
            path: Some(&tmp),
            dropped: Arc::default(),
        };
        let dropped = scratch.dropped.clone();

        drop(scratch);
        let created = create_scratch(&tmp, 1024, &dropped);

        let left = tmp.exists();
        let _ = std::fs::remove_dir_all(&dir);
        created.unwrap();
        assert!(!left, "the scratch file outlived its download");
    }

    #[tokio::test]
    async fn a_single_stream_cannot_outlast_the_overall_limit() {
        let body = Arc::new(vec![7u8; 4000]);
        let url = serve(
            body.clone(),
            Arc::default(),
            false,
            Some(SINGLE_STREAM_TIMEOUT + Duration::from_millis(300)),
        )
        .await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dest =
            std::env::temp_dir().join(format!("oneclient-single-limit-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        let result = download_attempt(
            &client,
            &events,
            &url,
            &HeaderMap::new(),
            &dest,
            Some(&expected),
            0,
            None,
            true,
        )
        .await;

        let written = dest.exists();
        let _ = tokio::fs::remove_file(&dest).await;
        assert!(
            matches!(result, Err(RequestError::IncompleteBody { .. })),
            "{result:?}"
        );
        assert!(!written);
    }

    async fn serve_dropping_first_probe(
        body: Arc<Vec<u8>>,
        probes: Arc<AtomicUsize>,
        range_cap: usize,
    ) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let body = body.clone();
                let probes = probes.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(socket);
                    let mut range = None;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let line = line.trim_end();
                        if line.is_empty() {
                            break;
                        }
                        if let Some(spec) = line.to_ascii_lowercase().strip_prefix("range: bytes=")
                        {
                            let (a, b) = spec.split_once('-').unwrap();
                            range =
                                Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                        }
                    }
                    let mut socket = reader.into_inner();
                    match range {
                        Some((a, b)) => {
                            let head = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                                b + 1 - a,
                                body.len()
                            );
                            let _ = socket.write_all(head.as_bytes()).await;
                            let _ = socket.write_all(&body[a..=b.min(a + range_cap - 1)]).await;
                        }
                        None => {
                            probes.fetch_add(1, Ordering::Relaxed);
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = socket.write_all(head.as_bytes()).await;
                            let _ = socket.write_all(&body[..body.len() / 2]).await;
                        }
                    }
                });
            }
        });
        format!("http://{addr}/big.jar")
    }

    /// Cuts the body off halfway on the first `drops` connections
    async fn serve_cutting_off_first(body: Arc<Vec<u8>>, drops: usize) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = Arc::new(AtomicUsize::new(0));
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let body = body.clone();
                let cut = served.fetch_add(1, Ordering::Relaxed) < drops;
                tokio::spawn(async move {
                    let mut reader = BufReader::new(socket);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        if line.trim_end().is_empty() {
                            break;
                        }
                    }
                    let mut socket = reader.into_inner();
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = socket.write_all(head.as_bytes()).await;
                    let end = if cut { body.len() / 2 } else { body.len() };
                    let _ = socket.write_all(&body[..end]).await;
                });
            }
        });
        format!("http://{addr}/meta.json")
    }

    fn test_events() -> EventBus {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        EventBus::new(tx)
    }

    #[tokio::test]
    async fn a_json_body_cut_off_mid_read_is_fetched_again() {
        let body = Arc::new(br#"{"id":"26.3","assets":"30"}"#.to_vec());
        let url = serve_cutting_off_first(body, 2).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

        let value: serde_json::Value = client
            .send_as(reqwest::Request::new(Method::GET, url.parse().unwrap()))
            .await
            .unwrap();

        assert_eq!(value["id"], "26.3");
    }

    #[tokio::test]
    async fn a_cut_off_post_body_is_not_sent_again() {
        let url = serve_cutting_off_first(Arc::new(br#"{"ok":true}"#.to_vec()), 1).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

        let result = client
            .send_as::<serde_json::Value>(reqwest::Request::new(Method::POST, url.parse().unwrap()))
            .await;

        assert!(result.is_err());
    }

    #[tokio::test]
    async fn a_verified_fetch_cut_off_mid_read_is_fetched_again() {
        let body: Arc<Vec<u8>> = Arc::new((0..64 * 1024).map(|i| (i % 251) as u8).collect());
        let url = serve_cutting_off_first(body.clone(), 2).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

        let fetched = fetch_verified(
            &client,
            &test_events(),
            &url,
            &polyio::sha1_bytes(&body),
            None,
        )
        .await
        .unwrap();

        assert!(fetched == *body);
    }

    #[tokio::test]
    async fn a_dropped_connection_resumes_instead_of_restarting() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RESUMABLE_MIN_SIZE as usize * 2)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let probes = Arc::new(AtomicUsize::new(0));
        let url = serve_dropping_first_probe(body.clone(), probes.clone(), usize::MAX / 2).await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dest =
            std::env::temp_dir().join(format!("oneclient-dropped-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        let result =
            download_verified(&client, &events, &url, &dest, Some(&expected), 0, None).await;

        let written = tokio::fs::read(&dest).await;
        let _ = tokio::fs::remove_file(&dest).await;
        result.unwrap();
        assert!(written.unwrap() == *body);
        assert_eq!(probes.load(Ordering::Relaxed), 1, "the download restarted");
    }

    #[tokio::test]
    async fn a_connection_that_keeps_dropping_gives_up() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RESUMABLE_MIN_SIZE as usize * 2)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let url = serve_dropping_first_probe(body.clone(), Arc::new(AtomicUsize::new(0)), 1).await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dest =
            std::env::temp_dir().join(format!("oneclient-trickle-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        let result = tokio::time::timeout(
            Duration::from_secs(30),
            download_verified(&client, &events, &url, &dest, Some(&expected), 0, None),
        )
        .await
        .expect("a byte per connection must not keep the download alive forever");

        assert!(result.is_err());
        assert!(!dest.exists());
    }

    #[tokio::test]
    async fn a_refused_connection_is_worth_resuming() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);

        crate::install_crypto_provider();
        let err = reqwest::Client::new()
            .get(format!("http://{addr}/"))
            .send()
            .await
            .unwrap_err();

        assert!(worth_resuming(&err), "{err:?}");
    }

    async fn serve_ignoring_ranges(body: Arc<Vec<u8>>) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let body = body.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(socket);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        if line.trim_end().is_empty() {
                            break;
                        }
                    }
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let mut socket = reader.into_inner();
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(&body).await;
                });
            }
        });
        format!("http://{addr}/big.jar")
    }

    #[tokio::test]
    async fn a_server_that_mishandles_ranges_still_gets_the_file_in_one_piece() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RANGED_MIN_SIZE as usize + 12345)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let url = serve_ignoring_ranges(body.clone()).await;

        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let events = EventBus::new(tx);
        let dest =
            std::env::temp_dir().join(format!("oneclient-no-ranges-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        let result =
            download_verified(&client, &events, &url, &dest, Some(&expected), 0, None).await;

        let written = tokio::fs::read(&dest).await;
        let _ = tokio::fs::remove_file(&dest).await;
        result.unwrap();
        assert!(written.unwrap() == *body);
    }

    #[tokio::test]
    async fn a_mislabelled_range_is_not_trusted() {
        let body: Arc<Vec<u8>> = Arc::new(
            (0..RANGED_MIN_SIZE as usize + 12345)
                .map(|i| (i % 251) as u8)
                .collect(),
        );
        let labels: [RangeLabel; 2] = [
            ("start", |a, b, length| {
                format!("bytes {}-{b}/{length}", a + 1)
            }),
            ("total", |a, b, length| {
                format!("bytes {a}-{b}/{}", length + 1)
            }),
        ];
        for (name, label) in labels {
            let probes = Arc::new(AtomicUsize::new(0));
            let url = serve_labelled(
                body.clone(),
                Arc::default(),
                probes.clone(),
                false,
                None,
                label,
            )
            .await;

            let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
            let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
            let events = EventBus::new(tx);
            let dest = std::env::temp_dir().join(format!(
                "oneclient-mislabelled-{name}-{}.jar",
                std::process::id()
            ));
            let expected = Checksum::sha1(polyio::sha1_bytes(&body));

            let result =
                download_verified(&client, &events, &url, &dest, Some(&expected), 0, None).await;

            let written = tokio::fs::read(&dest).await;
            let _ = tokio::fs::remove_file(&dest).await;
            result.unwrap();
            assert!(written.unwrap() == *body, "{name}");
            assert_eq!(
                probes.load(Ordering::Relaxed),
                MAX_DOWNLOAD_ATTEMPTS as usize,
                "a part under a wrong {name} was used"
            );
        }
    }

    #[derive(Clone, Copy)]
    struct Frozen {
        /// Body bytes each connection lets through before going silent
        after: usize,
        /// How many connections freeze after `after`, the rest after `then`
        freezes: usize,
        then: usize,
        ignore_ranges: bool,
        range_etag: &'static str,
        thaw: Duration,
        head_delay: Duration,
        /// Where the first connection pauses for `thaw` and then carries on,
        /// in place of freezing
        pauses: &'static [usize],
        /// Connections close after `thaw` in place of carrying on
        closes: bool,
        range_head_delay: Duration,
    }

    impl Default for Frozen {
        fn default() -> Self {
            Self {
                after: 16 * 1024,
                freezes: usize::MAX,
                then: usize::MAX,
                ignore_ranges: false,
                range_etag: "\"v1\"",
                thaw: Duration::from_secs(3600),
                head_delay: Duration::ZERO,
                pauses: &[],
                closes: false,
                range_head_delay: Duration::ZERO,
            }
        }
    }

    #[derive(Default)]
    struct Hits {
        connections: AtomicUsize,
        whole: AtomicUsize,
        ranged: AtomicUsize,
        frozen: AtomicUsize,
    }

    async fn serve_freezing(body: Arc<Vec<u8>>, frozen: Frozen) -> (String, Arc<Hits>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(Hits::default());
        let counted = hits.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let body = body.clone();
                let hits = counted.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(socket);
                    let mut range = None;
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        let line = line.trim_end().to_ascii_lowercase();
                        if line.is_empty() {
                            break;
                        }
                        if let Some(spec) = line.strip_prefix("range: bytes=") {
                            let (a, b) = spec.split_once('-').unwrap();
                            let last = b
                                .parse()
                                .unwrap_or(usize::MAX)
                                .min(body.len().saturating_sub(1));
                            range = Some((a.parse::<usize>().unwrap(), last));
                        }
                    }
                    let hit = if range.is_some() {
                        &hits.ranged
                    } else {
                        &hits.whole
                    };
                    hit.fetch_add(1, Ordering::Relaxed);
                    let connection = hits.connections.fetch_add(1, Ordering::Relaxed);
                    let after = if connection < frozen.freezes {
                        frozen.after
                    } else {
                        frozen.then
                    };
                    let (head, slice) = match range.filter(|_| !frozen.ignore_ranges) {
                        Some(_) if body.is_empty() => {
                            ("416 Range Not Satisfiable".to_string(), &body[..])
                        }
                        Some((a, b)) => (
                            format!(
                                "206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}\r\nETag: {}",
                                body.len(),
                                frozen.range_etag
                            ),
                            &body[a..=b],
                        ),
                        None => ("200 OK\r\nETag: W/\"v1\"".to_string(), &body[..]),
                    };
                    let head = format!(
                        "HTTP/1.1 {head}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        slice.len()
                    );
                    let mut socket = reader.into_inner();
                    tokio::time::sleep(if range.is_some() {
                        frozen.range_head_delay
                    } else {
                        frozen.head_delay
                    })
                    .await;
                    let _ = socket.write_all(head.as_bytes()).await;
                    if connection == 0 && !frozen.pauses.is_empty() {
                        let mut sent = 0;
                        for &pause in frozen.pauses {
                            let _ = socket.write_all(&slice[sent..pause]).await;
                            sent = pause;
                            tokio::time::sleep(frozen.thaw).await;
                        }
                        let _ = socket.write_all(&slice[sent..]).await;
                        return;
                    }
                    let (sent, held) = slice.split_at(slice.len().min(after));
                    let _ = socket.write_all(sent).await;
                    if !held.is_empty() {
                        hits.frozen.fetch_add(1, Ordering::Relaxed);
                        tokio::time::sleep(frozen.thaw).await;
                        if frozen.closes {
                            return;
                        }
                        let _ = socket.write_all(held).await;
                    }
                });
            }
        });
        (format!("http://{addr}/file"), hits)
    }

    fn patterned(len: usize) -> Arc<Vec<u8>> {
        Arc::new((0..len).map(|i| (i % 251) as u8).collect())
    }

    async fn download_to_temp(name: &str, url: &str, body: &[u8]) -> Result<Vec<u8>, RequestError> {
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let dest =
            std::env::temp_dir().join(format!("oneclient-{name}-{}.jar", std::process::id()));
        let expected = Checksum::sha1(polyio::sha1_bytes(body));
        let result = tokio::time::timeout(
            Duration::from_secs(20),
            download_verified(
                &client,
                &test_events(),
                url,
                &dest,
                Some(&expected),
                0,
                None,
            ),
        )
        .await
        .expect("the download hung");
        let written = tokio::fs::read(&dest).await;
        let _ = tokio::fs::remove_file(&dest).await;
        result.map(|()| written.unwrap())
    }

    #[tokio::test]
    async fn files_download_when_every_connection_freezes_early() {
        // Past the first two, each frozen connection is a piece that grew
        // and fell back again
        for (name, len, freezes) in [
            ("frozen-small", 126 * 1024 + 7, 2),
            ("frozen-resumable", RESUMABLE_MIN_SIZE as usize + 12345, 4),
        ] {
            let body = patterned(len);
            let (url, hits) = serve_freezing(body.clone(), Frozen::default()).await;

            let written = download_to_temp(name, &url, &body).await.unwrap();

            assert!(written == *body, "{name}");
            assert_eq!(hits.whole.load(Ordering::Relaxed), 1, "{name} restarted");
            assert_eq!(
                hits.frozen.load(Ordering::Relaxed),
                freezes,
                "{name} kept asking for more than a connection delivers"
            );
        }
    }

    #[tokio::test]
    async fn a_part_whose_connections_stop_delivering_gives_up() {
        let body = patterned(RESUMABLE_MIN_SIZE as usize + 12345);
        let frozen = Frozen {
            freezes: 1,
            then: 0,
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(body.clone(), frozen).await;

        let result = download_to_temp("starved", &url, &body).await;

        assert!(result.is_err());
        // A probe and three replacements after the first freeze and one that
        // is waited out, then the remembered probe size, two replacements and
        // one waited out for the second attempt
        assert_eq!(hits.ranged.load(Ordering::Relaxed), 9);
    }

    #[tokio::test]
    async fn one_stall_does_not_shrink_the_rest_of_a_large_file() {
        let body = patterned(32 * 1024 * 1024);
        let frozen = Frozen {
            freezes: 1,
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(body.clone(), frozen).await;

        let written = download_to_temp("one-stall", &url, &body).await.unwrap();

        assert!(written == *body);
        assert_eq!(hits.whole.load(Ordering::Relaxed), 1);
        assert_eq!(hits.ranged.load(Ordering::Relaxed), RANGED_PARTS as usize);
    }

    #[tokio::test]
    async fn pieces_grow_back_once_the_network_recovers() {
        let body = patterned(12 * 1024 * 1024);
        let frozen = Frozen {
            freezes: 2,
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(body.clone(), frozen).await;

        let written = download_to_temp("recovered", &url, &body).await.unwrap();

        assert!(written == *body);
        assert_eq!(hits.frozen.load(Ordering::Relaxed), 2);
        let ranged = hits.ranged.load(Ordering::Relaxed);
        assert!(ranged < 64, "{ranged} range requests");
    }

    #[tokio::test]
    async fn fetches_finish_when_every_connection_freezes_early() {
        let text = "x".repeat(100 * 1024);
        let body = Arc::new(serde_json::to_vec(&text).unwrap());
        let (url, hits) = serve_freezing(body.clone(), Frozen::default()).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

        let json: String = client
            .send_as(reqwest::Request::new(Method::GET, url.parse().unwrap()))
            .await
            .unwrap();
        assert!(json == text);
        assert_eq!(hits.whole.load(Ordering::Relaxed), 1);

        let sha1 = polyio::sha1_bytes(&body);
        let fetched = fetch_verified(&client, &test_events(), &url, &sha1, None)
            .await
            .unwrap();
        assert!(fetched == *body);
        assert_eq!(
            hits.whole.load(Ordering::Relaxed),
            1,
            "the piece size learned for the host was not reused"
        );
    }

    #[tokio::test]
    async fn a_json_body_is_not_continued_from_a_changed_file() {
        let text = "x".repeat(100 * 1024);
        let body = Arc::new(serde_json::to_vec(&text).unwrap());
        for range_etag in ["\"v2\"", "W/\"v1\""] {
            let frozen = Frozen {
                range_etag,
                thaw: STALL_TIMEOUT * 3,
                ..Frozen::default()
            };
            let (url, hits) = serve_freezing(body.clone(), frozen).await;
            let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

            let json: String = client
                .send_as(reqwest::Request::new(Method::GET, url.parse().unwrap()))
                .await
                .unwrap();

            assert!(json == text);
            assert_eq!(hits.whole.load(Ordering::Relaxed), 1);
            assert_eq!(hits.ranged.load(Ordering::Relaxed), 1);
        }
    }

    #[tokio::test]
    async fn a_body_cut_off_while_its_replacement_is_refused_is_an_error() {
        let frozen = Frozen {
            range_etag: "\"v2\"",
            thaw: STALL_TIMEOUT * 4 / 3,
            closes: true,
            range_head_delay: STALL_TIMEOUT * 5 / 3,
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(patterned(100 * 1024), frozen).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

        let response = client
            .send_resumable(reqwest::Request::new(Method::GET, url.parse().unwrap()))
            .await
            .unwrap();

        assert!(response.bytes().await.is_err());
        assert_eq!(hits.ranged.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_pause_on_a_server_without_ranges_is_waited_out() {
        let body = patterned(64 * 1024);
        let frozen = Frozen {
            ignore_ranges: true,
            thaw: STALL_TIMEOUT * 3,
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(body.clone(), frozen).await;

        let written = download_to_temp("paused", &url, &body).await.unwrap();

        assert!(written == *body);
        assert_eq!(
            hits.whole.load(Ordering::Relaxed),
            1,
            "the download restarted"
        );
        assert_eq!(hits.ranged.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn slow_response_headers_are_waited_for() {
        let body = patterned(64 * 1024);
        let slow = Frozen {
            after: usize::MAX,
            head_delay: HEADER_TIMEOUT * 3,
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(body.clone(), slow).await;

        let written = download_to_temp("slow-head", &url, &body).await.unwrap();
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let fetched = client
            .send_and_read(reqwest::Request::new(Method::GET, url.parse().unwrap()).into())
            .await
            .unwrap()
            .3;

        assert!(written == *body);
        assert!(fetched == *body);
        assert_eq!(hits.whole.load(Ordering::Relaxed), 2);
        assert_eq!(hits.ranged.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn a_silent_host_is_not_asked_for_the_whole_file_again() {
        let silent = Frozen {
            head_delay: Duration::from_secs(3600),
            range_head_delay: Duration::from_secs(3600),
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(patterned(64 * 1024), silent).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

        let result = client
            .send_resumable(reqwest::Request::new(Method::GET, url.parse().unwrap()))
            .await;

        assert!(matches!(
            result,
            Err(RequestError::ReqwestError(err)) if err.is_timeout()
        ));
        assert_eq!(hits.whole.load(Ordering::Relaxed), 2);
        assert_eq!(hits.ranged.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn one_early_stall_does_not_slow_the_host_down() {
        let body = patterned(64 * 1024);
        let frozen = Frozen {
            after: 1000,
            freezes: 1,
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(body.clone(), frozen).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        for name in ["hiccup-first", "hiccup-second"] {
            let dest =
                std::env::temp_dir().join(format!("oneclient-{name}-{}.jar", std::process::id()));
            let result = download_verified(
                &client,
                &test_events(),
                &url,
                &dest,
                Some(&expected),
                0,
                None,
            )
            .await;
            let _ = tokio::fs::remove_file(&dest).await;
            result.unwrap();
        }

        assert_eq!(hits.frozen.load(Ordering::Relaxed), 1);
        assert_eq!(
            hits.whole.load(Ordering::Relaxed),
            2,
            "the second file was cut into pieces"
        );
    }

    #[tokio::test]
    async fn pauses_that_recover_do_not_slow_the_host_down() {
        let text = "x".repeat(100 * 1024);
        let body = Arc::new(serde_json::to_vec(&text).unwrap());
        let frozen = Frozen {
            after: usize::MAX,
            pauses: &[20 * 1024, 24 * 1024],
            thaw: STALL_TIMEOUT * 2,
            range_head_delay: STALL_TIMEOUT * 10,
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(body, frozen).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

        for _ in 0..2 {
            let json: String = client
                .send_as(reqwest::Request::new(Method::GET, url.parse().unwrap()))
                .await
                .unwrap();
            assert!(json == text);
        }

        assert_eq!(hits.whole.load(Ordering::Relaxed), 2);
        // Only the replacement abandoned when the first pause recovered
        assert!(
            hits.ranged.load(Ordering::Relaxed) <= 1,
            "the second fetch was cut into pieces"
        );
    }

    async fn serve_redirect(target: String) -> String {
        let listener = tokio::net::TcpListener::bind("[::1]:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let target = target.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(socket);
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                            return;
                        }
                        if line.trim_end().is_empty() {
                            break;
                        }
                    }
                    let head = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {target}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    let _ = reader.into_inner().write_all(head.as_bytes()).await;
                });
            }
        });
        format!("http://{addr}/file")
    }

    /// Serves ranges over connections that stay open and go silent for good
    /// after `allowance` bytes, and counts requests on a used connection
    async fn serve_with_allowance(
        body: Arc<Vec<u8>>,
        allowance: usize,
    ) -> (String, Arc<AtomicU64>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let reused = Arc::new(AtomicU64::new(0));
        let counted = reused.clone();
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let body = body.clone();
                let reused = counted.clone();
                tokio::spawn(async move {
                    let mut reader = BufReader::new(socket);
                    let mut left = allowance;
                    let mut range = None;
                    let mut used = false;
                    let mut line = String::new();
                    while reader.read_line(&mut line).await.unwrap_or(0) > 0 {
                        let header = line.trim_end().to_ascii_lowercase();
                        line.clear();
                        if let Some(spec) = header.strip_prefix("range: bytes=") {
                            let (a, b) = spec.split_once('-').unwrap();
                            let last = b.parse().unwrap_or(usize::MAX).min(body.len() - 1);
                            range = Some((a.parse::<usize>().unwrap(), last));
                        }
                        if !header.is_empty() {
                            continue;
                        }
                        if std::mem::replace(&mut used, true) {
                            reused.fetch_add(1, Ordering::Relaxed);
                        }
                        let (status, slice) = match range.take() {
                            Some((a, b)) => (
                                format!(
                                    "206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}",
                                    body.len()
                                ),
                                &body[a..=b],
                            ),
                            None => ("200 OK".to_string(), &body[..]),
                        };
                        let response = [
                            format!(
                                "HTTP/1.1 {status}\r\nETag: \"v1\"\r\nContent-Length: {}\r\n\r\n",
                                slice.len()
                            )
                            .as_bytes(),
                            slice,
                        ]
                        .concat();
                        let sent = response.len().min(left);
                        left -= sent;
                        let _ = reader.get_mut().write_all(&response[..sent]).await;
                    }
                });
            }
        });
        (format!("http://{addr}/file"), reused)
    }

    #[tokio::test]
    async fn a_freezing_host_gets_a_new_connection_for_every_piece() {
        let body = patterned(1200 * 1024);
        let (url, reused) = serve_with_allowance(body.clone(), 300 * 1024).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let expected = Checksum::sha1(polyio::sha1_bytes(&body));

        for round in 0..2 {
            reused.store(0, Ordering::Relaxed);
            let dest = std::env::temp_dir().join(format!(
                "oneclient-allowance-{round}-{}.jar",
                std::process::id()
            ));
            let events = test_events();
            let result = tokio::time::timeout(
                Duration::from_secs(20),
                download_verified(&client, &events, &url, &dest, Some(&expected), 0, None),
            )
            .await
            .expect("the download hung");
            let _ = tokio::fs::remove_file(&dest).await;
            result.unwrap();
        }

        assert_eq!(reused.load(Ordering::Relaxed), 0);
    }

    #[tokio::test]
    async fn pieces_learned_behind_a_redirect_are_found_again() {
        let text = "x".repeat(100 * 1024);
        let body = Arc::new(serde_json::to_vec(&text).unwrap());
        let (target, hits) = serve_freezing(body, Frozen::default()).await;
        let url = serve_redirect(target).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

        for _ in 0..2 {
            let json: String = client
                .send_as(reqwest::Request::new(Method::GET, url.parse().unwrap()))
                .await
                .unwrap();
            assert!(json == text);
        }

        assert_eq!(
            hits.whole.load(Ordering::Relaxed),
            1,
            "the second fetch did not reuse the learned piece"
        );
    }

    #[tokio::test]
    async fn an_empty_file_arrives_from_a_host_known_to_freeze() {
        let (url, hits) = serve_freezing(patterned(0), Frozen::default()).await;
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();
        let mut freezes = FreezeTracker::for_url(&client, &url.parse().unwrap());
        freezes.froze(0);
        freezes.froze(0);

        let response = client
            .send_resumable(reqwest::Request::new(Method::GET, url.parse().unwrap()))
            .await
            .unwrap();

        assert_eq!(response.status, reqwest::StatusCode::OK);
        assert!(response.bytes().await.unwrap().is_empty());
        assert_eq!(hits.ranged.load(Ordering::Relaxed), 1);
    }

    #[tokio::test]
    async fn a_healthy_connection_is_asked_once() {
        let body = patterned(512 * 1024);
        let healthy = Frozen {
            after: usize::MAX,
            ..Frozen::default()
        };
        let (url, hits) = serve_freezing(body.clone(), healthy).await;

        let written = download_to_temp("healthy", &url, &body).await.unwrap();

        assert!(written == *body);
        assert_eq!(hits.whole.load(Ordering::Relaxed), 1);
        assert_eq!(hits.ranged.load(Ordering::Relaxed), 0);
    }

    /// Lets `left` bytes reach the client, counting the TLS handshake and
    /// record framing, then goes silent
    struct WireCutoff {
        socket: std::net::TcpStream,
        left: usize,
        frozen: Arc<AtomicUsize>,
    }

    impl std::io::Read for WireCutoff {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            std::io::Read::read(&mut self.socket, buf)
        }
    }

    impl std::io::Write for WireCutoff {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            if self.left == 0 {
                self.frozen.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(Duration::from_secs(30));
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            let sent = std::io::Write::write(&mut self.socket, &buf[..buf.len().min(self.left)])?;
            self.left -= sent;
            Ok(sent)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            std::io::Write::flush(&mut self.socket)
        }
    }

    /// HTTPS whose every connection freezes after `cutoff` wire bytes. With
    /// `split_head` the headers go in a TLS record of their own, otherwise
    /// they share the first one with up to 16 KB of body
    fn serve_tls_cutoff(
        body: Arc<Vec<u8>>,
        cutoff: usize,
        split_head: bool,
    ) -> (String, Arc<AtomicUsize>) {
        use std::io::{BufRead, Write};

        use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer};

        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(&include_bytes!("testdata/cert.der")[..]).into_owned()],
                PrivatePkcs8KeyDer::from(include_bytes!("testdata/key.der").to_vec()).into(),
            )
            .unwrap();
        let config = Arc::new(config);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let frozen = Arc::new(AtomicUsize::new(0));
        let counted = frozen.clone();
        std::thread::spawn(move || {
            for socket in listener.incoming().flatten() {
                let (body, config, frozen) = (body.clone(), config.clone(), counted.clone());
                std::thread::spawn(move || {
                    let connection = rustls::ServerConnection::new(config).unwrap();
                    let wire = WireCutoff {
                        socket,
                        left: cutoff,
                        frozen,
                    };
                    let mut tls = rustls::StreamOwned::new(connection, wire);
                    let mut range = None;
                    {
                        let mut reader = std::io::BufReader::new(&mut tls);
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                return;
                            }
                            let line = line.trim_end().to_ascii_lowercase();
                            if line.is_empty() {
                                break;
                            }
                            if let Some(spec) = line.strip_prefix("range: bytes=") {
                                let (a, b) = spec.split_once('-').unwrap();
                                let last = b.parse().unwrap_or(usize::MAX).min(body.len() - 1);
                                range = Some((a.parse::<usize>().unwrap(), last));
                            }
                        }
                    }
                    let (status, slice) = match range {
                        Some((a, b)) => (
                            format!(
                                "206 Partial Content\r\nContent-Range: bytes {a}-{b}/{}",
                                body.len()
                            ),
                            &body[a..=b],
                        ),
                        None => ("200 OK".to_string(), &body[..]),
                    };
                    let head = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nETag: \"v1\"\r\nConnection: close\r\n\r\n",
                        slice.len()
                    );
                    let mut out = head.into_bytes();
                    if split_head {
                        let _ = tls.write_all(&out).and_then(|()| tls.flush());
                        out.clear();
                    }
                    out.extend_from_slice(slice);
                    let _ = tls.write_all(&out).and_then(|()| tls.flush());
                });
            }
        });
        (format!("https://127.0.0.1:{}/file", addr.port()), frozen)
    }

    #[tokio::test]
    async fn files_download_when_a_frozen_tls_record_hides_the_response() {
        for split_head in [false, true] {
            for (name, len) in [
                ("tls-small", 80 * 1024 + 7),
                ("tls-resumable", RESUMABLE_MIN_SIZE as usize + 12345),
            ] {
                let body = patterned(len);
                let (url, frozen) = serve_tls_cutoff(body.clone(), 16 * 1024, split_head);

                let written = download_to_temp(name, &url, &body).await;

                assert!(written.unwrap() == *body, "{name}, split head {split_head}");
                assert!(frozen.load(Ordering::Relaxed) > 0);
            }
        }
    }

    #[tokio::test]
    async fn fetches_finish_when_a_frozen_tls_record_hides_the_response() {
        let text = "x".repeat(60 * 1024);
        let body = Arc::new(serde_json::to_vec(&text).unwrap());
        let (url, frozen) = serve_tls_cutoff(body, 16 * 1024, false);
        let client = RequestClient::new(crate::config::NetConfig::default()).unwrap();

        let json: String = tokio::time::timeout(
            Duration::from_secs(20),
            client.send_as(reqwest::Request::new(Method::GET, url.parse().unwrap())),
        )
        .await
        .expect("the fetch hung")
        .unwrap();

        assert!(json == text);
        assert!(frozen.load(Ordering::Relaxed) > 0);
    }
}
