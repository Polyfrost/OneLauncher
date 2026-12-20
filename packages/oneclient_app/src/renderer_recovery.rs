use std::sync::OnceLock;

use freya::prelude::{GpuPreference, RendererPreference};

static RECOVERY: OnceLock<Recovery> = OnceLock::new();

#[derive(Debug, PartialEq)]
struct Recovery {
    renderer: RendererPreference,
    crashed_pid: u32,
    cause: String,
}

impl Recovery {
    fn parse(value: &str) -> Option<Self> {
        let mut parts = value.splitn(3, '|');
        let renderer = match parts.next()? {
            "vulkan" => RendererPreference::Vulkan {
                gpu_preference: GpuPreference::Auto,
            },
            "software" => RendererPreference::Software,
            _ => return None,
        };
        Some(Self {
            renderer,
            crashed_pid: parts.next()?.parse().ok()?,
            cause: parts.next()?.to_string(),
        })
    }
}

#[must_use]
pub fn renderer() -> Option<RendererPreference> {
    RECOVERY.get().map(|recovery| recovery.renderer)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn next(crashed: RendererPreference) -> Option<&'static str> {
    match crashed {
        RendererPreference::Auto => Some("vulkan"),
        RendererPreference::Vulkan { .. } => Some("software"),
        _ => None,
    }
}

#[cfg(windows)]
pub use native::{RecoveryPlugin, arm, init};

#[cfg(windows)]
mod native {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    use std::path::Path;
    use std::process::Command;

