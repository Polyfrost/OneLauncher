use std::fmt::Write as _;
use std::fs::{File, OpenOptions};
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

#[cfg(target_os = "linux")]
use directories::BaseDirs;

pub const REPORT_FILE: &str = "OneClient-crash.txt";

static DONE: AtomicBool = AtomicBool::new(false);
static CURRENT: AtomicPtr<Prepared> = AtomicPtr::new(null_mut());

struct Prepared {
    stage: &'static str,
    path: PathBuf,
    header: String,
}

pub fn install() {
    stage("starting up");

    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(prepared) = current() {
            report(prepared, info);
        }
        previous(info);
    }));

    #[cfg(windows)]
    native::install();
}

pub fn stage(stage: &'static str) {
    let header = format!(
        "{}\n{} {}\nstage: {stage}\n",
        oneclient_common::constants::LAUNCHER_LABEL,
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    let prepared = Box::new(Prepared {
        stage,
        path: report_dir().join(REPORT_FILE),
        header,
    });
    CURRENT.store(Box::into_raw(prepared), Ordering::Release);
}

// /tmp is shared between users on Linux; Windows and macOS temp dirs are per-user.
fn report_dir() -> PathBuf {
    #[cfg(target_os = "linux")]
    if let Some(dirs) = BaseDirs::new() {
        return dirs.cache_dir().to_path_buf();
    }
    std::env::temp_dir()
}

pub fn done() {
    DONE.store(true, Ordering::Release);
}

fn current() -> Option<&'static Prepared> {
    if DONE.load(Ordering::Acquire) {
        return None;
    }
    unsafe { CURRENT.load(Ordering::Acquire).as_ref() }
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

fn report(prepared: &Prepared, info: &PanicHookInfo<'_>) {
    let summary = panic_summary(info);
    let text = format!(
        "{}{summary}\n\n{}\n",
        prepared.header,
        std::backtrace::Backtrace::force_capture()
    );

    let saved = create(&prepared.path)
        .and_then(|mut file| file.write_all(text.as_bytes()))
        .is_ok();
    eprintln!("{text}");
    notify(prepared, &summary, saved);
}

fn create(path: &Path) -> std::io::Result<File> {
    #[cfg(target_os = "linux")]
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    options.mode(0o600);
    options.open(path)
}

fn notify(prepared: &Prepared, summary: &str, saved: bool) {
    if cfg!(not(debug_assertions)) {
        let mut message = format!(
            "OneClient crashed while {}.\n\n{summary}\n\n",
            prepared.stage
        );
        if saved {
            let _ = write!(
                message,
                "Details were saved to:\n{}\n\nPlease send that file to Polyfrost support.",
                prepared.path.display()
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
    use std::io::Write;

    const SIGABRT: c_int = 22;

    type SignalHandler = extern "C" fn(c_int);
    type InvalidParameterHandler = extern "C" fn(*const u16, *const u16, *const u16, u32, usize);

    unsafe extern "C" {
        fn signal(sig: c_int, handler: SignalHandler) -> usize;
        fn _set_invalid_parameter_handler(
            handler: InvalidParameterHandler,
        ) -> Option<InvalidParameterHandler>;
        fn _invoke_watson(
            expression: *const u16,
            function: *const u16,
            file: *const u16,
            line: u32,
            reserved: usize,
        ) -> !;
    }

    pub(super) fn install() {
        unsafe {
            signal(SIGABRT, on_abort);
            _set_invalid_parameter_handler(on_invalid_parameter);
        }
    }

    fn write(cause: &str) {
        let Some(prepared) = super::current() else {
            return;
        };
        let saved = super::create(&prepared.path)
            .and_then(|mut file| {
                file.write_all(prepared.header.as_bytes())?;
                file.write_all(cause.as_bytes())?;
                file.write_all(b"\n")
            })
            .is_ok();
        super::notify(prepared, cause, saved);
    }

    extern "C" fn on_abort(_sig: c_int) {
        write("a native component called abort()");
    }

    extern "C" fn on_invalid_parameter(
        expression: *const u16,
        function: *const u16,
        file: *const u16,
        line: u32,
        reserved: usize,
    ) {
        write("the C runtime rejected an invalid parameter");
        unsafe { _invoke_watson(expression, function, file, line, reserved) }
    }
}
