use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use super::payload::{DiagnosticPayload, PayloadFormat};

pub const DEFAULT_MCLOGS_ENDPOINT: &str = "https://api.mclo.gs/1/log";
pub const MAX_MCLOGS_LINES: usize = 25_000;
pub const MAX_MCLOGS_BYTES: usize = 10 * 1024 * 1024;

const TRUNCATION_MARKER: &str = "\n[... truncated to fit mclo.gs limits ...]\n";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const USER_AGENT: &str = concat!("OneLauncher-Diagnostics/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Error)]
pub enum UploadError {
    #[error("diagnostic payload is empty")]
    EmptyPayload,
    #[error("failed to serialize diagnostic payload: {0}")]
    Serialization(#[from] serde_json::Error),
    #[error("HTTP request to mclo.gs failed: {0}")]
    Http(#[from] reqwest::Error),
    #[error("mclo.gs rejected upload (HTTP {status}): {reason}")]
    ApiRejected { status: u16, reason: String },
    #[error("mclo.gs returned an error: {reason}")]
    ApiFailed { reason: String },
    #[error("mclo.gs succeeded but did not return a log URL")]
    MissingUrl,
    #[error("failed to copy URL to clipboard: {0}")]
    Clipboard(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MclogsUploadResult {
    pub id: String,
    pub url: String,
    pub raw_url: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublishOutcome {
    pub upload: MclogsUploadResult,
    pub copied_to_clipboard: bool,
    pub clipboard_error: Option<String>,
    pub format: PayloadFormat,
    pub payload_bytes: usize,
}

#[derive(Debug, Deserialize)]
struct MclogsApiResponse {
    success: bool,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    raw: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

pub trait ClipboardTarget {
    fn set_text(&mut self, text: &str) -> Result<(), String>;
}

#[derive(Debug, Default)]
pub struct SystemClipboard;

impl ClipboardTarget for SystemClipboard {
    fn set_text(&mut self, text: &str) -> Result<(), String> {
        let mut clipboard = arboard::Clipboard::new().map_err(|err| err.to_string())?;
        clipboard
            .set_text(text.to_owned())
            .map_err(|err| err.to_string())
    }
}

pub fn copy_to_clipboard(text: &str) -> Result<(), UploadError> {
    let mut clipboard = SystemClipboard;
    clipboard.set_text(text).map_err(UploadError::Clipboard)
}

pub(crate) fn prepare_upload_content(content: &str) -> Result<(String, bool), UploadError> {
    if content.trim().is_empty() {
        return Err(UploadError::EmptyPayload);
    }

    let line_count = content.lines().count();
    if line_count <= MAX_MCLOGS_LINES && content.len() <= MAX_MCLOGS_BYTES {
        return Ok((content.to_string(), false));
    }

    let max_body_bytes = MAX_MCLOGS_BYTES.saturating_sub(TRUNCATION_MARKER.len());
    let max_body_lines = MAX_MCLOGS_LINES.saturating_sub(2);

    let mut trimmed = String::with_capacity(max_body_bytes.min(content.len()) + TRUNCATION_MARKER.len());
    for (idx, line) in content.lines().enumerate() {
        if idx >= max_body_lines {
            break;
        }
        let added = line.len() + usize::from(idx > 0);
        if trimmed.len() + added > max_body_bytes {
            break;
        }
        if idx > 0 {
            trimmed.push('\n');
        }
        trimmed.push_str(line);
    }

    if trimmed.is_empty() {
        let mut end = max_body_bytes.min(content.len());
        while end > 0 && !content.is_char_boundary(end) {
            end -= 1;
        }
        trimmed.push_str(&content[..end]);
    }

    trimmed.push_str(TRUNCATION_MARKER);
    Ok((trimmed, true))
}

pub(crate) fn parse_mclogs_response(
    status: u16,
    body: &[u8],
    truncated: bool,
) -> Result<MclogsUploadResult, UploadError> {
    if !(200..300).contains(&status) {
        let reason = serde_json::from_slice::<MclogsApiResponse>(body)
            .ok()
            .and_then(|resp| resp.error)
            .filter(|err| !err.trim().is_empty())
            .unwrap_or_else(|| format!("HTTP {status}"));
        return Err(UploadError::ApiRejected { status, reason });
    }

    let parsed: MclogsApiResponse = serde_json::from_slice(body)?;
    if !parsed.success {
        let reason = parsed
            .error
            .filter(|err| !err.trim().is_empty())
            .unwrap_or_else(|| "unknown mclo.gs error".to_string());
        return Err(UploadError::ApiFailed { reason });
    }

    let url = parsed
        .url
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .ok_or(UploadError::MissingUrl)?;

    let id = parsed
        .id
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| url.rsplit('/').next().unwrap_or_default().to_string());

    let raw_url = parsed
        .raw
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| format!("https://api.mclo.gs/1/raw/{id}"));

    Ok(MclogsUploadResult {
        id,
        url,
        raw_url,
        truncated,
    })
}

fn shared_async_client() -> Result<&'static reqwest::Client, UploadError> {
    static ASYNC_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = ASYNC_CLIENT.get() {
        return Ok(client);
    }
    let client = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .build()?;
    let _ = ASYNC_CLIENT.set(client);
    Ok(ASYNC_CLIENT
        .get()
        .expect("ASYNC_CLIENT initialized just above"))
}

pub async fn upload_to_mclogs(content: &str) -> Result<MclogsUploadResult, UploadError> {
    let client = shared_async_client()?;
    upload_to_mclogs_endpoint(client, DEFAULT_MCLOGS_ENDPOINT, content).await
}

pub async fn upload_to_mclogs_endpoint(
    client: &reqwest::Client,
    endpoint: &str,
    content: &str,
) -> Result<MclogsUploadResult, UploadError> {
    let (body, truncated) = prepare_upload_content(content)?;

    let response = client
        .post(endpoint)
        .form(&[("content", body.as_str())])
        .send()
        .await?;

    let status = response.status().as_u16();
    let bytes = response.bytes().await?;
    let result = parse_mclogs_response(status, &bytes, truncated)?;

    tracing::info!(url = %result.url, id = %result.id, "uploaded diagnostic payload to mclo.gs");
    Ok(result)
}

pub async fn publish_diagnostic_report(
    payload: &DiagnosticPayload,
    format: PayloadFormat,
    copy_url: bool,
) -> Result<PublishOutcome, UploadError> {
    let rendered = payload.render(format)?;
    let payload_bytes = rendered.len();
    let upload = upload_to_mclogs(&rendered).await?;

    let (copied_to_clipboard, clipboard_error) = if copy_url {
        match copy_to_clipboard(&upload.url) {
            Ok(()) => (true, None),
            Err(err) => {
                tracing::warn!(error = %err, url = %upload.url, "failed to copy mclo.gs URL to clipboard");
                (false, Some(err.to_string()))
            }
        }
    } else {
        (false, None)
    };

    Ok(PublishOutcome {
        upload,
        copied_to_clipboard,
        clipboard_error,
        format,
        payload_bytes,
    })
}

pub fn upload_to_mclogs_blocking(content: &str) -> Result<MclogsUploadResult, UploadError> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .build()?;
    upload_to_mclogs_endpoint_blocking(&client, DEFAULT_MCLOGS_ENDPOINT, content)
}

pub fn upload_to_mclogs_endpoint_blocking(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    content: &str,
) -> Result<MclogsUploadResult, UploadError> {
    let (body, truncated) = prepare_upload_content(content)?;

    let response = client
        .post(endpoint)
        .form(&[("content", body.as_str())])
        .send()?;

    let status = response.status().as_u16();
    let bytes = response.bytes()?;
    let result = parse_mclogs_response(status, &bytes, truncated)?;

    tracing::info!(url = %result.url, id = %result.id, "uploaded diagnostic payload to mclo.gs");
    Ok(result)
}

pub fn publish_diagnostic_report_blocking(
    payload: &DiagnosticPayload,
    format: PayloadFormat,
    copy_url: bool,
) -> Result<PublishOutcome, UploadError> {
    let client = reqwest::blocking::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(REQUEST_TIMEOUT)
        .build()?;
    let mut clipboard = SystemClipboard;
    let target: Option<&mut dyn ClipboardTarget> = if copy_url { Some(&mut clipboard) } else { None };
    publish_with_client_and_clipboard(
        &client,
        DEFAULT_MCLOGS_ENDPOINT,
        payload,
        format,
        target,
    )
}

pub(crate) fn publish_with_client_and_clipboard(
    client: &reqwest::blocking::Client,
    endpoint: &str,
    payload: &DiagnosticPayload,
    format: PayloadFormat,
    clipboard: Option<&mut dyn ClipboardTarget>,
) -> Result<PublishOutcome, UploadError> {
    let rendered = payload.render(format)?;
    let payload_bytes = rendered.len();
    let upload = upload_to_mclogs_endpoint_blocking(client, endpoint, &rendered)?;

    let (copied_to_clipboard, clipboard_error) = match clipboard {
        Some(target) => match target.set_text(&upload.url) {
            Ok(()) => (true, None),
            Err(err) => {
                tracing::warn!(error = %err, url = %upload.url, "failed to copy mclo.gs URL to clipboard");
                (false, Some(err))
            }
        },
        None => (false, None),
    };

    Ok(PublishOutcome {
        upload,
        copied_to_clipboard,
        clipboard_error,
        format,
        payload_bytes,
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;
    use crate::config_scraper::ConfigScanReport;
    use crate::env_audit::{
        CpuInfo, EnvironmentAudit, GpuTopology, HardwareProfile, MemoryInfo,
        evaluate_ram_allocation,
    };

    #[derive(Default)]
    struct MockClipboard {
        stored: Option<String>,
        fail_with: Option<String>,
    }

    impl ClipboardTarget for MockClipboard {
        fn set_text(&mut self, text: &str) -> Result<(), String> {
            if let Some(err) = &self.fail_with {
                return Err(err.clone());
            }
            self.stored = Some(text.to_string());
            Ok(())
        }
    }

    fn test_payload() -> DiagnosticPayload {
        let hw = HardwareProfile {
            os_version: Some("Windows 11".to_string()),
            cpu: CpuInfo {
                model: "AMD Ryzen 5 8600G w/ Radeon 760M Graphics".to_string(),
                vendor_id: "AuthenticAMD".to_string(),
                physical_cores: Some(6),
                logical_cores: 12,
                base_frequency_mhz: 4300,
                architecture: "x86_64".to_string(),
            },
            memory: MemoryInfo {
                total_usable_bytes: 13_705 * 1024 * 1024,
                total_usable_mb: 13_705,
                available_bytes: 9_000 * 1024 * 1024,
                available_mb: 9_000,
                used_bytes: 4_705 * 1024 * 1024,
                used_mb: 4_705,
                installed_physical_bytes: Some(16_384 * 1024 * 1024),
                installed_physical_mb: Some(16_384),
                hardware_reserved_mb: Some(2_679),
            },
            gpus: Vec::new(),
            gpu_topology: GpuTopology::IntegratedOnly,
        };
        let ram_advice = evaluate_ram_allocation(&hw, Some(8192));
        let audit = EnvironmentAudit {
            hardware: hw,
            processes_and_startup_audited: false,
            background_processes: Vec::new(),
            startup_apps: Vec::new(),
            ram_advice,
            warnings: Vec::new(),
        };
        DiagnosticPayload::new(audit, ConfigScanReport::default())
    }

    fn spawn_single_response_server(status_line: &str, json_body: &str) -> (String, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().expect("local addr");
        let status_line = status_line.to_string();
        let json_body = json_body.to_string();

        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept connection");
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 4096];
            let mut header_end = None;
            let mut expected_total = None;

            loop {
                let n = stream.read(&mut chunk).expect("read request");
                if n == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..n]);

                if header_end.is_none()
                    && let Some(pos) = buffer.windows(4).position(|w| w == b"\r\n\r\n")
                {
                    let end = pos + 4;
                    header_end = Some(end);
                    let headers = String::from_utf8_lossy(&buffer[..end]);
                    let content_len = headers
                        .lines()
                        .find_map(|line| {
                            let (k, v) = line.split_once(':')?;
                            k.trim()
                                .eq_ignore_ascii_case("content-length")
                                .then(|| v.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    expected_total = Some(end + content_len);
                }

                if let Some(total) = expected_total
                    && buffer.len() >= total
                {
                    break;
                }
            }

            let response = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json_body}",
                json_body.len()
            );
            stream.write_all(response.as_bytes()).expect("write response");
            stream.flush().expect("flush response");

            String::from_utf8_lossy(&buffer).into_owned()
        });

        (format!("http://{addr}/1/log"), handle)
    }

    #[test]
    fn parses_mclogs_success_and_error_responses() {
        let ok = parse_mclogs_response(
            200,
            br#"{"success":true,"id":"abc123","url":"https://mclo.gs/abc123","raw":"https://api.mclo.gs/1/raw/abc123"}"#,
            false,
        )
        .expect("valid success");
        assert_eq!(ok.id, "abc123");
        assert_eq!(ok.url, "https://mclo.gs/abc123");
        assert_eq!(ok.raw_url, "https://api.mclo.gs/1/raw/abc123");
        assert!(!ok.truncated);

        assert!(matches!(
            parse_mclogs_response(200, br#"{"success":false,"error":"Empty log"}"#, false),
            Err(UploadError::ApiFailed { ref reason }) if reason == "Empty log"
        ));

        assert!(matches!(
            parse_mclogs_response(429, br#"{"success":false,"error":"Rate limit"}"#, false),
            Err(UploadError::ApiRejected { status: 429, ref reason }) if reason == "Rate limit"
        ));

        assert!(matches!(
            parse_mclogs_response(200, br#"{"success":true,"id":"x"}"#, false),
            Err(UploadError::MissingUrl)
        ));
    }

    #[test]
    fn rejects_empty_payload_and_truncates_oversized_payload() {
        assert!(matches!(
            prepare_upload_content("   \n\t "),
            Err(UploadError::EmptyPayload)
        ));

        let mut big = String::new();
        for idx in 0..(MAX_MCLOGS_LINES + 50) {
            big.push_str(&format!("line-{idx}\n"));
        }
        let (prepared, truncated) = prepare_upload_content(&big).expect("truncate");
        assert!(truncated);
        assert!(prepared.contains("truncated to fit mclo.gs limits"));
        assert!(prepared.lines().count() <= MAX_MCLOGS_LINES);
    }

    #[test]
    fn uploads_form_encoded_payload_to_mock_server_and_copies_url_to_clipboard() {
        let (endpoint, handle) = spawn_single_response_server(
            "HTTP/1.1 200 OK",
            r#"{"success":true,"id":"diag99","url":"https://mclo.gs/diag99","raw":"https://api.mclo.gs/1/raw/diag99"}"#,
        );

        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("client");
        let payload = test_payload();
        let mut clipboard = MockClipboard::default();

        let outcome = publish_with_client_and_clipboard(
            &client,
            &endpoint,
            &payload,
            PayloadFormat::Markdown,
            Some(&mut clipboard),
        )
        .expect("publish succeeds");

        let captured_request = handle.join().expect("server thread");
        let lower_req = captured_request.to_ascii_lowercase();
        assert!(captured_request.starts_with("POST /1/log HTTP/1.1"));
        assert!(lower_req.contains("application/x-www-form-urlencoded"));
        assert!(captured_request.contains("content="));

        assert_eq!(outcome.upload.id, "diag99");
        assert_eq!(outcome.upload.url, "https://mclo.gs/diag99");
        assert!(outcome.copied_to_clipboard);
        assert!(outcome.clipboard_error.is_none());
        assert_eq!(clipboard.stored.as_deref(), Some("https://mclo.gs/diag99"));
    }

    #[test]
    fn preserves_uploaded_url_when_clipboard_fails() {
        let (endpoint, handle) = spawn_single_response_server(
            "HTTP/1.1 200 OK",
            r#"{"success":true,"id":"diag100","url":"https://mclo.gs/diag100","raw":"https://api.mclo.gs/1/raw/diag100"}"#,
        );

        let client = reqwest::blocking::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("client");
        let payload = test_payload();
        let mut clipboard = MockClipboard {
            stored: None,
            fail_with: Some("headless display unavailable".to_string()),
        };

        let outcome = publish_with_client_and_clipboard(
            &client,
            &endpoint,
            &payload,
            PayloadFormat::Json,
            Some(&mut clipboard),
        )
        .expect("upload still succeeds");

        let _ = handle.join().expect("server thread");
        assert_eq!(outcome.upload.url, "https://mclo.gs/diag100");
        assert!(!outcome.copied_to_clipboard);
        assert_eq!(
            outcome.clipboard_error.as_deref(),
            Some("headless display unavailable")
        );
    }
}
