//! The game's open TCP connections, seen from outside it.
//!
//! A server sign-in comes while the game's connection to that server is
//! open, so the launcher can tell which server a sign-in is for, and notice
//! a second server connection a mod opened behind the player's back. Only
//! the operating system's word is taken: nothing here asks the game.

use std::net::{IpAddr, SocketAddr};

/// One of the game's TCP connections
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Connection {
    pub local: SocketAddr,
    pub remote: SocketAddr,
    /// Open; otherwise still being opened
    pub established: bool,
}

impl Connection {
    /// To a game server, as far as can be told: anywhere but this computer,
    /// and not to a web port (mods' services and Mojang's own hosts)
    pub fn to_game_server(&self) -> bool {
        let ip = self.remote.ip();
        let local = ip.is_loopback() || ip.is_unspecified() || is_mapped_loopback(ip);
        !local && !matches!(self.remote.port(), 80 | 443)
    }
}

fn is_mapped_loopback(ip: IpAddr) -> bool {
    matches!(ip, IpAddr::V6(v6) if v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback()))
}

/// The open and opening TCP connections of the game whose first process is
/// `pid`, and of every process it started. `app_container_sid` (Windows)
/// counts every process in the game's AppContainer, wherever it came from.
/// None where this system can't tell
pub fn game_connections(pid: u32, app_container_sid: Option<&str>) -> Option<Vec<Connection>> {
    imp::game_connections(pid, app_container_sid)
}

