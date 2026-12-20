use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

use super::hardware::bytes_to_mb;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcessThresholds {
    /// Minimum normalized total CPU % required to flag an application (strictly greater than).
    pub cpu_percent_threshold: f32,
    /// Minimum resident RAM in MiB required to flag an application (>=).
    pub memory_mb_threshold: u64,
    /// Minimum share of total usable system RAM % required to flag an application (>=).
    pub memory_percent_threshold: f32,
    /// Delay between consecutive `sysinfo` process snapshots for accurate CPU deltas.
    pub sample_interval: Duration,
    /// Maximum number of flagged background applications to keep in the report.
    pub max_alerts: usize,
}

impl Default for ProcessThresholds {
    fn default() -> Self {
        Self {
            cpu_percent_threshold: 10.0,
            memory_mb_threshold: 1024,
            memory_percent_threshold: 10.0,
            sample_interval: Duration::from_millis(300),
            max_alerts: 15,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessAlertReason {
    HighCpu,
    HighMemory,
    ScreenRecorderOrClipping,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackgroundProcessAlert {
    pub name: String,
    pub pids: Vec<u32>,
    pub instance_count: usize,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
    pub memory_mb: u64,
    pub memory_percent: f32,
    pub reasons: Vec<ProcessAlertReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recorder_label: Option<String>,
}

/// Identifies active screen-recording, instant-replay, or clipping tools that hook graphics
/// swapchains (`OpenGL` / `Vulkan` / `DXGI`) and consume hardware encoder / shared iGPU memory
/// even when their CPU % and resident RAM sit well below generic resource-hog thresholds.
#[must_use]
pub fn detect_screen_recorder_label(process_name: &str) -> Option<&'static str> {
    let trimmed = process_name.trim().to_ascii_lowercase();
    let stem = trimmed
        .strip_suffix(".exe")
        .or_else(|| trimmed.strip_suffix(".app"))
        .unwrap_or(&trimmed);

    match stem {
        "obs64" | "obs32" | "obs" | "obs-ffmpeg-mux" => {
            Some("OBS Studio (Recording / Replay Buffer)")
        }
        "streamlabs obs" | "streamlabs" => Some("Streamlabs Desktop"),
        "medal" | "medalencoder" => Some("Medal.tv Clipping"),
        "outplayed" => Some("Overwolf Outplayed Clipping"),
        "nvidia share" | "nvsphelper64" | "nvidia overlay" | "shadowplay" => {
            Some("NVIDIA ShadowPlay / Instant Replay")
        }
        "amddvr" | "amdow" => Some("AMD Radeon ReLive / Overlay"),
        "bcastdvr" | "broadcastdvrserver" | "gamebarftserver" => {
            Some("Windows Xbox Game Bar / DVR Capture")
        }
        "steelseriesggclient" | "steelseriesmoments" => Some("SteelSeries Moments Clipping"),
        "bandicam" | "bdcam" | "bdcam64" => Some("Bandicam Screen Recorder"),
        "fraps" | "fraps64" => Some("Fraps Capture"),
        "sharex" => Some("ShareX Screen Recorder"),
        "powder" => Some("Powder PC Gaming Clipping"),
        "action_svc" | "mirillis" => Some("Mirillis Action! Recorder"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ProcessSample {
    pub pid: u32,
    pub name: String,
    pub cpu_percent: f32,
    pub memory_bytes: u64,
}

#[must_use]
pub fn collect_background_process_alerts(
    logical_cores: u32,
    total_usable_bytes: u64,
    thresholds: &ProcessThresholds,
) -> Vec<BackgroundProcessAlert> {
    let mut system = System::new();
    let refresh_kind = ProcessRefreshKind::nothing().with_cpu().with_memory();

    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind);
    std::thread::sleep(thresholds.sample_interval.max(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL));
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind);

    let divisor = logical_cores.max(1) as f32;
    let samples: Vec<ProcessSample> = system
        .processes()
        .iter()
        .map(|(pid, process)| ProcessSample {
            pid: pid.as_u32(),
            name: process.name().to_string_lossy().into_owned(),
            cpu_percent: (process.cpu_usage() / divisor).clamp(0.0, 100.0),
            memory_bytes: process.memory(),
        })
        .collect();

    analyze_process_samples(&samples, std::process::id(), total_usable_bytes, thresholds)
}

#[derive(Debug)]
struct GroupedProcess {
    display_name: String,
    pids: Vec<u32>,
    cpu_percent: f32,
    memory_bytes: u64,
}

pub(crate) fn analyze_process_samples(
    samples: &[ProcessSample],
    self_pid: u32,
    total_usable_bytes: u64,
    thresholds: &ProcessThresholds,
) -> Vec<BackgroundProcessAlert> {
    let mut grouped: HashMap<String, GroupedProcess> = HashMap::new();

    for sample in samples {
        if sample.pid == 0 || sample.pid == self_pid {
            continue;
        }

        let trimmed = sample.name.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("system idle process")
            || trimmed.eq_ignore_ascii_case("idle")
        {
            continue;
        }

        let key = trimmed.to_ascii_lowercase();
        let entry = grouped.entry(key).or_insert_with(|| GroupedProcess {
            display_name: trimmed.to_string(),
            pids: Vec::new(),
            cpu_percent: 0.0,
            memory_bytes: 0,
        });
        entry.pids.push(sample.pid);
        entry.cpu_percent = (entry.cpu_percent + sample.cpu_percent).clamp(0.0, 100.0);
        entry.memory_bytes = entry.memory_bytes.saturating_add(sample.memory_bytes);
    }

    let mut alerts = Vec::new();
    for mut group in grouped.into_values() {
        group.pids.sort_unstable();
        let memory_mb = bytes_to_mb(group.memory_bytes);
        let memory_percent = if total_usable_bytes > 0 {
            ((group.memory_bytes as f64 / total_usable_bytes as f64) * 100.0) as f32
        } else {
            0.0
        };

        let mut reasons = Vec::new();
        if group.cpu_percent > thresholds.cpu_percent_threshold {
            reasons.push(ProcessAlertReason::HighCpu);
        }
        if memory_mb >= thresholds.memory_mb_threshold
            || memory_percent >= thresholds.memory_percent_threshold
        {
            reasons.push(ProcessAlertReason::HighMemory);
        }
        let recorder_label = detect_screen_recorder_label(&group.display_name).map(str::to_string);
        if recorder_label.is_some() {
            reasons.push(ProcessAlertReason::ScreenRecorderOrClipping);
        }

        if reasons.is_empty() {
            continue;
        }

        alerts.push(BackgroundProcessAlert {
            name: group.display_name,
            instance_count: group.pids.len(),
            pids: group.pids,
            cpu_percent: round_one_decimal(group.cpu_percent),
            memory_bytes: group.memory_bytes,
            memory_mb,
            memory_percent: round_one_decimal(memory_percent),
            reasons,
            recorder_label,
        });
    }

    alerts.sort_by(|a, b| {
        b.reasons
            .len()
            .cmp(&a.reasons.len())
            .then_with(|| b.cpu_percent.total_cmp(&a.cpu_percent))
            .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
            .then_with(|| a.name.cmp(&b.name))
    });
    alerts.truncate(thresholds.max_alerts);
    alerts
}

fn round_one_decimal(value: f32) -> f32 {
    (value * 10.0).round() / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIXTEEN_GIB: u64 = 16 * 1024 * 1024 * 1024;
    const MIB: u64 = 1024 * 1024;

    #[test]
    fn excludes_idle_zero_and_self_pids() {
        let samples = vec![
            ProcessSample {
                pid: 0,
                name: "System Idle Process".to_string(),
                cpu_percent: 95.0,
                memory_bytes: 8 * MIB,
            },
            ProcessSample {
                pid: 42,
                name: "oneclient_app.exe".to_string(),
                cpu_percent: 35.0,
                memory_bytes: 2048 * MIB,
            },
            ProcessSample {
                pid: 99,
                name: "Idle".to_string(),
                cpu_percent: 80.0,
                memory_bytes: 0,
            },
        ];

        let alerts = analyze_process_samples(&samples, 42, SIXTEEN_GIB, &ProcessThresholds::default());
        assert!(alerts.is_empty());
    }

    #[test]
    fn flags_strictly_above_ten_percent_cpu_only() {
        let samples = vec![
            ProcessSample {
                pid: 100,
                name: "exact10.exe".to_string(),
                cpu_percent: 10.0,
                memory_bytes: 128 * MIB,
            },
            ProcessSample {
                pid: 101,
                name: "under10.exe".to_string(),
                cpu_percent: 9.9,
                memory_bytes: 128 * MIB,
            },
            ProcessSample {
                pid: 102,
                name: "heavy_cpu.exe".to_string(),
                cpu_percent: 10.5,
                memory_bytes: 128 * MIB,
            },
        ];

        let alerts = analyze_process_samples(&samples, 1, SIXTEEN_GIB, &ProcessThresholds::default());
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].name, "heavy_cpu.exe");
        assert_eq!(alerts[0].reasons, vec![ProcessAlertReason::HighCpu]);
    }

    #[test]
    fn aggregates_multiprocess_apps_and_sorts_by_severity() {
        let samples = vec![
            ProcessSample {
                pid: 201,
                name: "chrome.exe".to_string(),
                cpu_percent: 3.0,
                memory_bytes: 400 * MIB,
            },
            ProcessSample {
                pid: 202,
                name: "Chrome.exe".to_string(),
                cpu_percent: 4.5,
                memory_bytes: 350 * MIB,
            },
            ProcessSample {
                pid: 203,
                name: "chrome.exe".to_string(),
                cpu_percent: 2.0,
                memory_bytes: 350 * MIB,
            },
            ProcessSample {
                pid: 204,
                name: "chrome.exe".to_string(),
                cpu_percent: 2.5,
                memory_bytes: 300 * MIB,
            },
            ProcessSample {
                pid: 300,
                name: "obs64.exe".to_string(),
                cpu_percent: 18.4,
                memory_bytes: 512 * MIB,
            },
            ProcessSample {
                pid: 400,
                name: "discord.exe".to_string(),
                cpu_percent: 2.0,
                memory_bytes: 1200 * MIB,
            },
        ];

        let alerts = analyze_process_samples(&samples, 1, SIXTEEN_GIB, &ProcessThresholds::default());
        assert_eq!(alerts.len(), 3);

        // Dual reason ranks above single-reason entries: obs64.exe also gets ScreenRecorderOrClipping!
        assert_eq!(alerts[0].name, "obs64.exe");
        assert_eq!(
            alerts[0].reasons,
            vec![
                ProcessAlertReason::HighCpu,
                ProcessAlertReason::ScreenRecorderOrClipping
            ]
        );
        assert_eq!(
            alerts[0].recorder_label.as_deref(),
            Some("OBS Studio (Recording / Replay Buffer)")
        );

        assert_eq!(alerts[1].name, "chrome.exe");
        assert_eq!(alerts[1].instance_count, 4);
        assert_eq!(alerts[1].pids, vec![201, 202, 203, 204]);
        assert_eq!(alerts[1].memory_mb, 1400);
        assert_eq!(alerts[1].cpu_percent, 12.0);
        assert_eq!(
            alerts[1].reasons,
            vec![ProcessAlertReason::HighCpu, ProcessAlertReason::HighMemory]
        );

        assert_eq!(alerts[2].name, "discord.exe");
    }

    #[test]
    fn detects_low_cpu_low_ram_screen_recorders_and_replay_buffers() {
        let samples = vec![
            ProcessSample {
                pid: 501,
                name: "obs64.exe".to_string(),
                cpu_percent: 2.1,
                memory_bytes: 240 * MIB,
            },
            ProcessSample {
                pid: 502,
                name: "MedalEncoder.exe".to_string(),
                cpu_percent: 1.4,
                memory_bytes: 180 * MIB,
            },
            ProcessSample {
                pid: 503,
                name: "notepad.exe".to_string(),
                cpu_percent: 0.1,
                memory_bytes: 25 * MIB,
            },
        ];

        let alerts =
            analyze_process_samples(&samples, 1, SIXTEEN_GIB, &ProcessThresholds::default());
        assert_eq!(alerts.len(), 2);
        assert_eq!(alerts[0].name, "obs64.exe");
        assert_eq!(
            alerts[0].reasons,
            vec![ProcessAlertReason::ScreenRecorderOrClipping]
        );
        assert_eq!(alerts[1].name, "MedalEncoder.exe");
        assert_eq!(
            alerts[1].recorder_label.as_deref(),
            Some("Medal.tv Clipping")
        );
    }

    #[test]
    fn flags_percentage_ram_threshold_on_smaller_machines_and_truncates() {
        let eight_gib = 8 * 1024 * 1024 * 1024;
        let samples = vec![
            ProcessSample {
                pid: 10,
                name: "app1.exe".to_string(),
                cpu_percent: 1.0,
                memory_bytes: 900 * MIB, // ~11% of 8 GiB, even though < 1024 MiB
            },
            ProcessSample {
                pid: 11,
                name: "app2.exe".to_string(),
                cpu_percent: 15.0,
                memory_bytes: 100 * MIB,
            },
        ];

        let thresholds = ProcessThresholds {
            max_alerts: 1,
            ..ProcessThresholds::default()
        };
        let alerts = analyze_process_samples(&samples, 1, eight_gib, &thresholds);
        assert_eq!(alerts.len(), 1);
        assert_eq!(alerts[0].name, "app2.exe");
    }
}
