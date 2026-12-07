use serde::{Deserialize, Serialize};

use crate::report::redact_sensitive_paths;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartupAppEntry {
    pub name: String,
    pub command: String,
    pub is_known_heavy: bool,
    pub impact_note: Option<String>,
}

/// Collects user-level startup entries from `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
/// on Windows to help low-RAM users identify background bloatware.
#[must_use]
pub fn collect_windows_startup_apps() -> Vec<StartupAppEntry> {
    #[cfg(windows)]
    {
        query_windows_hkcu_run()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(windows)]
fn query_windows_hkcu_run() -> Vec<StartupAppEntry> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const REG_TIMEOUT: Duration = Duration::from_secs(3);

    let Ok(mut child) = Command::new("reg.exe")
        .args([
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
    else {
        return Vec::new();
    };

    let deadline = Instant::now() + REG_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_status)) => {
                let Ok(output) = child.wait_with_output() else {
                    return Vec::new();
                };
                if !output.status.success() {
                    return Vec::new();
                }
                let stdout = String::from_utf8_lossy(&output.stdout);
                return parse_reg_query_run_output(&stdout);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Vec::new();
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return Vec::new(),
        }
    }
}

/// Parses the output of `reg query "HKCU\Software\Microsoft\Windows\CurrentVersion\Run"`.
#[must_use]
pub fn parse_reg_query_run_output(stdout: &str) -> Vec<StartupAppEntry> {
    let mut entries = Vec::new();

    for raw_line in stdout.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("HKEY_")
            || trimmed.starts_with("ERROR:")
            || trimmed.starts_with("End of search:")
        {
            continue;
        }

        let Some((name_part, command_part)) = trimmed
            .split_once("REG_EXPAND_SZ")
            .or_else(|| trimmed.split_once("REG_SZ"))
        else {
            continue;
        };

        let name = name_part.trim();
        let raw_command = command_part.trim();
        if name.is_empty() || raw_command.is_empty() {
            continue;
        }

        let (is_known_heavy, impact_note) = classify_startup_bloatware(name, raw_command);
        let command = redact_sensitive_paths(raw_command);

        entries.push(StartupAppEntry {
            name: name.to_string(),
            command,
            is_known_heavy,
            impact_note,
        });
    }

    entries.sort_by(|a, b| {
        b.is_known_heavy
            .cmp(&a.is_known_heavy)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
    });

    entries
}

#[must_use]
pub fn classify_startup_bloatware(name: &str, command: &str) -> (bool, Option<String>) {
    let combined = format!(
        "{} {}",
        name.to_ascii_lowercase(),
        command.to_ascii_lowercase()
    );

    const KNOWN_HEAVY: &[(&[&str], &str)] = &[
        (
            &["discord", "update.exe --processstart discord"],
            "Runs Electron + hardware-accelerated overlay in the background; consumes 200-600+ MiB RAM.",
        ),
        (
            &["steam"],
            "Keeps Steam Client WebHelper processes resident; can consume 300-800+ MiB RAM.",
        ),
        (
            &["epicgameslauncher", "epic games"],
            "Launcher background updater & CEF web views add idle RAM & disk pressure.",
        ),
        (
            &["spotify"],
            "Electron/CEF background client preloads caches and uses idle RAM.",
        ),
        (
            &["riotclient", "riot client", "vanguard", "vgtray"],
            "Anti-cheat/launcher background services can add memory & DPC overhead.",
        ),
        (
            &["ms-teams", "msteams", "teams.exe"],
            "WebView2 background meetings client can hold 400+ MiB idle RAM.",
        ),
        (
            &["onedrive"],
            "Continuous background file sync can cause disk I/O spikes during world/chunk streaming.",
        ),
        (
            &["overwolf", "curseforge"],
            "Overlay & Electron background agents can cause frame-time stutter and high RAM use.",
        ),
        (
            &["wallpaper32", "wallpaper64", "wallpaper engine"],
            "Animated desktop shaders compete directly with Minecraft for iGPU/GPU memory and clocks.",
        ),
        (
            &["opera", "chrome", "brave", "msedge", "microsoft edge"],
            "Browser background pre-launch / boost processes reserve substantial RAM.",
        ),
        (
            &["ccxprocess", "adobe", "creative cloud"],
            "Creative Cloud helper daemons consume persistent background RAM and CPU.",
        ),
        (
            &["razer", "synapse", "armoury", "icue", "lghub", "logitech g hub"],
            "RGB/peripheral telemetry suites add background CPU wakeups and RAM footprint.",
        ),
    ];

    for (patterns, note) in KNOWN_HEAVY {
        if patterns.iter().any(|p| combined.contains(p)) {
            return (true, Some((*note).to_string()));
        }
    }

    (false, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_windows_reg_query_run_and_flags_bloatware_and_redacts_user() {
        let sample = r"
HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Run
    OneDrive    REG_SZ    C:\Users\alice\AppData\Local\Microsoft\OneDrive\OneDrive.exe /background
    Discord     REG_SZ    C:\Users\alice\AppData\Local\Discord\Update.exe --processStart Discord.exe
    Steam       REG_EXPAND_SZ    %ProgramFiles(x86)%\Steam\steam.exe -silent
    SecurityHealth  REG_EXPAND_SZ    %windir%\system32\SecurityHealthSystray.exe
";

        let entries = parse_reg_query_run_output(sample);
        assert_eq!(entries.len(), 4);

        // Heavy entries should be sorted before normal entries
        assert!(entries[0].is_known_heavy);
        assert!(entries[1].is_known_heavy);
        assert!(entries[2].is_known_heavy);
        assert!(!entries[3].is_known_heavy);
        assert_eq!(entries[3].name, "SecurityHealth");

        let discord = entries.iter().find(|e| e.name == "Discord").expect("Discord");
        assert!(!discord.command.contains("alice"));
        assert!(discord.command.contains(r"C:\Users\<USER>\AppData"));
        assert!(discord.impact_note.is_some());
    }
}
