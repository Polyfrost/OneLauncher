use std::sync::Arc;

use arc_swap::ArcSwap;
use bytes::Bytes;
use oneclient_events::EventBus;
use reqwest::header::HeaderMap;
use reqwest::{ClientBuilder, Response, StatusCode};
use serde::de::DeserializeOwned;
use tokio::sync::Semaphore;

use crate::config::NetConfig;
use crate::error::{RequestError, body_snippet};
use crate::request::{HttpRequest, RequestOptions};
use crate::response::{ResponseExt, ResponseOptions};

const MAX_BODY_ATTEMPTS: u32 = 3;

const MAX_INFLIGHT_REQUESTS: usize = 64;

fn retry_after(response: &Response) -> Option<std::time::Duration> {
    let raw = response
        .headers()
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .to_string();
    let secs: u64 = raw.parse().ok()?;
    Some(std::time::Duration::from_secs(secs.min(60)))
}

fn backoff_delay(attempt: u32) -> std::time::Duration {
    let base = 500u64.saturating_mul(1 << attempt.min(6));
    let capped = base.min(30_000);
    let jitter = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_millis() as u64)
        .unwrap_or(0))
        % 250;
    std::time::Duration::from_millis(capped + jitter)
}

fn is_curseforge_host(url: &reqwest::Url) -> bool {
    if url.scheme() != "https" {
        return false;
    }

    let Some(host) = url.host_str() else {
        return false;
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();

    matches!(host.as_str(), "curseforge.com" | "forgecdn.net")
        || host.ends_with(".curseforge.com")
        || host.ends_with(".forgecdn.net")
}

fn apply_curseforge_auth(
    request: &mut reqwest::Request,
    api_key: &str,
) -> Result<(), RequestError> {
    const API_KEY_HEADER: reqwest::header::HeaderName =
        reqwest::header::HeaderName::from_static("x-api-key");

    if !is_curseforge_host(request.url()) {
        return Ok(());
    }

    let headers = request.headers_mut();
    if headers.contains_key(&API_KEY_HEADER) {
        return Ok(());
    }

    let mut value = reqwest::header::HeaderValue::try_from(api_key)?;
    value.set_sensitive(true);
    headers.insert(API_KEY_HEADER, value);

    Ok(())
}

#[derive(Clone)]
pub struct RequestClient {
    client: reqwest::Client,
    http1: reqwest::Client,
    semaphore: Arc<Semaphore>,
    /// Shared across every clone so a settings save is visible to in-flight
    /// handles
    /// `ArcSwap` rather than a lock which would serialise requests
    config: Arc<ArcSwap<NetConfig>>,
    json_options: RequestOptions,
}

impl RequestClient {
    pub fn http(&self) -> &reqwest::Client {
        &self.client
    }

    #[must_use]
    pub fn config(&self) -> arc_swap::Guard<Arc<NetConfig>> {
        self.config.load()
    }

    pub fn set_config(&self, config: NetConfig) {
        self.config.store(Arc::new(config));
    }

    pub fn new(config: NetConfig) -> Result<Self, RequestError> {
        crate::install_crypto_provider();
        let builder = || {
            ClientBuilder::new()
                .connect_timeout(std::time::Duration::from_secs(10))
                .read_timeout(std::time::Duration::from_secs(30))
                .timeout(std::time::Duration::from_mins(10))
                .tls_backend_rustls()
                .user_agent(format!(
                    "OneClient {} ({})",
                    env!("CARGO_PKG_VERSION"),
                    env!("CARGO_PKG_HOMEPAGE")
                ))
                .no_hickory_dns()
        };

        let client = builder().build()?;
        let http1 = builder().http1_only().build()?;

        Ok(Self {
            client,
            http1,
            semaphore: Arc::new(Semaphore::new(MAX_INFLIGHT_REQUESTS)),
            config: Arc::new(ArcSwap::from_pointee(config)),
            json_options: RequestOptions::default(),
        })
    }

    /// Options for every [`Self::send_json`] made through this handle
    #[must_use]
    pub fn with_json_options(mut self, options: RequestOptions) -> Self {
        self.json_options = options;
        self
    }
}

impl RequestClient {
    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn send(&self, request: impl Into<HttpRequest>) -> Result<Response, RequestError> {
        let mut request: HttpRequest = request.into();
        let mut retries = 0;
        let mut throttle_retries = 0u32;

        if oneclient_common::consent::blocks_url(request.request.url().as_str()) {
            let url = request.request.url().to_string();
            tracing::debug!(%url, "request withheld: terms and privacy policy declined");
            return Err(RequestError::ConsentRequired { url });
        }

        apply_curseforge_auth(&mut request.request, &self.config.load().curseforge_api_key)?;

        let cloned_backup = request.request.try_clone();
        let cloneable = cloned_backup.is_some();

        let max_retries = if cloneable {
            request.options.max_retries
        } else {
            0
        };

        let mut active_request = request.request;

        tracing::debug!(
            method = %active_request.method(),
            url = %active_request.url(),
            "dispatching http request"
        );

        let res = loop {
            let permit = if request.options.use_semaphore {
                self.semaphore.acquire().await.ok()
            } else {
                None
            };

            let http = if request.options.own_connection {
                &self.http1
            } else {
                &self.client
            };
            match http.execute(active_request).await {
                Ok(response) => {
                    let status = response.status();
                    let retryable = status.as_u16() == 429 || status.is_server_error();

                    if retryable
                        && cloneable
                        && throttle_retries < request.options.max_throttle_retries
                    {
                        throttle_retries += 1;
                        let delay = retry_after(&response)
                            .unwrap_or_else(|| backoff_delay(throttle_retries));
                        tracing::warn!(
                            status = status.as_u16(),
                            attempt = throttle_retries,
                            delay_ms = delay.as_millis() as u64,
                            url = %response.url(),
                            "rate limited / transient error; backing off"
                        );
                        drop(permit);
                        tokio::time::sleep(delay).await;
                        active_request = cloned_backup.as_ref().unwrap().try_clone().unwrap();
                        continue;
                    }

                    break response;
                }
                Err(err) => {
                    if request.options.own_connection
                        && cloneable
                        && err.is_connect()
                        && !err.is_timeout()
                    {
                        request.options.own_connection = false;
                        active_request = cloned_backup.as_ref().unwrap().try_clone().unwrap();
                        continue;
                    }

                    if retries < max_retries {
                        retries += 1;

                        let current_backup = cloned_backup.as_ref().unwrap();

                        active_request = current_backup.try_clone().unwrap();

                        tokio::time::sleep(std::time::Duration::from_millis(500 * retries as u64))
                            .await;

                        continue;
                    }

                    crate::status::note_request_result(false);
                    return Err(RequestError::ReqwestError(err));
                }
            }
        };

        crate::status::note_request_result(true);
        Ok(res)
    }

    #[tracing::instrument(level = "debug", skip(self, request, options, events), fields(dest = %dest.as_ref().display()))]
    pub async fn download_file(
        &self,
        request: impl Into<HttpRequest>,
        dest: impl AsRef<std::path::Path> + Send,
        options: ResponseOptions,
        events: &EventBus,
    ) -> Result<(), RequestError> {
        let res = self.send(request).await?;

        // Without this an error body is written to disk under the requested file's name
        let status = res.status();
        if !status.is_success() {
            let url = res.url().to_string();
            let bytes = res.bytes().await?;
            return Err(RequestError::HttpStatus {
                status: status.as_u16(),
                url,
                snippet: body_snippet(&bytes),
            });
        }

        let size_hint = res.content_length();
        let http_stream = res.stream(options, events).await?;
        let http_stream = std::pin::pin!(http_stream);

        polyio::write_stream(dest, http_stream, size_hint).await?;

        Ok(())
    }

    #[tracing::instrument(level = "debug", skip_all)]
    pub async fn send_as<T: DeserializeOwned>(
        &self,
        request: impl Into<HttpRequest>,
    ) -> Result<T, RequestError> {
        let request = request.into();
        let limit = request.options.total_timeout;
        let url = request.request.url().to_string();
        let read = self.send_and_read(request);
        let (status, _, url, bytes) = match limit {
            Some(limit) => tokio::time::timeout(limit, read).await.map_err(|_| {
                crate::status::note_request_result(false);
                RequestError::TimedOut { url, limit }
            })??,
            None => read.await?,
        };

        if !status.is_success() {
            return Err(RequestError::HttpStatus {
                status: status.as_u16(),
                url,
                snippet: body_snippet(&bytes),
            });
        }

        serde_json::from_slice(&bytes).map_err(|err| RequestError::DeserializeError {
            source: err,
            type_name: std::any::type_name::<T>().to_string(),
            url,
            status: status.as_u16(),
            snippet: body_snippet(&bytes),
        })
    }

    /// [`Self::send`] stops retrying once the headers land so a body cut off
    /// after that is retried here. Only idempotent requests are, as the server
    /// has already acted on the cut-off one
    pub(crate) async fn send_and_read(
        &self,
        mut request: HttpRequest,
    ) -> Result<(StatusCode, HeaderMap, String, Bytes), RequestError> {
        let mut attempt = 1;
        loop {
            let next = if attempt < MAX_BODY_ATTEMPTS
                && request.options.max_retries > 0
                && request.request.method().is_idempotent()
            {
                request.request.try_clone().map(|retry| HttpRequest {
                    request: retry,
                    options: request.options.clone(),
                })
            } else {
                None
            };

            let res = self.send(request).await?;
            let status = res.status();
            let headers = res.headers().clone();
            let url = res.url().to_string();
            match res.bytes().await {
                Ok(bytes) => return Ok((status, headers, url, bytes)),
                Err(_) if !status.is_success() => {
                    return Ok((status, headers, url, Bytes::new()));
                }
                Err(err) => {
                    let Some(next) = next else {
                        return Err(err.into());
                    };
                    tracing::warn!(attempt, %url, "response body cut off, retrying: {err}");
                    tokio::time::sleep(std::time::Duration::from_millis(500 * u64::from(attempt)))
                        .await;
                    request = next;
                    attempt += 1;
                }
            }
        }
    }

    #[tracing::instrument(level = "debug", skip(self, body, extra_headers), fields(method = %method, %url))]
    pub async fn send_json<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        url: reqwest::Url,
        body: Option<serde_json::Value>,
        extra_headers: &[(&str, &str)],
    ) -> Result<T, RequestError> {
        let mut request = reqwest::Request::new(method, url);
        for (name, value) in extra_headers {
            request.headers_mut().insert(
                reqwest::header::HeaderName::try_from(*name)?,
                reqwest::header::HeaderValue::try_from(*value)?,
            );
        }

        if let Some(body) = body {
            let bytes = serde_json::to_vec(&body).map_err(RequestError::SerializeError)?;
            request.headers_mut().insert(
                reqwest::header::CONTENT_TYPE,
                reqwest::header::HeaderValue::from_static("application/json"),
            );
            *request.body_mut() = Some(bytes.into());
        }

        self.send_as(HttpRequest {
            request,
            options: self.json_options.clone(),
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    fn request(url: &str) -> reqwest::Request {
        reqwest::Request::new(reqwest::Method::GET, url.parse().unwrap())
    }

    fn api_key_of(url: &str) -> Option<String> {
        let mut req = request(url);
        apply_curseforge_auth(&mut req, oneclient_common::constants::CURSEFORGE_API_KEY).unwrap();
        req.headers()
            .get("x-api-key")
            .map(|v| v.to_str().unwrap().to_string())
    }

    #[test]
    fn attaches_key_to_curseforge_api_and_cdn() {
        for url in [
            "https://api.curseforge.com/v1/mods/search",
            "https://media.forgecdn.net/avatars/1/2/icon.png",
            "https://edge.forgecdn.net/files/1/2/mod.jar",
            "https://www.curseforge.com/minecraft",
            "https://forgecdn.net/thing",
        ] {
            assert_eq!(
                api_key_of(url).as_deref(),
                Some(oneclient_common::constants::CURSEFORGE_API_KEY),
                "expected key on {url}"
            );
        }
    }

    #[test]
    fn ignores_unrelated_and_insecure_hosts() {
        for url in [
            "https://api.modrinth.com/v2/search",
            "https://cdn.modrinth.com/data/x/y.jar",
            "https://notcurseforge.com/x",
            "https://evil-forgecdn.net.attacker.com/x",
            "http://media.forgecdn.net/insecure.png",
        ] {
            assert_eq!(api_key_of(url), None, "unexpected key on {url}");
        }
    }

    async fn serve(answer: Option<&'static str>) -> (reqwest::Url, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = Arc::new(AtomicUsize::new(0));
        let counted = hits.clone();
        tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((mut socket, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                if let Some(answer) = answer {
                    let _ = socket.read(&mut [0; 4096]).await;
                    let _ = socket.write_all(answer.as_bytes()).await;
                } else {
                    open.push(socket);
                }
            }
        });
        (url.parse().unwrap(), hits)
    }

    async fn ask(url: reqwest::Url, options: RequestOptions) -> RequestError {
        RequestClient::new(NetConfig::default())
            .unwrap()
            .with_json_options(options)
            .send_json::<serde_json::Value>(reqwest::Method::GET, url, None, &[])
            .await
            .unwrap_err()
    }

    #[tokio::test]
    async fn throttle_retries_follow_the_request_options() {
        let (url, hits) = serve(Some(
            "HTTP/1.1 503 Service Unavailable\r\nRetry-After: 0\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        ))
        .await;

        let err = ask(url, RequestOptions::default().with_throttle_retries(2)).await;

        assert!(matches!(err, RequestError::HttpStatus { status: 503, .. }));
        assert_eq!(hits.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn the_total_timeout_ends_an_unanswered_request() {
        let (url, _) = serve(None).await;
        let limit = std::time::Duration::from_millis(200);

        let err = ask(url, RequestOptions::default().with_total_timeout(limit)).await;

        assert!(matches!(err, RequestError::TimedOut { .. }), "{err}");
    }

    #[test]
    fn does_not_override_explicit_key() {
        let mut req = request("https://api.curseforge.com/v1/mods");
        req.headers_mut().insert(
            "x-api-key",
            reqwest::header::HeaderValue::from_static("mine"),
        );
        apply_curseforge_auth(&mut req, oneclient_common::constants::CURSEFORGE_API_KEY).unwrap();
        assert_eq!(req.headers()["x-api-key"], "mine");
    }
}
