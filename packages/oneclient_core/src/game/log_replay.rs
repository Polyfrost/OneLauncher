//! Minecraft logs a bare local wall-clock time (`[12:29:00]`) no date no
//! offset Absolute timestamps must be rebuilt by anchoring at the session
//! start and walking forward

use std::io::BufRead;

use chrono::{DateTime, Local, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};

use super::session::{ServerJoin, parse_server_join};

/// A backwards jump larger than this means the clock wrapped past midnight
/// rather than lines merely arriving out of order between threads
const ROLLOVER_SLACK_SECS: i64 = 12 * 60 * 60;

/// Absent any of these the span is closed by the next join or the session end
/// so a missing marker costs accuracy never correctness
const LEAVE_MARKERS: &[&str] = &[
    "Stopping!",
    "Connection lost",
    "Lost connection to server",
    "Client disconnected with reason",
    "Disconnected from server",
    "Couldn't connect to server",
    "Starting integrated minecraft server",
];

/// Clean-shutdown marker its timestamp is the truest exit time available
const STOP_MARKER: &str = "Stopping!";

pub(crate) fn parse_log_time(line: &str) -> Option<NaiveTime> {
    let stamp = line.strip_prefix('[')?.split(']').next()?.trim();

    // `%.f` also matches an empty fraction covering both `[12:29:00]` and
    // `[12:29:00.123]`
    if let Ok(time) = NaiveTime::parse_from_str(stamp, "%H:%M:%S%.f") {
        return Some(time);
    }

    // Some pack-shipped log4j configs prepend the date
    for fmt in ["%Y-%m-%d %H:%M:%S%.f", "%d.%m.%Y %H:%M:%S%.f"] {
        if let Ok(dt) = NaiveDateTime::parse_from_str(stamp, fmt) {
            return Some(dt.time());
        }
    }

    None
}

pub(crate) fn is_leave_marker(line: &str) -> bool {
    !line.contains("[CHAT]") && LEAVE_MARKERS.iter().any(|marker| line.contains(marker))
}

fn local_to_utc(date: NaiveDate, time: NaiveTime) -> DateTime<Utc> {
    let naive = NaiveDateTime::new(date, time);
    match Local.from_local_datetime(&naive) {
        LocalResult::Single(dt) => dt.with_timezone(&Utc),
        // DST end the time happens twice the first fits a forward-walking log
        LocalResult::Ambiguous(first, _) => first.with_timezone(&Utc),
        // DST start this time never existed so step over the gap rather than
        // reading it as UTC which would be off by the zone's whole offset
        LocalResult::None => Local
            .from_local_datetime(&(naive + chrono::Duration::hours(1)))
            .earliest()
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|| Utc.from_utc_datetime(&naive)),
    }
}

/// Turns bare times into absolute instants advancing the date on wrap
pub(crate) struct LogClock {
    date: NaiveDate,
    /// High-water mark not the previous line threads interleave so a line
    /// may legitimately sit behind the one before it
    peak: NaiveTime,
}

impl LogClock {
    pub(crate) fn new(anchor: DateTime<Utc>) -> Self {
        let local = anchor.with_timezone(&Local).naive_local();
        Self {
            date: local.date(),
            peak: local.time(),
        }
    }

