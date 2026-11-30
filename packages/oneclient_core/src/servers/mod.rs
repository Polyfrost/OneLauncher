mod backups;
mod install;
mod mods;
mod players;
mod properties;
mod store;

use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use backups::{
    BackupInfo, create_backup, create_backup_if, is_own_backup, list_backups, reset_world, restore_backup, world_folders,
    world_has_links, world_name,
};
pub use install::{
    ImportGuess, PackInfo, Progress, copy_from_instance, detect_import, download_pack,
    add_blocked_files, install_server, java_for, pack_icon, platform_available,
    read_pack, step_line,
    supports_loader, unpack_pack, use_custom_jar,
};
pub use mods::{
    InstallNotes, ManualDownload, MigrationNotes, ModSource, ModUpdate, ServerMod, add_mods, check_mod_updates, find_sources, install_mod, list_mods,
    migrate_mods, plugin_builds, record_found, record_sources, set_mod_enabled,
};
pub use players::{
    ListedPlayer, add_to_list, ensure_lists, list_file, read_list, remove_from_list,
};
pub use properties::Properties;
pub use store::{
    DEFAULT_MEMORY_MB, DEFAULT_PORT, LocalServer, META_FILE, PID_FILE, Platform, ServerKind, accept_eula,
    allocate_id, check_port, clear_pid, delete_server, free_port, kill_orphan, list_servers, load_server,
    save_server, server_dir, servers_root, write_pid,
};
pub use crate::storage::dir_size;

use crate::state::LauncherState;
use crate::{LauncherError, LauncherResult};

pub const ICON_FILE: &str = "server-icon.png";

static IN_USE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[derive(Debug)]
pub struct InUse(());

impl InUse {
    pub fn begin(state: &LauncherState) -> LauncherResult<Self> {
        let guard = Self::claim();
        match crate::relocate::moving(state) {
            Some(reason) => Err(LauncherError::Server(reason)),
            None => Ok(guard),
        }
    }

    fn claim() -> Self {
        IN_USE.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(())
    }
}