#[cfg(windows)]
mod imp {
    use std::collections::{HashMap, HashSet};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, LocalFree};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCP_STATE_ESTAB, MIB_TCP_STATE_SYN_SENT, MIB_TCP6ROW_OWNER_PID,
        MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{
        GetTokenInformation, TOKEN_APPCONTAINER_INFORMATION, TOKEN_QUERY, TokenAppContainerSid,
    };
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    use super::Connection;

    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: a handle this module opened
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    /// The whole table for one address family, as `(row bytes, count)`
    fn table(family: u16) -> Option<Vec<u8>> {
        let mut size = 0u32;
        for _ in 0..4 {
            let mut buffer = vec![0u8; size as usize];
            // SAFETY: the buffer is `size` bytes; the call says how many it needs
            let result = unsafe {
                GetExtendedTcpTable(
                    if buffer.is_empty() {
                        std::ptr::null_mut()
                    } else {
                        buffer.as_mut_ptr().cast()
                    },
                    &mut size,
                    0,
                    u32::from(family),
                    TCP_TABLE_OWNER_PID_ALL,
                    0,
                )
            };
            match result {
                0 => return Some(buffer),
                // ERROR_INSUFFICIENT_BUFFER: grown, try again
                122 => continue,
                _ => return None,
            }
        }
        None
    }

    /// The rows of a table: a u32 count, then the rows, aligned
    fn rows<T: Copy>(buffer: &[u8]) -> Vec<T> {
        if buffer.len() < 4 {
            return Vec::new();
        }
        let count = u32::from_ne_bytes(buffer[..4].try_into().unwrap()) as usize;
        let start = std::mem::align_of::<T>().max(4);
        (0..count)
            .filter_map(|i| {
                let at = start + i * std::mem::size_of::<T>();
                let bytes = buffer.get(at..at + std::mem::size_of::<T>())?;
                // SAFETY: a plain-data row of this size, copied out unaligned
                Some(unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<T>()) })
            })
            .collect()
    }

    fn port(raw: u32) -> u16 {
        u16::from_be(raw as u16)
    }

    fn live(state: i32) -> Option<bool> {
        match state {
            MIB_TCP_STATE_ESTAB => Some(true),
            MIB_TCP_STATE_SYN_SENT => Some(false),
            _ => None,
        }
    }

    /// `pid` and every process descended from it
    fn family(pid: u32) -> HashSet<u32> {
        let mut parents: HashMap<u32, u32> = HashMap::new();
        // SAFETY: a snapshot handle, closed by Owned
        let snapshot = Owned(unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) });
        if snapshot.0 != INVALID_HANDLE_VALUE {
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            // SAFETY: entry is sized as the API asks
            let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) } != 0;
            while more {
                parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                // SAFETY: as above
                more = unsafe { Process32NextW(snapshot.0, &mut entry) } != 0;
            }
        }
        let mut members = HashSet::from([pid]);
        loop {
            let before = members.len();
            for (child, parent) in &parents {
                if members.contains(parent) {
                    members.insert(*child);
                }
            }
            if members.len() == before {
                return members;
            }
        }
    }

    /// The AppContainer SID of `pid`'s token, as a string; None outside one
    fn container_of(pid: u32) -> Option<String> {
        // SAFETY: handles closed by Owned; the buffer is sized by the first call
        unsafe {
            let process = Owned(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid));
            if process.0.is_null() {
                return None;
            }
            let mut token = std::ptr::null_mut();
            if OpenProcessToken(process.0, TOKEN_QUERY, &mut token) == 0 {
                return None;
            }
            let token = Owned(token);
            let mut size = 0u32;
            GetTokenInformation(
                token.0,
                TokenAppContainerSid,
                std::ptr::null_mut(),
                0,
                &mut size,
            );
            if size == 0 {
                return None;
            }
            let mut buffer = vec![0u64; (size as usize).div_ceil(8)];
            if GetTokenInformation(
                token.0,
                TokenAppContainerSid,
                buffer.as_mut_ptr().cast(),
                size,
                &mut size,
            ) == 0
            {
                return None;
            }
            let info = &*buffer.as_ptr().cast::<TOKEN_APPCONTAINER_INFORMATION>();
            if info.TokenAppContainer.is_null() {
                return None;
            }
            let mut text = std::ptr::null_mut();
            if ConvertSidToStringSidW(info.TokenAppContainer, &mut text) == 0 {
                return None;
            }
            let len = (0..).take_while(|&i| *text.add(i) != 0).count();
            let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
            LocalFree(text.cast());
            Some(sid)
        }
    }

    pub(super) fn game_connections(
        pid: u32,
        app_container_sid: Option<&str>,
    ) -> Option<Vec<Connection>> {
        let v4 = table(AF_INET)?;
        let v6 = table(AF_INET6)?;
        let mut found: Vec<(u32, Connection)> = Vec::new();
        for row in rows::<MIB_TCPROW_OWNER_PID>(&v4) {
            let Some(established) = live(row.dwState as i32) else {
                continue;
            };
            found.push((
                row.dwOwningPid,
                Connection {
                    local: SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::from(row.dwLocalAddr.to_ne_bytes())),
                        port(row.dwLocalPort),
                    ),
                    remote: SocketAddr::new(
                        IpAddr::V4(Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes())),
                        port(row.dwRemotePort),
                    ),
                    established,
                },
            ));
        }
        for row in rows::<MIB_TCP6ROW_OWNER_PID>(&v6) {
            let Some(established) = live(row.dwState as i32) else {
                continue;
            };
            found.push((
                row.dwOwningPid,
                Connection {
                    local: SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from(row.ucLocalAddr)),
                        port(row.dwLocalPort),
                    ),
                    remote: SocketAddr::new(
                        IpAddr::V6(Ipv6Addr::from(row.ucRemoteAddr)),
                        port(row.dwRemotePort),
                    ),
                    established,
                },
            ));
        }

        let family = family(pid);
        let mut container: HashMap<u32, bool> = HashMap::new();
        let mut in_game = |owner: u32| {
            if family.contains(&owner) {
                return true;
            }
            let Some(sid) = app_container_sid else {
                return false;
            };
            *container
                .entry(owner)
                .or_insert_with(|| container_of(owner).is_some_and(|s| s.eq_ignore_ascii_case(sid)))
        };
        Some(
            found
                .into_iter()
                .filter(|(owner, _)| in_game(*owner))
                .map(|(_, connection)| connection)
                .collect(),
        )
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::collections::HashSet;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    use super::Connection;

    /// `pid` and every process descended from it
    fn family(pid: u32) -> HashSet<u32> {
        let mut parents = Vec::new();
        if let Ok(entries) = std::fs::read_dir("/proc") {
            for entry in entries.flatten() {
                let Some(child) = entry
                    .file_name()
                    .to_str()
                    .and_then(|n| n.parse::<u32>().ok())
                else {
                    continue;
                };
                let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else {
                    continue;
                };
                // after the name in parentheses, which may hold anything:
                // state, then the parent
                let Some(parent) = stat
                    .rsplit_once(") ")
                    .and_then(|(_, rest)| rest.split(' ').nth(1))
                    .and_then(|p| p.parse::<u32>().ok())
                else {
                    continue;
                };
                parents.push((child, parent));
            }
        }
        let mut members = HashSet::from([pid]);
        loop {
            let before = members.len();
            for (child, parent) in &parents {
                if members.contains(parent) {
                    members.insert(*child);
                }
            }
            if members.len() == before {
                return members;
            }
        }
    }

    /// The socket inodes `pid` holds open
    fn sockets(pid: u32, into: &mut HashSet<u64>) {
        let Ok(entries) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
            return;
        };
        for entry in entries.flatten() {
            if let Ok(target) = std::fs::read_link(entry.path())
                && let Some(inode) = target
                    .to_str()
                    .and_then(|t| t.strip_prefix("socket:["))
                    .and_then(|t| t.strip_suffix(']'))
                    .and_then(|t| t.parse().ok())
            {
                into.insert(inode);
            }
        }
    }

    fn address(hex: &str) -> Option<SocketAddr> {
        let (ip, port) = hex.split_once(':')?;
        let port = u16::from_str_radix(port, 16).ok()?;
        let ip = match ip.len() {
            8 => IpAddr::V4(Ipv4Addr::from(
                u32::from_str_radix(ip, 16).ok()?.to_le_bytes(),
            )),
            32 => {
                let mut bytes = [0u8; 16];
                for (word, chunk) in ip.as_bytes().chunks(8).enumerate() {
                    let value = u32::from_str_radix(std::str::from_utf8(chunk).ok()?, 16).ok()?;
                    bytes[word * 4..word * 4 + 4].copy_from_slice(&value.to_le_bytes());
                }
                IpAddr::V6(Ipv6Addr::from(bytes))
            }
            _ => return None,
        };
        Some(SocketAddr::new(ip, port))
    }

    /// Rows of `/proc/<pid>/net/tcp{,6}` whose socket is in `inodes`
    pub(super) fn parse(table: &str, inodes: &HashSet<u64>) -> Vec<Connection> {
        table
            .lines()
            .skip(1)
            .filter_map(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                let established = match *fields.get(3)? {
                    "01" => true,
                    "02" => false,
                    _ => return None,
                };
                let inode: u64 = fields.get(9)?.parse().ok()?;
                inodes.contains(&inode).then_some(())?;
                Some(Connection {
                    local: address(fields.get(1)?)?,
                    remote: address(fields.get(2)?)?,
                    established,
                })
            })
            .collect()
    }

    pub(super) fn game_connections(pid: u32, _: Option<&str>) -> Option<Vec<Connection>> {
        let members = family(pid);
        let mut inodes = HashSet::new();
        for member in &members {
            sockets(*member, &mut inodes);
        }
        // each network the game's processes are in, read once: under pasta
        // the first process (pasta) stays in this computer's network and the
        // game is in its own
        let mut networks = HashSet::new();
        let mut connections = Vec::new();
        let mut read_any = false;
        for member in members {
            let Ok(network) = std::fs::read_link(format!("/proc/{member}/ns/net")) else {
                continue;
            };
            if !networks.insert(network) {
                continue;
            }
            for name in ["tcp", "tcp6"] {
                if let Ok(table) = std::fs::read_to_string(format!("/proc/{member}/net/{name}")) {
                    read_any = true;
                    connections.extend(parse(&table, &inodes));
                }
            }
        }
        read_any.then_some(connections)
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod imp {
    use super::Connection;

    pub(super) fn game_connections(_: u32, _: Option<&str>) -> Option<Vec<Connection>> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to(remote: &str) -> Connection {
        Connection {
            local: "10.0.0.2:50000".parse().unwrap(),
            remote: remote.parse().unwrap(),
            established: true,
        }
    }

    #[test]
    fn web_ports_and_this_computer_are_not_game_servers() {
        assert!(to("172.65.0.1:25565").to_game_server());
        assert!(to("[2606:4700::1]:25565").to_game_server());
        assert!(!to("172.65.0.1:443").to_game_server());
        assert!(!to("127.0.0.1:25565").to_game_server());
        assert!(!to("[::ffff:127.0.0.1]:25565").to_game_server());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_tables_are_read_for_the_game_s_sockets_only() {
        let table = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
   0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 111 1\n\
   1: 0200000A:C350 010041AC:63DD 01 00000000:00000000 00:00000000 00000000  1000        0 222 1\n\
   2: 0200000A:C351 010041AC:01BB 01 00000000:00000000 00:00000000 00000000  1000        0 333 1\n";
        let ours: std::collections::HashSet<u64> = [222, 111].into_iter().collect();
        let found = imp::parse(table, &ours);
        // the listener isn't a connection, and 333 isn't the game's
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].remote, "172.65.0.1:25565".parse().unwrap());
        assert_eq!(found[0].local, "10.0.0.2:50000".parse().unwrap());
        assert!(found[0].established);
    }

    /// This test's own connection shows up among its process's connections
    #[test]
    fn a_process_s_own_connection_is_found() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let _client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let _server = listener.accept().unwrap();
        let Some(found) = game_connections(std::process::id(), None) else {
            eprintln!("skipping: this system can't list connections");
            return;
        };
        assert!(
            found
                .iter()
                .any(|c| c.remote == listener.local_addr().unwrap() && c.established),
            "{found:?}"
        );
    }
}