    pub(crate) fn absolute(&mut self, time: NaiveTime) -> DateTime<Utc> {
        let behind = self.peak.signed_duration_since(time).num_seconds();
        if behind > ROLLOVER_SLACK_SECS {
            self.date = self.date.succ_opt().unwrap_or(self.date);
            self.peak = time;
        } else if time > self.peak {
            self.peak = time;
        }
        local_to_utc(self.date, time)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ServerSpan {
    pub host: String,
    pub port: Option<u16>,
    pub joined_at: DateTime<Utc>,
    pub disconnected_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct LogReplay {
    /// Timestamp of the last line carrying one a lower bound on the exit
    pub last_activity: Option<DateTime<Utc>>,
    pub stopped_at: Option<DateTime<Utc>>,
    pub servers: Vec<ServerSpan>,
    pub superseded_spans: usize,
}

pub(crate) fn replay(mut reader: impl BufRead, started_at: DateTime<Utc>) -> LogReplay {
    let mut clock = LogClock::new(started_at);
    let mut out = LogReplay::default();
    let mut confirmed_joins = false;
    // Timestamps appear only on the first line of a multi-line entry so carry
    // the last one forward
    let mut now = started_at;
    let mut raw = Vec::new();

    loop {
        raw.clear();
        if !matches!(reader.read_until(b'\n', &mut raw), Ok(read) if read > 0) {
            break;
        }
        let text = String::from_utf8_lossy(&raw);
        let line = text.trim_end_matches(['\n', '\r']);

        if let Some(time) = parse_log_time(line) {
            now = clock.absolute(time);
            out.last_activity = Some(now);
        }

        if let Some(ServerJoin {
            host,
            port,
            confirmed,
        }) = parse_server_join(line)
        {
            if confirmed && !confirmed_joins {
                confirmed_joins = true;
                out.superseded_spans = out.servers.len();
                out.servers.clear();
            } else if confirmed_joins && !confirmed {
                continue;
            }
            close_open_span(&mut out, now);
            out.servers.push(ServerSpan {
                host,
                port,
                joined_at: now,
                disconnected_at: None,
            });
            continue;
        }

        if is_leave_marker(line) {
            close_open_span(&mut out, now);
        }

        if line.contains(STOP_MARKER) && !line.contains("[CHAT]") {
            out.stopped_at = Some(now);
        }
    }

    out
}

fn close_open_span(replay: &mut LogReplay, at: DateTime<Utc>) {
    if let Some(open) = replay
        .servers
        .iter_mut()
        .rev()
        .find(|span| span.disconnected_at.is_none())
    {
        open.disconnected_at = Some(at.max(open.joined_at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn anchor() -> DateTime<Utc> {
        Local
            .with_ymd_and_hms(2026, 7, 16, 12, 0, 0)
            .unwrap()
            .with_timezone(&Utc)
    }

    fn local_at(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        Local
            .with_ymd_and_hms(2026, 7, 16, h, m, s)
            .unwrap()
            .with_timezone(&Utc)
    }

    #[test]
    fn parses_plain_and_fractional_times() {
        assert_eq!(
            parse_log_time("[12:29:00] [Client thread/INFO]: Setting user: Lynith"),
            NaiveTime::from_hms_opt(12, 29, 0)
        );
        assert_eq!(
            parse_log_time("[12:29:00.123] [Render thread/INFO]: hi"),
            NaiveTime::from_hms_milli_opt(12, 29, 0, 123)
        );
    }

    #[test]
    fn parses_dated_stamp() {
        assert_eq!(
            parse_log_time("[2026-07-16 12:29:00] [Render thread/INFO]: hi"),
            NaiveTime::from_hms_opt(12, 29, 0)
        );
    }

    #[test]
    fn ignores_untimestamped_lines() {
        assert!(parse_log_time("\tat net.minecraft.Foo.bar(Foo.java:12)").is_none());
        assert!(parse_log_time("[Render thread/INFO]: no time here").is_none());
    }

    #[test]
    fn clock_keeps_same_day_while_moving_forward() {
        let mut clock = LogClock::new(anchor());
        let at = clock.absolute(NaiveTime::from_hms_opt(12, 30, 0).unwrap());
        assert_eq!(at, local_at(12, 30, 0));
    }

    #[test]
    fn clock_rolls_over_midnight() {
        let mut clock = LogClock::new(anchor());
        clock.absolute(NaiveTime::from_hms_opt(23, 59, 0).unwrap());
        let at = clock.absolute(NaiveTime::from_hms_opt(0, 1, 0).unwrap());
        assert_eq!(
            at,
            local_at(12, 0, 0) + Duration::hours(12) + Duration::minutes(1)
        );
    }

    #[test]
    fn clock_tolerates_out_of_order_threads() {
        let mut clock = LogClock::new(anchor());
        clock.absolute(NaiveTime::from_hms_opt(12, 29, 8).unwrap());
        // A second thread's line lands a second late this must not add a day
        let at = clock.absolute(NaiveTime::from_hms_opt(12, 29, 7).unwrap());
        assert_eq!(at, local_at(12, 29, 7));
    }

    #[test]
    fn replays_server_span_closed_by_quit() {
        let log = "\
[12:29:00] [Client thread/INFO]: Setting user: Lynith
[12:30:00] [Render thread/INFO]: Joined multiplayer server mc.hypixel.net, 25565
[12:45:00] [Client thread/INFO]: Stopping!
";
        let out = replay(log.as_bytes(), anchor());
        assert_eq!(out.servers.len(), 1);
        let span = &out.servers[0];
        assert_eq!(span.host, "mc.hypixel.net");
        assert_eq!(span.port, Some(25565));
        assert_eq!(span.joined_at, local_at(12, 30, 0));
        assert_eq!(span.disconnected_at, Some(local_at(12, 45, 0)));
        assert_eq!(out.stopped_at, Some(local_at(12, 45, 0)));
        assert_eq!(out.last_activity, Some(local_at(12, 45, 0)));
    }

    #[test]
    fn connecting_line_and_renderer_reload_do_not_touch_span() {
        let log = "\
[12:30:00] [Render thread/INFO]: Joined multiplayer server a.example.com, 25565
[12:30:05] [Render thread/INFO]: Connecting to b.example.com, 25565
[12:30:06] [Render thread/INFO]: Stopping worker threads
[12:30:07] [Render thread/INFO]: Started 2 worker threads
[12:40:00] [Render thread/INFO]: Disconnected from server
";
        let out = replay(log.as_bytes(), anchor());
        assert_eq!(out.servers.len(), 1);
        assert_eq!(out.servers[0].host, "a.example.com");
        assert_eq!(out.servers[0].disconnected_at, Some(local_at(12, 40, 0)));
    }

    #[test]
    fn a_log_without_confirmed_joins_times_the_connect_lines() {
        let log = "\
[12:30:00] [Render thread/INFO]: Connecting to a.example.com, 25565
[12:30:05] [Render thread/INFO]: Stopping worker threads
[12:30:06] [Render thread/INFO]: Started 2 worker threads
[12:40:00] [Render thread/INFO]: Connecting to b.example.com, 25566
[12:45:00] [Server thread/INFO]: Starting integrated minecraft server version 1.21.11
[12:46:00] [Render thread/INFO]: Connecting to c.example.com, 25565
[12:50:00] [Render thread/INFO]: Stopping!
";
        let out = replay(log.as_bytes(), anchor());
        let spans: Vec<_> = out
            .servers
            .iter()
            .map(|s| (s.host.as_str(), s.joined_at, s.disconnected_at))
            .collect();
        assert_eq!(
            spans,
            [
                (
                    "a.example.com",
                    local_at(12, 30, 0),
                    Some(local_at(12, 40, 0))
                ),
                (
                    "b.example.com",
                    local_at(12, 40, 0),
                    Some(local_at(12, 45, 0))
                ),
                (
                    "c.example.com",
                    local_at(12, 46, 0),
                    Some(local_at(12, 50, 0))
                ),
            ]
        );
    }

    #[test]
    fn a_confirmed_join_replaces_connect_lines_before_it() {
        let log = "\
[12:30:00] [Render thread/INFO]: Connecting to cancelled.example.com, 25565
[12:31:00] [Render thread/INFO]: Connecting to a.example.com, 25565
[12:31:02] [Render thread/INFO]: Joined multiplayer server a.example.com, 25565
[12:40:00] [Render thread/INFO]: Disconnected from server
[12:41:00] [Render thread/INFO]: Connecting to cancelled.example.com, 25565
";
        let out = replay(log.as_bytes(), anchor());
        assert_eq!(out.servers.len(), 1);
        assert_eq!(out.servers[0].host, "a.example.com");
        assert_eq!(out.servers[0].joined_at, local_at(12, 31, 2));
        assert_eq!(out.servers[0].disconnected_at, Some(local_at(12, 40, 0)));
    }

    #[test]
    fn chat_cannot_end_a_span() {
        assert!(!is_leave_marker(
            "[12:40:00] [Render thread/INFO]: [CHAT] <Bob> Connection lost"
        ));
    }

    #[test]
    fn consecutive_joins_close_previous_span() {
        let log = "\
[12:30:00] [Render thread/INFO]: Joined multiplayer server a.example.com, 25565
[12:40:00] [Render thread/INFO]: Joined multiplayer server b.example.com, 25566
";
        let out = replay(log.as_bytes(), anchor());
        assert_eq!(out.servers.len(), 2);
        assert_eq!(out.servers[0].disconnected_at, Some(local_at(12, 40, 0)));
        assert_eq!(out.servers[1].disconnected_at, None);
    }

    #[test]
    fn span_left_open_when_log_just_stops() {
        let log =
            "[12:30:00] [Render thread/INFO]: Joined multiplayer server a.example.com, 25565\n";
        let out = replay(log.as_bytes(), anchor());
        assert_eq!(out.servers[0].disconnected_at, None);
        assert_eq!(out.stopped_at, None);
        assert_eq!(out.last_activity, Some(local_at(12, 30, 0)));
    }

    #[test]
    fn crash_without_stop_marker_reports_last_activity() {
        let log = "\
[12:30:00] [Render thread/INFO]: Joined multiplayer server a.example.com, 25565
[12:31:00] [Render thread/ERROR]: Encountered an unexpected exception
\tat net.minecraft.Foo.bar(Foo.java:12)
";
        let out = replay(log.as_bytes(), anchor());
        assert_eq!(out.stopped_at, None);
        assert_eq!(out.last_activity, Some(local_at(12, 31, 0)));
    }

    #[test]
    fn empty_log_yields_nothing() {
        let out = replay(&b""[..], anchor());
        assert!(out.servers.is_empty());
        assert!(out.last_activity.is_none());
        assert!(out.stopped_at.is_none());
    }

    #[test]
    fn reads_crlf_and_invalid_utf8_lines() {
        let log =
            b"[12:30:00] [Render thread/INFO]: Joined multiplayer server a.example.com, 25565\r\n\
[12:31:00] [Render thread/INFO]: bad \xff byte\r\n\
[12:45:00] [Client thread/INFO]: Stopping!\r\n";
        let out = replay(&log[..], anchor());
        assert_eq!(out.servers[0].port, Some(25565));
        assert_eq!(out.servers[0].disconnected_at, Some(local_at(12, 45, 0)));
        assert_eq!(out.stopped_at, Some(local_at(12, 45, 0)));
    }
}