impl Drop for InUse {
    fn drop(&mut self) {
        IN_USE.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[must_use]
pub fn in_use() -> bool {
    IN_USE.load(std::sync::atomic::Ordering::SeqCst) > 0
}

async fn java_args(server: &LocalServer, java: &Path) -> Vec<String> {
    let custom = oneclient_mc::split_custom_args(&server.jvm_args);
    if !server.performance_flags {
        return custom;
    }
    let found = match oneclient_java::check_headless_java_runtime(java.display().to_string()).await {
        Ok(info) => info.major().map(|major| (major, info.os_arch)),
        Err(err) => Err(err),
    };
    match found {
        Ok((major, arch)) => oneclient_mc::with_server_performance_flags(
            custom,
            major,
            &arch,
            std::env::consts::OS,
            server.memory_mb,
        ),
        Err(err) => {
            tracing::warn!(%err, "could not inspect the server's Java, starting without performance flags");
            custom
        }
    }
}

/// The full `java ...` command, stdio piped so the console can read and type into it
pub async fn server_command(
    state: &Arc<LauncherState>,
    server: &LocalServer,
) -> LauncherResult<tokio::process::Command> {
    if !server.installed() {
        return Err(LauncherError::Server("the server is not installed".into()));
    }
    let dir = server.dir()?;
    let java = java_for(state, server).await?;
    let args = java_args(server, &java).await;
    let mut command = tokio::process::Command::new(java);
    command
        .arg(format!("-Xmx{}M", server.memory_mb))
        .args(
            server
                .performance_flags
                .then(|| format!("-Xms{}M", server.memory_mb)),
        )
        .args(args)
        .args(&server.launch)
        .current_dir(&dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false);
    oneclient_common::process::no_window(command.as_std_mut());
    oneclient_common::process::strip_appimage_env(command.as_std_mut());
    #[cfg(unix)]
    command.process_group(0);
    Ok(command)
}

/// Scales any picked image down to the 64x64 PNG the Multiplayer list shows
pub async fn set_icon(dir: &Path, source: PathBuf) -> LauncherResult<()> {
    set_icon_bytes(dir, tokio::fs::read(source).await?).await
}

pub async fn set_icon_bytes(dir: &Path, bytes: Vec<u8>) -> LauncherResult<()> {
    let target = dir.join(ICON_FILE);
    tokio::task::spawn_blocking(move || {
        image::load_from_memory(&bytes)
            .and_then(|img| {
                img.resize_to_fill(64, 64, image::imageops::FilterType::Lanczos3)
                    .save_with_format(&target, image::ImageFormat::Png)
            })
            .map_err(|e| LauncherError::Server(e.to_string()))
    })
    .await
    .map_err(|e| LauncherError::Server(e.to_string()))?
}

pub async fn seed_icon(dir: &Path, bytes: Vec<u8>) -> LauncherResult<()> {
    if tokio::fs::try_exists(dir.join(ICON_FILE)).await? {
        return Ok(());
    }
    set_icon_bytes(dir, bytes).await
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reachability {
    pub address: String,
    pub online: bool,
}

pub async fn check_reachable(state: &LauncherState, port: u16) -> LauncherResult<Reachability> {
    #[derive(serde::Deserialize)]
    struct PublicIp {
        ip: String,
    }
    #[derive(serde::Deserialize)]
    struct PortCheck {
        #[serde(default)]
        check: Vec<PortStatus>,
    }
    #[derive(serde::Deserialize)]
    struct PortStatus {
        port: u16,
        status: bool,
    }
    let ip: PublicIp = install::get_json(state, "https://api.ipify.org?format=json").await?;
    let mut request = reqwest::Request::new(
        reqwest::Method::POST,
        "https://portchecker.io/api/v1/query".parse()?,
    );
    request.headers_mut().insert(
        reqwest::header::CONTENT_TYPE,
        reqwest::header::HeaderValue::from_static("application/json"),
    );
    *request.body_mut() =
        Some(serde_json::to_vec(&serde_json::json!({ "host": ip.ip, "ports": [port] }))?.into());
    let result: PortCheck = state.services.requester.send_as(request).await?;
    Ok(Reachability {
        address: format!("{}:{port}", ip.ip),
        online: result.check.iter().any(|c| c.port == port && c.status),
    })
}

fn version_at_least(mc_version: &str, major: u32, minor: u32) -> bool {
    oneclient_common::parse_mc_version(mc_version)
        .is_none_or(|v| (v.major, v.minor.unwrap_or(0)) >= (major, minor))
}

#[must_use]
pub fn json_lists(mc_version: &str) -> bool {
    version_at_least(mc_version, 7, 6)
}

#[must_use]
pub fn named_modes(mc_version: &str) -> bool {
    version_at_least(mc_version, 14, 0)
}

#[must_use]
pub fn has_simulation_distance(mc_version: &str) -> bool {
    version_at_least(mc_version, 18, 0)
}

/// The address other machines on the network reach this one by, no packet is sent
#[must_use]
pub fn lan_ip() -> Option<std::net::IpAddr> {
    static CACHE: std::sync::Mutex<Option<(std::time::Instant, Option<std::net::IpAddr>)>> =
        std::sync::Mutex::new(None);
    let mut cache = CACHE.lock().unwrap();
    if let Some((at, ip)) = *cache
        && at.elapsed() < std::time::Duration::from_secs(30)
    {
        return ip;
    }
    let ip = probe_lan_ip();
    *cache = Some((std::time::Instant::now(), ip));
    ip
}

fn probe_lan_ip() -> Option<std::net::IpAddr> {
    routed_ip().or_else(interface_ip)
}

fn interface_ip() -> Option<std::net::IpAddr> {
    let networks = sysinfo::Networks::new_with_refreshed_list();
    let found = networks
        .iter()
        .filter(|(_, data)| data.operational_state() == sysinfo::InterfaceOperationalState::Up)
        .flat_map(|(name, data)| {
            data.ip_networks()
                .iter()
                .map(move |net| (name.as_str(), net.addr))
        });
    pick_lan_ip(found)
}

const VIRTUAL_INTERFACES: [&str; 11] = [
    "docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "bridge", "utun", "tun", "tap",
    "vethernet",
];

fn pick_lan_ip<'a>(
    found: impl Iterator<Item = (&'a str, std::net::IpAddr)>,
) -> Option<std::net::IpAddr> {
    found
        .filter_map(|(name, ip)| match ip {
            std::net::IpAddr::V4(v4) if v4.is_private() || v4.is_link_local() => {
                let lower = name.to_lowercase();
                let is_virtual = VIRTUAL_INTERFACES.iter().any(|v| lower.starts_with(v));
                Some((v4.is_link_local(), is_virtual, lower, v4))
            }
            _ => None,
        })
        .min()
        .map(|(.., ip)| ip.into())
}

fn routed_ip() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    socket.connect("192.0.2.1:80").ok()?;
    Some(socket.local_addr().ok()?.ip()).filter(|ip| !ip.is_loopback() && !ip.is_unspecified())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn seeding_an_icon_never_replaces_one() {
        let tmp = polyio::tempdir().await.expect("dir");
        let dir = tmp.dir_path();
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let png = png.into_inner();

        seed_icon(dir, png.clone()).await.unwrap();
        assert!(dir.join(ICON_FILE).is_file());
        tokio::fs::write(dir.join(ICON_FILE), b"imported").await.unwrap();
        seed_icon(dir, png).await.unwrap();
        assert_eq!(tokio::fs::read(dir.join(ICON_FILE)).await.unwrap(), b"imported");
    }

    #[test]
    fn the_lan_address_prefers_real_private_interfaces() {
        let pick = |found: &[(&str, &str)]| {
            pick_lan_ip(found.iter().map(|(name, ip)| (*name, ip.parse().unwrap())))
                .map(|ip| ip.to_string())
        };
        let lan = [
            ("docker0", "172.17.0.1"),
            ("wlan0", "192.168.1.9"),
            ("eth0", "169.254.3.4"),
            ("eth0", "fe80::1"),
        ];
        assert_eq!(pick(&lan).as_deref(), Some("192.168.1.9"));
        assert_eq!(pick(&lan[2..]).as_deref(), Some("169.254.3.4"));
        assert_eq!(pick(&lan[..1]).as_deref(), Some("172.17.0.1"));
        assert_eq!(pick(&[("lo", "127.0.0.1"), ("eth0", "8.8.8.8")]), None);
    }

    #[test]
    fn servers_in_use_are_counted_until_their_guard_drops() {
        let guard = InUse::claim();
        assert!(in_use());
        drop(guard);
        assert!(!in_use());
    }

    #[test]
    fn old_versions_use_legacy_property_and_list_formats() {
        assert!(!json_lists("1.7.2"));
        assert!(json_lists("1.7.10"));
        assert!(!named_modes("1.8.9"));
        assert!(!named_modes("1.13.2"));
        assert!(named_modes("1.14"));
        assert!(named_modes("26.1"));
        assert!(!has_simulation_distance("1.17.1"));
        assert!(has_simulation_distance("1.18.2"));
    }
}
