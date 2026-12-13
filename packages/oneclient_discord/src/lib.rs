use std::net::IpAddr;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use discord_rich_presence::activity::{Activity, Assets, Button, Timestamps};
use discord_rich_presence::{DiscordIpc, DiscordIpcClient};

use oneclient_common::constants::DISCORD_CLIENT_ID;

const RECONNECT_BACKOFF: Duration = Duration::from_secs(60);

const IDLE_POLL: Duration = Duration::from_secs(3600);

const LARGE_IMAGE: &str = "oneclient";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RpcStrings {
    pub idle_details: String,
    pub playing_details: String,
    pub server_details: String,
    pub multiplayer_details: String,
    pub idle_state: String,
    pub website_button: String,
}

/// Shown until the app pushes its locale
impl Default for RpcStrings {
    fn default() -> Self {
        Self {
            idle_details: "Idle".into(),
            playing_details: "Playing Minecraft".into(),
            server_details: "Playing on %s".into(),
            multiplayer_details: "Playing Multiplayer".into(),
            idle_state: "In the launcher".into(),
            website_button: "Website".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Presence {
    #[default]
    Idle,
    Playing {
        cluster: String,
        mc_version: String,
        location: Option<Location>,
    },
}

impl Presence {
    fn same_session(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Idle, Self::Idle) => true,
            (
                Self::Playing {
                    cluster,
                    mc_version,
                    ..
                },
                Self::Playing {
                    cluster: other_cluster,
                    mc_version: other_version,
                    ..
                },
            ) => cluster == other_cluster && mc_version == other_version,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Location {
    Multiplayer,
    Server(String),
}

const PRIVATE_SUFFIXES: &[&str] = &[
    "local",
    "lan",
    "home",
    "internal",
    "localhost",
    "localdomain",
    "intranet",
    "corp",
    "private",
    "arpa",
    "test",
    "invalid",
    "example",
];

impl Location {
    pub fn server(address: &str) -> Self {
        public_host(address).map_or(Self::Multiplayer, Self::Server)
    }
}

fn public_host(address: &str) -> Option<String> {
    let address = address.trim();
    let host = match address.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') && port.parse::<u16>().is_ok() => host,
        Some(_) => return None,
        None => address,
    };
    let host = host.trim_end_matches('.').to_ascii_lowercase();

    if host.is_empty() || host.len() > 253 || host.parse::<IpAddr>().is_ok() {
        return None;
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return None;
    }
    let (_, tld) = host.rsplit_once('.')?;
    if !tld.bytes().any(|b| b.is_ascii_alphabetic()) || PRIVATE_SUFFIXES.contains(&tld) {
        return None;
    }

    Some(host)
}

const MAX_DETAILS_CHARS: usize = 128;

fn server_details(strings: &RpcStrings, host: &str) -> String {
    let details = strings.server_details.replacen("%s", host, 1);
    if details.chars().count() > MAX_DETAILS_CHARS {
        strings.multiplayer_details.clone()
    } else {
        details
    }
}

enum Command {
    SetPresence(Presence),
    SetLocation(Presence),
    SetStrings(RpcStrings),
    SetEnabled(bool),
    SetShowServer(bool),
    Shutdown,
}

#[derive(Clone)]
pub struct DiscordRpc {
    tx: Sender<Command>,
}

impl DiscordRpc {
    pub fn spawn(enabled: bool) -> Self {
        let (tx, rx) = mpsc::channel();

        std::thread::Builder::new()
            .name("discord-rpc".to_owned())
            .spawn(move || Worker::new(enabled).run(&rx))
            .expect("failed to spawn the Discord RPC thread");

        Self { tx }
    }

    pub fn set_presence(&self, presence: Presence) {
        self.send(Command::SetPresence(presence));
    }

    pub fn set_location(&self, presence: Presence) {
        self.send(Command::SetLocation(presence));
    }

    pub fn set_strings(&self, strings: RpcStrings) {
        self.send(Command::SetStrings(strings));
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.send(Command::SetEnabled(enabled));
    }

    pub fn set_show_server(&self, show: bool) {
        self.send(Command::SetShowServer(show));
    }

    pub fn shutdown(&self) {
        self.send(Command::Shutdown);
    }

    fn send(&self, command: Command) {
        if self.tx.send(command).is_err() {
            tracing::debug!("Discord RPC worker is gone; dropping command");
        }
    }
}

struct Worker {
    client: DiscordIpcClient,
    enabled: bool,
    show_server: bool,
    connected: bool,
    ever_connected: bool,
    presence: Presence,
    strings: RpcStrings,
    presence_since: i64,
    next_attempt: Instant,
}

impl Worker {
    fn new(enabled: bool) -> Self {
        Self {
            client: DiscordIpcClient::new(DISCORD_CLIENT_ID),
            enabled,
            show_server: false,
            connected: false,
            ever_connected: false,
            presence: Presence::Idle,
            strings: RpcStrings::default(),
            presence_since: chrono::Utc::now().timestamp(),
            next_attempt: Instant::now(),
        }
    }

    fn run(mut self, rx: &mpsc::Receiver<Command>) {
        self.publish();

        loop {
            match rx.recv_timeout(self.poll_interval()) {
                Ok(Command::SetPresence(presence)) => self.set_presence(presence),
                Ok(Command::SetLocation(presence)) => self.set_location(presence),
                Ok(Command::SetStrings(strings)) => self.set_strings(strings),
                Ok(Command::SetEnabled(enabled)) => self.set_enabled(enabled),
                Ok(Command::SetShowServer(show)) => self.set_show_server(show),
                Ok(Command::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => self.publish(),
            }
        }

        self.disconnect();
    }

    fn poll_interval(&self) -> Duration {
        if !self.enabled || self.connected {
            return IDLE_POLL;
        }

        self.next_attempt
            .saturating_duration_since(Instant::now())
            .max(Duration::from_millis(100))
    }

    fn set_presence(&mut self, presence: Presence) {
        if self.presence == presence {
            return;
        }

        let same_session = self.presence.same_session(&presence);
        if !same_session {
            self.presence_since = chrono::Utc::now().timestamp();
        }
        self.presence = presence;
        if same_session && !self.show_server {
            return;
        }
        self.publish();
    }

    fn set_location(&mut self, presence: Presence) {
        if !self.presence.same_session(&presence) {
            return;
        }
        if self.show_server {
            self.set_presence(presence);
        } else {
            self.presence = presence;
        }
    }

    fn set_strings(&mut self, strings: RpcStrings) {
        if self.strings == strings {
            return;
        }

        self.strings = strings;
        self.publish();
    }

    fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }

        self.enabled = enabled;

        if enabled {
            self.next_attempt = Instant::now();
            self.publish();
        } else {
            self.disconnect();
        }
    }

    fn set_show_server(&mut self, show: bool) {
        if self.show_server == show {
            return;
        }

        self.show_server = show;
        if matches!(
            self.presence,
            Presence::Playing {
                location: Some(_),
                ..
            }
        ) {
            self.publish();
        }
    }

    fn publish(&mut self) {
        if !self.enabled || !self.ensure_connected() {
            return;
        }

        let details = match &self.presence {
            Presence::Idle => self.strings.idle_details.clone(),
            Presence::Playing { location, .. } => match location {
                Some(Location::Multiplayer) if self.show_server => {
                    self.strings.multiplayer_details.clone()
                }
                Some(Location::Server(host)) if self.show_server => {
                    server_details(&self.strings, host)
                }
                _ => self.strings.playing_details.clone(),
            },
        };
        let state = match &self.presence {
            Presence::Idle => self.strings.idle_state.clone(),
            Presence::Playing {
                cluster,
                mc_version,
                ..
            } => format!("{cluster} ({mc_version})"),
        };

        let activity = Activity::new()
            .details(&details)
            .state(&state)
            .timestamps(Timestamps::new().start(self.presence_since))
            .assets(
                Assets::new()
                    .large_image(LARGE_IMAGE)
                    .large_text("OneClient"),
            )
            .buttons(vec![Button::new(
                self.strings.website_button.as_str(),
                "https://polyfrost.org/",
            )]);

        if let Err(err) = self.client.set_activity(activity) {
            tracing::warn!("Discord RPC set_activity failed: {err}");
            self.drop_connection();
        }
    }

    fn ensure_connected(&mut self) -> bool {
        if self.connected {
            return true;
        }

        if Instant::now() < self.next_attempt {
            return false;
        }
        self.next_attempt = Instant::now() + RECONNECT_BACKOFF;

        let result = if self.ever_connected {
            self.client.reconnect()
        } else {
            self.client.connect()
        };

        match result {
            Ok(()) => {
                tracing::info!("Discord RPC connected");
                self.connected = true;
                self.ever_connected = true;
                true
            }
            Err(err) => {
                tracing::debug!("Discord RPC connect failed (is Discord running?): {err}");
                false
            }
        }
    }

    fn drop_connection(&mut self) {
        self.connected = false;
        self.next_attempt = Instant::now() + RECONNECT_BACKOFF;
    }

    fn disconnect(&mut self) {
        if !self.connected {
            return;
        }

        let _ = self.client.clear_activity();
        let _ = self.client.close();
        self.connected = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_hosts_drop_the_port() {
        let hypixel = Location::Server("mc.hypixel.net".into());
        assert_eq!(Location::server("mc.hypixel.net"), hypixel);
        assert_eq!(Location::server(" MC.Hypixel.NET.:25565 "), hypixel);
    }

    #[test]
    fn ip_literals_and_private_hosts_show_as_multiplayer() {
        for address in [
            "127.0.0.1",
            "192.168.1.20:25565",
            "203.0.113.5",
            "[::1]:25565",
            "::1",
            "2001:db8::1",
            "localhost",
            "localhost:25565",
            "myserver",
            "box.local",
            "mc.lan",
            "nas.home.arpa",
            "1.2.3",
            "",
            "bad host.com",
            "host.com:notaport",
            "café.example.com",
        ] {
            assert_eq!(
                Location::server(address),
                Location::Multiplayer,
                "{address}"
            );
        }
    }

    #[test]
    fn overlong_server_details_fall_back_to_multiplayer() {
        let strings = RpcStrings::default();
        assert_eq!(
            server_details(&strings, "mc.hypixel.net"),
            "Playing on mc.hypixel.net"
        );

        let host = format!("{}.com", "a".repeat(120));
        assert_eq!(Location::server(&host), Location::Server(host.clone()));
        assert_eq!(server_details(&strings, &host), strings.multiplayer_details);
    }

    #[test]
    fn changing_server_keeps_the_session() {
        let playing = |location| Presence::Playing {
            cluster: "A".into(),
            mc_version: "1.21.11".into(),
            location,
        };
        assert!(playing(None).same_session(&playing(Some(Location::Multiplayer))));
        assert!(!playing(None).same_session(&Presence::Idle));
    }

    #[test]
    fn locations_only_update_the_shown_game() {
        let playing = |cluster: &str, location| Presence::Playing {
            cluster: cluster.into(),
            mc_version: "1.21.11".into(),
            location,
        };
        let mut worker = Worker::new(false);
        worker.set_presence(playing("A", None));
        worker.presence_since = 0;

        worker.set_location(playing("B", Some(Location::Multiplayer)));
        worker.set_location(playing("B", None));
        assert_eq!(worker.presence, playing("A", None));

        let hypixel = Some(Location::Server("mc.hypixel.net".into()));
        worker.set_location(playing("A", hypixel.clone()));
        assert_eq!(worker.presence, playing("A", hypixel.clone()));
        assert_eq!(worker.presence_since, 0);

        worker.set_show_server(true);
        worker.set_location(playing("B", Some(Location::Multiplayer)));
        assert_eq!(worker.presence, playing("A", hypixel.clone()));

        worker.set_location(playing("A", None));
        assert_eq!(worker.presence, playing("A", None));
        assert_eq!(worker.presence_since, 0);
    }
}
