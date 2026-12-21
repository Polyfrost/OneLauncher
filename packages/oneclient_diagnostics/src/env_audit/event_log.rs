use std::fmt;

use serde::{Deserialize, Serialize};

use crate::report::redact_sensitive_paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventLogCategory {
    GpuDriverTdr,
    CommitLimitOom,
    WheaHardwareError,
    GraphicsOrJvmCrash,
}

impl fmt::Display for EventLogCategory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::GpuDriverTdr => "GPU Driver TDR Reset",
            Self::CommitLimitOom => "Windows Commit-Limit OOM",
            Self::WheaHardwareError => "WHEA Hardware Error",
            Self::GraphicsOrJvmCrash => "Native Graphics / JVM Crash",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventLogEntry {
    pub category: EventLogCategory,
    pub log_name: String,
    pub event_id: u32,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_utc: Option<String>,
    pub summary: String,
}

/// Scans recent (last 7 days) Windows Event Viewer records for GPU driver TDR resets
/// (`Display` 4101), commit-limit OOM warnings (`Resource-Exhaustion-Detector` 2004),
/// WHEA hardware errors (`WHEA-Logger` 18/19), and native graphics/JVM crashes
/// (`Application Error` 1000).
///
/// Always strictly bounded to a 2-second budget with `CREATE_NO_WINDOW`, locale-independent
/// XML output, and path username redaction. Returns an empty vector on non-Windows platforms.
#[must_use]
pub fn collect_windows_event_log_alerts() -> Vec<EventLogEntry> {
    #[cfg(windows)]
    {
        query_windows_event_logs()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(windows)]
fn query_windows_event_logs() -> Vec<EventLogEntry> {
    use std::time::{Duration, Instant};

    const TOTAL_BUDGET: Duration = Duration::from_secs(2);
    const SYSTEM_XPATH: &str = "*[System[((Provider[@Name='Display'] and EventID=4101) or (Provider[@Name='Microsoft-Windows-Resource-Exhaustion-Detector'] and EventID=2004) or (Provider[@Name='Microsoft-Windows-WHEA-Logger'] and (EventID=18 or EventID=19))) and TimeCreated[timediff(@SystemTime) <= 604800000]]]";
    const APP_XPATH: &str = "*[System[Provider[@Name='Application Error'] and EventID=1000 and TimeCreated[timediff(@SystemTime) <= 604800000]]]";

    let deadline = Instant::now() + TOTAL_BUDGET;
    let mut entries = Vec::new();

    if let Some(xml) = run_wevtutil_query("System", SYSTEM_XPATH, 6, deadline) {
        entries.extend(parse_wevtutil_xml_output(&xml, "System"));
    }

    if Instant::now() < deadline
        && let Some(xml) = run_wevtutil_query("Application", APP_XPATH, 10, deadline)
    {
        entries.extend(
            parse_wevtutil_xml_output(&xml, "Application")
                .into_iter()
                .take(4),
        );
    }

    entries.truncate(10);
    entries
}

#[cfg(windows)]
fn run_wevtutil_query(
    channel: &str,
    xpath: &str,
    max_events: usize,
    deadline: std::time::Instant,
) -> Option<String> {
    use std::io::Read as _;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if Instant::now() >= deadline {
        return None;
    }

    let query_arg = format!("/q:{xpath}");
    let count_arg = format!("/c:{max_events}");

    let mut child = Command::new("wevtutil.exe")
        .args(["qe", channel, &query_arg, "/f:RenderedXml", &count_arg, "/rd:true"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .ok()?;

    // Drain stdout on a short-lived reader thread so large event payloads can never deadlock
    // on Windows pipe buffers while the main thread enforces the strict deadline.
    let mut stdout_pipe = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });

    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().ok()?;
                if !status.success() {
                    return None;
                }
                return Some(String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = reader.join();
                return None;
            }
        }
    }
}

