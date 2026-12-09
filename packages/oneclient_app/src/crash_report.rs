use std::fmt::Write as _;
use std::panic::PanicHookInfo;
use std::path::PathBuf;
use std::sync::Mutex;

pub const REPORT_FILE: &str = "OneClient-crash.txt";

static STAGE: Mutex<&'static str> = Mutex::new("starting up");

pub fn stage(stage: &'static str) {
    if let Ok(mut current) = STAGE.lock() {
        *current = stage;
    }
}

fn current_stage() -> &'static str {
    STAGE.try_lock().map_or("unknown", |stage| *stage)
}

#[must_use]
pub fn report_path() -> PathBuf {
    std::env::temp_dir().join(REPORT_FILE)
}

pub fn install() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report(&panic_summary(info), true);
        previous(info);
    }));

    #[cfg(windows)]
    native::install();
}

pub fn record(error: &str) {
    report(error, false);
}

fn panic_summary(info: &PanicHookInfo<'_>) -> String {
    let message = info
        .payload()
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown panic payload");
    let thread = std::thread::current();
    let location = info
        .location()
        .map_or_else(String::new, |loc| format!(" at {loc}"));
    format!(
        "panicked on thread '{}'{location}: {message}",
        thread.name().unwrap_or("<unnamed>")
    )
}

fn report(summary: &str, fatal: bool) {
    let stage = current_stage();
    let path = report_path();

    let mut text = String::new();
    let _ = writeln!(text, "{}", oneclient_common::constants::LAUNCHER_LABEL);
    let _ = writeln!(
        text,
        "{} {} at {}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        chrono::Local::now().to_rfc3339()
    );
    let _ = writeln!(text, "stage: {stage}");
    let _ = writeln!(text, "{summary}");
    if fatal {
        let _ = writeln!(text, "\n{}", std::backtrace::Backtrace::force_capture());
    }

    let saved = std::fs::write(&path, &text).is_ok();
    eprintln!("{text}");

    if fatal && cfg!(not(debug_assertions)) {
        let mut message = format!("OneClient crashed while {stage}.\n\n{summary}\n\n");
        if saved {
            let _ = write!(
                message,
                "Details were saved to:\n{}\n\nPlease send that file to Polyfrost support.",
                path.display()
            );
        } else {
            message.push_str("Please send a screenshot of this message to Polyfrost support.");
        }
        show_error(&message);
    }
}

#[cfg(windows)]
fn show_error(message: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{
        MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TASKMODAL, MessageBoxW,
    };
    use windows::core::PCWSTR;

    let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
    let caption: Vec<u16> = "OneClient".encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR::from_raw(text.as_ptr()),
            PCWSTR::from_raw(caption.as_ptr()),
            MB_OK | MB_ICONERROR | MB_TASKMODAL | MB_SETFOREGROUND,
        );
    }
}

#[cfg(not(windows))]
fn show_error(_message: &str) {}

#[cfg(windows)]
mod native {
    use std::ffi::c_int;

    const SIGABRT: c_int = 22;

    type SignalHandler = extern "C" fn(c_int);
    type InvalidParameterHandler = extern "C" fn(*const u16, *const u16, *const u16, u32, usize);

    unsafe extern "C" {
        fn signal(sig: c_int, handler: SignalHandler) -> usize;
        fn _set_invalid_parameter_handler(
            handler: InvalidParameterHandler,
        ) -> Option<InvalidParameterHandler>;
    }

    pub(super) fn install() {
        unsafe {
            signal(SIGABRT, on_abort);
            _set_invalid_parameter_handler(on_invalid_parameter);
        }
    }

    extern "C" fn on_abort(_sig: c_int) {
        super::report("a native component called abort()", true);
    }

    extern "C" fn on_invalid_parameter(
        expression: *const u16,
        function: *const u16,
        file: *const u16,
        line: u32,
        _reserved: usize,
    ) {
        let detail = [expression, function, file]
            .map(|ptr| unsafe { wide(ptr) })
            .join(" ");
        let summary = if detail.trim().is_empty() {
            "the C runtime rejected an invalid parameter".to_string()
        } else {
            format!("the C runtime rejected an invalid parameter: {detail} line {line}")
        };
        super::report(&summary, true);
        std::process::abort();
    }

    unsafe fn wide(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        let mut len = 0;
        while unsafe { *ptr.add(len) } != 0 {
            len += 1;
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(ptr, len) })
    }
}