    use freya_winit::plugins::{FreyaPlugin, PluginEvent, PluginHandle};
    use windows::Win32::Foundation::{CloseHandle, HMODULE};
    use windows::Win32::System::Diagnostics::Debug::{
        EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, LPTOP_LEVEL_EXCEPTION_FILTER,
        SetUnhandledExceptionFilter,
    };
    use windows::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
        GetModuleFileNameW, GetModuleHandleExW,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_SYNCHRONIZE, TerminateProcess, WaitForSingleObject,
    };
    use windows::core::PCWSTR;

    use super::{RECOVERY, Recovery, next};
    use crate::platform;

    const RECOVERY_VAR: &str = "ONECLIENT_RENDERER_RECOVERY";
    const EXIT_TIMEOUT_MS: u32 = 10_000;

    pub fn init() {
        let Ok(value) = std::env::var(RECOVERY_VAR) else {
            return;
        };
        unsafe { std::env::remove_var(RECOVERY_VAR) };

        if let Some(recovery) = Recovery::parse(&value) {
            wait_for_exit(recovery.crashed_pid);
            let _ = RECOVERY.set(recovery);
        }
    }

    fn wait_for_exit(pid: u32) {
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
                WaitForSingleObject(process, EXIT_TIMEOUT_MS);
                let _ = CloseHandle(process);
            }
        }
    }

    #[must_use]
    pub fn arm() -> RecoveryPlugin {
        if let Some(recovery) = RECOVERY.get() {
            tracing::warn!(
                cause = %recovery.cause,
                renderer = ?recovery.renderer,
                "the launcher crashed before its first frame, restarted on another renderer"
            );
        }

        let watching =
            std::env::var_os("FREYA_RENDERER").is_none() && next(platform::renderer()).is_some();
        RecoveryPlugin(watching.then(|| unsafe { SetUnhandledExceptionFilter(Some(on_crash)) }))
    }

    pub struct RecoveryPlugin(Option<LPTOP_LEVEL_EXCEPTION_FILTER>);

    impl FreyaPlugin for RecoveryPlugin {
        fn plugin_id(&self) -> &'static str {
            "oneclient-renderer-recovery"
        }

        fn on_event(&mut self, event: &mut PluginEvent, _handle: PluginHandle) {
            if matches!(event, PluginEvent::AfterPresenting { .. })
                && let Some(previous) = self.0.take()
            {
                unsafe { SetUnhandledExceptionFilter(previous) };
            }
        }
    }

    unsafe extern "system" fn on_crash(info: *const EXCEPTION_POINTERS) -> i32 {
        unsafe {
            SetUnhandledExceptionFilter(None);

            let record = &*(*info).ExceptionRecord;
            let code = record.ExceptionCode.0;
            let cause = format!("{code:#x} in {}", module_name(record.ExceptionAddress));
            if restart(&cause).is_none() {
                return EXCEPTION_CONTINUE_SEARCH;
            }
            let _ = TerminateProcess(GetCurrentProcess(), code as u32);
        }
        EXCEPTION_CONTINUE_SEARCH
    }

    fn restart(cause: &str) -> Option<()> {
        let renderer = next(platform::renderer())?;
        Command::new(std::env::current_exe().ok()?)
            .args(std::env::args_os().skip(1))
            .env(
                RECOVERY_VAR,
                format!("{renderer}|{}|{cause}", std::process::id()),
            )
            .spawn()
            .ok()
            .map(drop)
    }

    fn module_name(address: *const c_void) -> String {
        let mut path = [0u16; 1024];
        let len = unsafe {
            let mut module = HMODULE::default();
            let found = GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS
                    | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                PCWSTR(address.cast()),
                &mut module,
            );
            match found {
                Ok(()) => GetModuleFileNameW(Some(module), &mut path) as usize,
                Err(_) => 0,
            }
        };
        Path::new(&OsString::from_wide(&path[..len]))
            .file_name()
            .map_or_else(
                || "an unknown module".to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
    }

    #[cfg(test)]
    mod tests {
        use std::fs::OpenOptions;
        use std::io::Write;
        use std::path::PathBuf;
        use std::process::Command;
        use std::time::{Duration, Instant};

        use super::{RECOVERY, arm, init};

        const REPORT_VAR: &str = "ONECLIENT_TEST_RECOVERY_REPORT";

        #[test]
        #[ignore = "crashes on purpose, run by the test below"]
        fn crashes_before_the_first_frame() {
            let Some(report) = std::env::var_os(REPORT_VAR) else {
                return;
            };
            init();
            let line = RECOVERY.get().map_or_else(
                || "default\n".to_string(),
                |recovery| format!("{:?} after {}\n", recovery.renderer, recovery.cause),
            );
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(report)
                .unwrap()
                .write_all(line.as_bytes())
                .unwrap();

            let plugin = arm();
            if plugin.0.is_some() {
                unsafe { std::ptr::null_mut::<u32>().write_volatile(1) };
            }
        }

        fn crash(name: &str, forced: Option<&str>, lines: usize) -> (Option<i32>, Vec<String>) {
            let report: PathBuf =
                std::env::temp_dir().join(format!("oneclient-{name}-{}.txt", std::process::id()));
            let _ = std::fs::remove_file(&report);

            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--ignored", "--exact"])
                .arg("renderer_recovery::native::tests::crashes_before_the_first_frame")
                .env(REPORT_VAR, &report)
                .env_remove("FREYA_RENDERER");
            if let Some(forced) = forced {
                command.env("FREYA_RENDERER", forced);
            }
            let status = command.status().unwrap();

            let read = || -> Vec<String> {
                std::fs::read_to_string(&report)
                    .unwrap_or_default()
                    .lines()
                    .map(str::to_string)
                    .collect()
            };
            let started = Instant::now();
            while read().len() < lines && started.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(50));
            }
            std::thread::sleep(Duration::from_secs(2));
            let seen = read();
            let _ = std::fs::remove_file(&report);
            (status.code(), seen)
        }

        #[test]
        fn a_crash_moves_through_the_renderers_and_stops() {
            let (code, seen) = crash("recovery", None, 3);
            assert_eq!(code, Some(0xc000_0005_u32 as i32));
            assert_eq!(seen.len(), 3, "{seen:?}");
            assert_eq!(seen[0], "default");
            assert!(seen[1].starts_with("Vulkan"), "{seen:?}");
            assert!(seen[2].starts_with("Software"), "{seen:?}");
            for line in &seen[1..] {
                assert!(line.contains("after 0xc0000005 in "), "{seen:?}");
                assert!(line.ends_with(".exe"), "{seen:?}");
            }
        }

        #[test]
        fn a_chosen_renderer_is_left_alone() {
            let (code, seen) = crash("chosen", Some("opengl"), 1);
            assert_eq!(code, Some(0));
            assert_eq!(seen, ["default"]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_crash_moves_on_until_software() {
        let mut renderer = RendererPreference::Auto;
        let mut tried = Vec::new();
        while let Some(name) = next(renderer) {
            tried.push(name);
            renderer = Recovery::parse(&format!("{name}|1|crash"))
                .unwrap()
                .renderer;
        }
        assert_eq!(tried, ["vulkan", "software"]);
    }

    #[test]
    fn a_recovery_keeps_the_pid_and_the_cause() {
        let recovery = Recovery::parse("software|42|0xc0000005 in a|b.dll").unwrap();
        assert_eq!(recovery.renderer, RendererPreference::Software);
        assert_eq!(recovery.crashed_pid, 42);
        assert_eq!(recovery.cause, "0xc0000005 in a|b.dll");
    }

    #[test]
    fn a_damaged_recovery_is_ignored() {
        for value in ["", "vulkan", "vulkan|x|crash", "opengl|1|crash"] {
            assert_eq!(Recovery::parse(value), None, "{value:?}");
        }
    }
}