/// Parses locale-independent `wevtutil qe ... /f:RenderedXml` (or `/f:xml`) output into
/// classified, username-redacted `EventLogEntry` records.
#[must_use]
pub fn parse_wevtutil_xml_output(xml: &str, default_channel: &str) -> Vec<EventLogEntry> {
    let mut entries = Vec::new();
    let mut cursor = xml;

    while let Some(start) = find_event_open_tag(cursor) {
        let after_start = &cursor[start..];
        let Some(end_rel) = after_start.find("</Event>") else {
            break;
        };
        let block = &after_start[..end_rel + "</Event>".len()];
        cursor = &after_start[end_rel + "</Event>".len()..];

        if let Some(entry) = parse_single_event_block(block, default_channel) {
            entries.push(entry);
        }
    }

    entries
}

fn find_event_open_tag(haystack: &str) -> Option<usize> {
    let mut offset = 0;
    while let Some(pos) = haystack[offset..].find("<Event") {
        let idx = offset + pos;
        let next = haystack.as_bytes().get(idx + "<Event".len()).copied();
        if matches!(next, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            return Some(idx);
        }
        offset = idx + "<Event".len();
    }
    None
}

fn parse_single_event_block(block: &str, default_channel: &str) -> Option<EventLogEntry> {
    let source = extract_tag_attr(block, "Provider", "Name")
        .map(|s| decode_xml_entities(&s))
        .unwrap_or_default();
    let event_id: u32 = extract_tag_text(block, "EventID")?
        .trim()
        .parse()
        .ok()?;
    let channel = extract_tag_text(block, "Channel")
        .map(|s| decode_xml_entities(s.trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_channel.to_string());
    let timestamp_utc = extract_tag_attr(block, "TimeCreated", "SystemTime")
        .map(|s| normalize_event_timestamp(s.trim()))
        .filter(|s| !s.is_empty());

    let message = extract_tag_text(block, "Message")
        .map(|s| collapse_whitespace(&decode_xml_entities(&s)))
        .filter(|s| !s.is_empty());
    let data_fields = extract_all_data_texts(block);
    let combined_text = match (&message, data_fields.is_empty()) {
        (Some(msg), false) => format!("{msg} {}", data_fields.join(" ")),
        (Some(msg), true) => msg.clone(),
        (None, false) => data_fields.join(" | "),
        (None, true) => String::new(),
    };

    let category = classify_event(&source, event_id, &combined_text)?;

    let raw_summary = match message {
        Some(msg) => msg,
        None if !data_fields.is_empty() => data_fields.join(" | "),
        None => format!("{category} (Event ID {event_id} from {source})"),
    };
    let redacted_summary = truncate_chars(&redact_sensitive_paths(&raw_summary), 220);
    let redacted_source = redact_sensitive_paths(&source);

    Some(EventLogEntry {
        category,
        log_name: channel,
        event_id,
        source: redacted_source,
        timestamp_utc,
        summary: redacted_summary,
    })
}

fn classify_event(source: &str, event_id: u32, combined_text: &str) -> Option<EventLogCategory> {
    if event_id == 4101 && source.eq_ignore_ascii_case("Display") {
        return Some(EventLogCategory::GpuDriverTdr);
    }
    if event_id == 2004
        && source.eq_ignore_ascii_case("Microsoft-Windows-Resource-Exhaustion-Detector")
    {
        return Some(EventLogCategory::CommitLimitOom);
    }
    if matches!(event_id, 18 | 19)
        && source.eq_ignore_ascii_case("Microsoft-Windows-WHEA-Logger")
    {
        return Some(EventLogCategory::WheaHardwareError);
    }
    if event_id == 1000
        && source.eq_ignore_ascii_case("Application Error")
        && is_minecraft_or_graphics_crash(combined_text)
    {
        return Some(EventLogCategory::GraphicsOrJvmCrash);
    }
    None
}

fn is_minecraft_or_graphics_crash(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const PATTERNS: &[&str] = &[
        "javaw.exe",
        "java.exe",
        "jvm.dll",
        "nvoglv64.dll",
        "nvoglv32.dll",
        "nvgpucomp64.dll",
        "atio6axx.dll",
        "amdvlk64.dll",
        "amdocl64.dll",
        "igxelpicd64.dll",
        "ig75icd64.dll",
        "ig9icd64.dll",
        "ig11icd64.dll",
        "igvk64.dll",
        "vulkan-1.dll",
        "opengl32.dll",
        "lwjgl",
        "glfw.dll",
        "openal.dll",
        "oneclient",
    ];
    PATTERNS.iter().any(|pat| lower.contains(pat))
}

fn extract_tag_attr(xml: &str, tag_name: &str, attr_name: &str) -> Option<String> {
    let needle = format!("<{tag_name}");
    let mut offset = 0;
    while let Some(pos) = xml[offset..].find(&needle) {
        let start = offset + pos + needle.len();
        let next = xml.as_bytes().get(start).copied();
        if !matches!(next, Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/')) {
            offset = start;
            continue;
        }
        let tag_end = xml[start..].find('>')?;
        let attrs = &xml[start..start + tag_end];
        if let Some(val) = parse_attr_value(attrs, attr_name) {
            return Some(val);
        }
        offset = start + tag_end;
    }
    None
}

fn parse_attr_value(attrs: &str, attr_name: &str) -> Option<String> {
    for quote in ['\'', '"'] {
        let pat = format!("{attr_name}={quote}");
        if let Some(pos) = attrs.find(&pat) {
            let val_start = pos + pat.len();
            if let Some(end_rel) = attrs[val_start..].find(quote) {
                return Some(attrs[val_start..val_start + end_rel].to_string());
            }
        }
    }
    None
}

fn extract_tag_text(xml: &str, tag_name: &str) -> Option<String> {
    let open_prefix = format!("<{tag_name}");
    let close_tag = format!("</{tag_name}>");
    let mut offset = 0;
    while let Some(pos) = xml[offset..].find(&open_prefix) {
        let after_name = offset + pos + open_prefix.len();
        let next = xml.as_bytes().get(after_name).copied();
        if !matches!(next, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/')) {
            offset = after_name;
            continue;
        }
        let gt_rel = xml[after_name..].find('>')?;
        let tag_header = &xml[after_name..after_name + gt_rel];
        if tag_header.trim_end().ends_with('/') {
            offset = after_name + gt_rel + 1;
            continue;
        }
        let body_start = after_name + gt_rel + 1;
        let close_rel = xml[body_start..].find(&close_tag)?;
        return Some(xml[body_start..body_start + close_rel].to_string());
    }
    None
}

fn extract_all_data_texts(xml: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut cursor = xml;
    while let Some(pos) = cursor.find("<Data") {
        let after = &cursor[pos + "<Data".len()..];
        let next = after.as_bytes().first().copied();
        if !matches!(next, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n' | b'/')) {
            cursor = after;
            continue;
        }
        let Some(gt_rel) = after.find('>') else {
            break;
        };
        let header = &after[..gt_rel];
        let rest = &after[gt_rel + 1..];
        if header.trim_end().ends_with('/') {
            cursor = rest;
            continue;
        }
        let Some(close_rel) = rest.find("</Data>") else {
            break;
        };
        let body = collapse_whitespace(&decode_xml_entities(&rest[..close_rel]));
        if !body.is_empty() {
            values.push(body);
        }
        cursor = &rest[close_rel + "</Data>".len()..];
    }
    values
}

fn decode_xml_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        if let Some(semi) = after_amp.find(';')
            && semi <= 10
        {
            let entity = &after_amp[..semi];
            let decoded = match entity {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => entity[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after_amp[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn normalize_event_timestamp(raw: &str) -> String {
    // Convert high-precision Windows ISO timestamp `2026-12-20T14:22:11.1234567Z` to `2026-12-20T14:22:11Z`.
    if let Some((head, tail)) = raw.split_once('.') {
        let suffix = if tail.ends_with('Z') || tail.ends_with('z') {
            "Z"
        } else {
            ""
        };
        return format!("{head}{suffix}");
    }
    raw.to_string()
}

fn collapse_whitespace(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    let mut out: String = input.chars().take(max_chars.saturating_sub(3)).collect();
    out.push_str("...");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_system_tdr_oom_whea_and_ignores_unrelated_events() {
        let xml = r#"
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'>
  <System>
    <Provider Name='Display'/>
    <EventID Qualifiers='0'>4101</EventID>
    <TimeCreated SystemTime='2026-12-20T15:04:05.9876543Z'/>
    <Channel>System</Channel>
  </System>
  <EventData>
    <Data>amdwddmg</Data>
  </EventData>
  <RenderingInfo Culture='en-US'>
    <Message>Display driver amdwddmg stopped responding and has successfully recovered.</Message>
  </RenderingInfo>
</Event>
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'>
  <System>
    <Provider Name='Microsoft-Windows-Resource-Exhaustion-Detector'/>
    <EventID>2004</EventID>
    <TimeCreated SystemTime='2026-12-20T14:10:00.0000000Z'/>
    <Channel>System</Channel>
  </System>
  <RenderingInfo Culture='en-US'>
    <Message>Windows successfully diagnosed a low virtual memory condition. The following programs consumed the most virtual memory: javaw.exe (9142 MB).</Message>
  </RenderingInfo>
</Event>
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'>
  <System>
    <Provider Name='Microsoft-Windows-WHEA-Logger'/>
    <EventID>19</EventID>
    <TimeCreated SystemTime='2026-12-19T08:00:00Z'/>
    <Channel>System</Channel>
  </System>
  <RenderingInfo Culture='en-US'>
    <Message>A corrected hardware error has occurred.</Message>
  </RenderingInfo>
</Event>
<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'>
  <System>
    <Provider Name='Kernel-General'/>
    <EventID>18</EventID>
    <TimeCreated SystemTime='2026-12-19T07:00:00Z'/>
    <Channel>System</Channel>
  </System>
  <RenderingInfo Culture='en-US'>
    <Message>Unrelated kernel message.</Message>
  </RenderingInfo>
</Event>
"#;

        let parsed = parse_wevtutil_xml_output(xml, "System");
        assert_eq!(parsed.len(), 3, "unrelated provider with EventID 18 must be ignored");
        assert_eq!(parsed[0].category, EventLogCategory::GpuDriverTdr);
        assert_eq!(parsed[0].event_id, 4101);
        assert_eq!(parsed[0].timestamp_utc.as_deref(), Some("2026-12-20T15:04:05Z"));
        assert!(parsed[0].summary.contains("amdwddmg"));

        assert_eq!(parsed[1].category, EventLogCategory::CommitLimitOom);
        assert_eq!(parsed[1].event_id, 2004);
        assert!(parsed[1].summary.contains("low virtual memory"));

        assert_eq!(parsed[2].category, EventLogCategory::WheaHardwareError);
        assert_eq!(parsed[2].event_id, 19);
    }

    #[test]
    fn filters_application_crashes_to_jvm_or_gpu_and_redacts_usernames() {
        let xml = r#"
<Event xmlns="http://schemas.microsoft.com/win/2004/08/events/event">
  <System>
    <Provider Name="Application Error"/>
    <EventID>1000</EventID>
    <TimeCreated SystemTime="2026-12-20T18:30:00.123Z"/>
    <Channel>Application</Channel>
  </System>
  <EventData>
    <Data Name="AppName">javaw.exe</Data>
    <Data Name="ModuleName">nvoglv64.dll</Data>
    <Data Name="AppPath">C:\Users\John Doe\AppData\Roaming\Polyfrost\java\bin\javaw.exe</Data>
  </EventData>
  <RenderingInfo Culture="en-US">
    <Message>Faulting application path: C:\Users\John Doe\AppData\Roaming\Polyfrost\java\bin\javaw.exe &amp; faulting module name: nvoglv64.dll</Message>
  </RenderingInfo>
</Event>
<Event xmlns="http://schemas.microsoft.com/win/2004/08/events/event">
  <System>
    <Provider Name="Application Error"/>
    <EventID>1000</EventID>
    <TimeCreated SystemTime="2026-12-20T18:20:00.123Z"/>
    <Channel>Application</Channel>
  </System>
  <EventData>
    <Data Name="AppName">notepad.exe</Data>
    <Data Name="ModuleName">ntdll.dll</Data>
  </EventData>
  <RenderingInfo Culture="en-US">
    <Message>Faulting application name: notepad.exe</Message>
  </RenderingInfo>
</Event>
"#;

        let parsed = parse_wevtutil_xml_output(xml, "Application");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].category, EventLogCategory::GraphicsOrJvmCrash);
        assert!(parsed[0].summary.contains("nvoglv64.dll"));
        assert!(parsed[0].summary.contains("& faulting module"));
        assert!(!parsed[0].summary.contains("John"));
        assert!(!parsed[0].summary.contains("Doe"));
        assert!(parsed[0].summary.contains(r"C:\Users\<USER>\AppData"));
    }
}
