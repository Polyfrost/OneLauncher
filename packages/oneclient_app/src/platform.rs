use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use freya::prelude::{
    Code, GpuPreference, Key, Modifiers, Platform, RendererContext, RendererPreference,
    WindowConfig, WinitPlatformExt, spawn_global,
};
use freya::radio::RadioStation;
use freya::winit::window::{Window, WindowId};
use freya_core::integration::{KeyboardEventName, PlatformEvent};
use freya_winit::plugins::PluginHandle;
use oneclient_core::settings::{AppIcon, LaunchBehaviour};

use crate::state::{AppChannel, AppState};

thread_local! {
    /// `None` while the main window is closed to the background
    static MAIN_WINDOW: Cell<Option<WindowId>> = const { Cell::new(None) };
    static REOPENING: Cell<bool> = const { Cell::new(false) };
    static MAIN_WINDOW_CONFIG: RefCell<Option<Box<dyn Fn() -> WindowConfig>>> =
        const { RefCell::new(None) };
}

#[must_use]
pub fn renderer() -> RendererPreference {
    if cfg!(all(target_os = "windows", target_arch = "aarch64"))
        && std::env::var_os("FREYA_RENDERER").is_none()
    {
        RendererPreference::Vulkan {
            gpu_preference: GpuPreference::Auto,
        }
    } else {
        RendererPreference::Auto
    }
}

/// Builds the main window again after it was closed to the background
pub fn set_main_window_config(config: impl Fn() -> WindowConfig + 'static) {
    MAIN_WINDOW_CONFIG.set(Some(Box::new(config)));
}

/// Called from the main window's root so window ops target it from anywhere, including global tasks
pub fn register_main_window(id: WindowId) {
    MAIN_WINDOW.set(Some(id));
}

#[must_use]
pub fn main_window() -> Option<WindowId> {
    MAIN_WINDOW.get()
}

#[must_use]
pub fn type_line_break() -> bool {
    if MAIN_WINDOW_CONFIG.with_borrow(Option::is_none) {
        return false;
    }

    let window = Platform::window_id();
    drop(
        Platform::get().post_callback(move |ctx: &mut RendererContext| {
            PluginHandle::new(ctx.proxy).send_platform_event(
                PlatformEvent::Keyboard {
                    name: KeyboardEventName::KeyDown,
                    key: Key::Character("\n".into()),
                    code: Code::Unidentified,
                    modifiers: Modifiers::empty(),
                },
                window,
            );
        }),
    );
    true
}

fn current_app_icon() -> AppIcon {
    crate::launcher::state().map_or_else(
        |_| launch_app_icon(),
        |state| state.settings.read().app_icon,
    )
}

#[must_use]
pub fn app_icon_png(icon: AppIcon) -> &'static [u8] {
    match icon {
        AppIcon::Light => include_bytes!("../icons/128x128.png"),
        AppIcon::Dark => include_bytes!("../icons/app-icon-dark-256.png"),
    }
}

#[must_use]
pub fn app_icon_needs_restart() -> bool {
    #[cfg(target_os = "macos")]
    return false;
    #[cfg(not(target_os = "macos"))]
    oneclient_protocol::app_icon::needs_restart()
}

static LAUNCH_APP_ICON: std::sync::OnceLock<AppIcon> = std::sync::OnceLock::new();

pub fn set_launch_app_icon(icon: AppIcon) {
    let _ = LAUNCH_APP_ICON.set(icon);
}

#[must_use]
pub fn launch_app_icon() -> AppIcon {
    LAUNCH_APP_ICON.get().copied().unwrap_or_default()
}

pub fn set_current_window_icon(window: &Window) {
    set_window_icon(window, current_app_icon());
}

#[cfg_attr(target_os = "macos", allow(unused_variables))]
pub fn set_window_icon(window: &Window, icon: AppIcon) {
    #[cfg(not(target_os = "macos"))]
    {
        #[cfg(target_os = "windows")]
        let dark = icon == AppIcon::Dark;
        let icon = freya::prelude::LaunchConfig::window_icon(app_icon_png(icon));
        #[cfg(target_os = "windows")]
        {
            use freya::winit::platform::windows::WindowExtWindows;
            window.set_taskbar_icon(dark.then(|| icon.clone()));
        }
        window.set_window_icon(Some(icon));
    }
}

#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
pub fn apply_app_icon(icon: AppIcon) {
    #[cfg(target_os = "macos")]
    macos::set_app_icon(match icon {
        AppIcon::Light => None,
        AppIcon::Dark => Some(include_bytes!("../icons/app-icon-dark.png")),
    });
    #[cfg(not(target_os = "macos"))]
    {
        let platform = Platform::get();
        spawn_global(async move {
            let installed = tokio::task::spawn_blocking(|| {
                let dark = || current_app_icon() == AppIcon::Dark;
                oneclient_protocol::app_icon::apply(dark, None)
            });
            if let Ok(Err(err)) = installed.await {
                tracing::warn!("could not update the installed app icon: {err:#}");
            }
            let set_window_icons = || {
                drop(platform.post_callback(|ctx: &mut RendererContext| {
                    for window in ctx.windows.values() {
                        set_current_window_icon(window.window());
                    }
                }));
            };
            set_window_icons();
            #[cfg(target_os = "linux")]
            {
                const GTK_ICON_RESCAN: std::time::Duration = std::time::Duration::from_secs(6);
                tokio::time::sleep(GTK_ICON_RESCAN).await;
                set_window_icons();
            }
        });
    }
}

pub fn focus_window() {
    let Some(id) = MAIN_WINDOW.get() else {
        reopen_main_window();
        return;
    };

    Platform::get().with_window(id, |win| {
        win.set_visible(true);
        win.set_minimized(false);
        win.focus_window();
    });
}

fn reopen_main_window() {
    if REOPENING.replace(true) {
        return;
    }
    let Some(config) = MAIN_WINDOW_CONFIG.with_borrow(|build| build.as_ref().map(|build| build()))
    else {
        REOPENING.set(false);
        return;
    };

    let platform = Platform::get();
    spawn_global(async move {
        let id = platform.launch_window(config).await;
        MAIN_WINDOW.set(Some(id));
        REOPENING.set(false);
        platform.focus_window(id);
    });
}

/// Closes the main window, the process (game tracking, tray, IPC) keeps running.
/// Only real way to get it off screen on Wayland, which can't hide windows. On macOS
/// the app stays in the Dock like any closed Mac window and clicking it reopens
pub fn hide_window() {
    let Some(id) = MAIN_WINDOW.get() else { return };

    crate::view::chat::close_chat_window();
    MAIN_WINDOW.set(None);
    Platform::get().close_window(id);
}

pub fn close() {
    let background =
        crate::launcher::state().is_ok_and(|state| state.settings.read().run_in_background);
    if background { hide_window() } else { quit() }
}

pub fn quit() {
    exit(false);
}

pub fn restart() {
    exit(true);
}

fn exit(restart: bool) {
    let platform = Platform::get();
    spawn_global(async move {
        oneclient_cli::ipc::release().await;
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            oneclient_cli::ipc::settle(),
        )
        .await;
        if let Ok(state) = crate::launcher::state() {
            if restart
                && let Err(err) =
                    oneclient_core::settings::store::save_current_settings(&state.settings).await
            {
                tracing::warn!("couldn't save settings before restarting: {err:#}");
            }
            oneclient_core::shutdown(&state).await;
        }
        if restart {
            let relaunched = oneclient_protocol::shortcut::launcher_exe().and_then(|exe| {
                let mut command = std::process::Command::new(exe);
                oneclient_common::process::strip_appimage_env(&mut command);
                Ok(command.spawn()?)
            });
            if let Err(err) = relaunched {
                tracing::warn!("couldn't restart OneClient: {err:#}");
            }
        }
        drop(platform.post_callback(|ctx| ctx.exit()));
    });
}

pub fn follow_game(
    station: &RadioStation<AppState, AppChannel>,
    launched: &HashSet<i64>,
    previous: Option<i64>,
) -> Option<i64> {
    let (current, any, behaviour) = {
        let state = station.peek();
        (
            state
                .game
                .running_clusters()
                .filter(|id| launched.contains(id))
                .min(),
            state.game.running_clusters().next().is_some(),
            state.settings.settings.launch_behaviour,
        )
    };

    tray::set_game_running(any);

    if current == previous {
        return previous;
    }

    match (behaviour, current.is_some()) {
        (LaunchBehaviour::HideWhilePlaying, true) => hide_window(),
        (LaunchBehaviour::HideWhilePlaying, false) => focus_window(),
        (LaunchBehaviour::CloseLauncher, true) => quit(),
        _ => {}
    }

    current
}

pub fn open_url(url: &str) {
    let url = url.to_owned();
    std::thread::spawn(move || {
        if let Err(err) = oneclient_protocol::open::url(&url) {
            tracing::warn!("{err:#}");
        }
    });
}

/// For paths the launcher itself produced, which carry no url scheme.
pub fn open_path(path: &str) {
    let path = path.to_owned();
    std::thread::spawn(move || {
        if let Err(err) = oneclient_protocol::open::path(&path) {
            tracing::warn!("{err:#}");
        }
    });
}

pub fn reveal_file(path: std::path::PathBuf) {
    std::thread::spawn(move || {
        if let Err(err) = select_in_file_manager(&path) {
            tracing::debug!(%err, "failed to select {}, opening its folder", path.display());
            if let Some(dir) = path.parent()
                && let Err(err) = oneclient_protocol::open::path(dir)
            {
                tracing::warn!("{err:#}");
            }
        }
    });
}

#[cfg(target_os = "windows")]
fn select_in_file_manager(path: &std::path::Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;

    std::process::Command::new("explorer")
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn()
        .map(drop)
}

#[cfg(target_os = "macos")]
fn select_in_file_manager(path: &std::path::Path) -> std::io::Result<()> {
    let status = std::process::Command::new("open")
        .arg("-R")
        .arg(path)
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "open -R exited with {status}"
        )))
    }
}

#[cfg(target_os = "linux")]
fn select_in_file_manager(path: &std::path::Path) -> std::io::Result<()> {
    let uri = url::Url::from_file_path(path)
        .map_err(|()| std::io::Error::other("not an absolute path"))?;
    zbus::blocking::Connection::session()
        .and_then(|connection| {
            connection.call_method(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                Some("org.freedesktop.FileManager1"),
                "ShowItems",
                &(vec![uri.as_str()], ""),
            )
        })
        .map(drop)
        .map_err(std::io::Error::other)
}

/// winit can't see the desktop color scheme on Linux, so ask the settings portal.
/// Calls `on_change` with `true` for dark and `false` for light, once at startup and then on
/// every change. It blocks while the portal is around, so keep it off the UI thread
#[cfg(target_os = "linux")]
pub fn watch_portal_color_scheme(mut on_change: impl FnMut(bool)) -> zbus::Result<()> {
    use zbus::zvariant::OwnedValue;

    const NAMESPACE: &str = "org.freedesktop.appearance";
    const KEY: &str = "color-scheme";

    let connection = zbus::blocking::Connection::session()?;
    let proxy = zbus::blocking::Proxy::new(
        &connection,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.Settings",
    )?;
    // subscribe before the first read so a change in between is not lost
    let changes = proxy.receive_signal_with_args("SettingChanged", &[(0, NAMESPACE), (1, KEY)])?;
    let initial: OwnedValue = proxy
        .call("ReadOne", &(NAMESPACE, KEY))
        .or_else(|_| proxy.call("Read", &(NAMESPACE, KEY)))?;
    if let Some(dark) = scheme_is_dark(&initial) {
        on_change(dark);
    }
    for message in changes {
        let Ok((_, _, value)) = message.body().deserialize::<(String, String, OwnedValue)>() else {
            continue;
        };
        if let Some(dark) = scheme_is_dark(&value) {
            on_change(dark);
        }
    }
    Ok(())
}

/// 0 is no preference, 1 is dark and 2 is light. `Read` wraps the u32 in an extra variant
#[cfg(target_os = "linux")]
fn scheme_is_dark(value: &zbus::zvariant::Value<'_>) -> Option<bool> {
    use zbus::zvariant::Value;

    match value {
        Value::U32(1) => Some(true),
        Value::U32(2) => Some(false),
        Value::Value(inner) => scheme_is_dark(inner),
        _ => None,
    }
}

pub async fn copy_image_to_clipboard(path: std::path::PathBuf) -> Result<(), String> {
    crate::launcher::off_ui_blocking(move || write_clipboard_image(&path)).await
}

fn write_clipboard_image(path: &std::path::Path) -> Result<(), String> {
    let img = image::open(path)
        .map_err(|err| format!("could not decode screenshot: {err}"))?
        .into_rgba8();
    let data = arboard::ImageData {
        width: img.width() as usize,
        height: img.height() as usize,
        bytes: std::borrow::Cow::Owned(img.into_raw()),
    };

    #[cfg(target_os = "linux")]
    {
        // X11 and Wayland can stop serving the image when the clipboard handle is dropped.
        static CLIPBOARD: std::sync::Mutex<Option<arboard::Clipboard>> =
            std::sync::Mutex::new(None);
        let mut stored = CLIPBOARD.lock().map_err(|err| err.to_string())?;
        let clipboard = match stored.as_mut() {
            Some(clipboard) => clipboard,
            None => stored.insert(arboard::Clipboard::new().map_err(|err| err.to_string())?),
        };
        clipboard.set_image(data).map_err(|err| err.to_string())
    }

    #[cfg(not(target_os = "linux"))]
    {
        arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_image(data))
            .map_err(|err| err.to_string())
    }
}

pub mod tray {
    use std::cell::RefCell;

    use freya::prelude::{LaunchConfig, RendererContext};
    use freya::tray::menu::{Menu, MenuItem, PredefinedMenuItem};
    use freya::tray::{TrayEvent, TrayIcon, TrayIconBuilder};

    use crate::constants;
    use crate::i18n::t;
    use oneclient_cli::ipc::{self, IpcCommand};

    const OPEN_ID: &str = "oneclient.open";
    const PLAY_ID: &str = "oneclient.play";
    const STOP_ID: &str = "oneclient.stop";
    const LOGS_ID: &str = "oneclient.logs";
    const QUIT_ID: &str = "oneclient.quit";
    #[cfg(target_os = "macos")]
    const HELP_ID: &str = "oneclient.help";
    #[cfg(target_os = "macos")]
    const REPORT_ID: &str = "oneclient.report";
    #[cfg(target_os = "macos")]
    const HELP_URL: &str = "https://discord.gg/polyfrost";
    #[cfg(target_os = "macos")]
    const REPORT_URL: &str = "https://github.com/Polyfrost/OneLauncher/issues/new/choose";

    #[cfg(target_os = "macos")]
    const ICON: &[u8] = include_bytes!("../icons/tray.png");
    #[cfg(not(target_os = "macos"))]
    const ICON: &[u8] = include_bytes!("../icons/64x64.png");

    thread_local! {
        static GAME_ITEMS: RefCell<Vec<MenuItem>> = const { RefCell::new(Vec::new()) };
        #[cfg(target_os = "macos")]
        static MENU_BAR: RefCell<Option<Menu>> = const { RefCell::new(None) };
    }

    pub(super) fn set_game_running(running: bool) {
        GAME_ITEMS.with_borrow(|items| {
            for item in items {
                item.set_enabled(running);
            }
        });
    }

    pub fn build() -> TrayIcon {
        let live_on_linux = cfg!(target_os = "linux");
        let stop = MenuItem::with_id(STOP_ID, t("oneclient.tray.stop_game"), live_on_linux, None);
        let logs = MenuItem::with_id(LOGS_ID, t("oneclient.tray.show_logs"), live_on_linux, None);

        let menu = Menu::with_items(&[
            &MenuItem::with_id(OPEN_ID, t("oneclient.tray.open"), true, None),
            &MenuItem::with_id(PLAY_ID, t("oneclient.tray.play_last"), true, None),
            &PredefinedMenuItem::separator(),
            &stop,
            &logs,
            &PredefinedMenuItem::separator(),
            &MenuItem::with_id(QUIT_ID, t("oneclient.tray.quit"), true, None),
        ])
        .expect("failed to build the tray menu");

        GAME_ITEMS.with_borrow_mut(|items| *items = vec![stop, logs]);

        #[cfg(target_os = "macos")]
        install_menu_bar();

        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(constants::WINDOW_TITLE)
            .with_menu_on_left_click(!cfg!(target_os = "windows"));
        #[cfg(target_os = "macos")]
        let builder = builder.with_icon_templated(LaunchConfig::tray_icon(ICON));
        #[cfg(not(target_os = "macos"))]
        let builder = builder.with_icon(LaunchConfig::tray_icon(ICON));

        builder.build().expect("failed to create the tray icon")
    }

    pub fn handle(event: TrayEvent, _ctx: RendererContext<'_>) {
        let command = match event {
            TrayEvent::Menu(menu) => match menu.id.0.as_str() {
                OPEN_ID => IpcCommand::Focus,
                PLAY_ID => return play_last(),
                STOP_ID => IpcCommand::Stop,
                LOGS_ID => IpcCommand::Logs,
                QUIT_ID => IpcCommand::Quit,
                #[cfg(target_os = "macos")]
                HELP_ID => return super::open_url(HELP_URL),
                #[cfg(target_os = "macos")]
                REPORT_ID => return super::open_url(REPORT_URL),
                _ => return,
            },
            #[cfg(target_os = "windows")]
            TrayEvent::Icon(freya::tray::TrayIconEvent::Click {
                button: freya::tray::MouseButton::Left,
                button_state: freya::tray::MouseButtonState::Up,
                ..
            }) => IpcCommand::Focus,
            TrayEvent::Icon(_) => return,
        };
        ipc::send(command);
    }

    /// winit only builds the app menu, so the menu bar had no Help menu. It's set up with the
    /// tray because menu clicks reach the app through the tray handler
    #[cfg(target_os = "macos")]
    fn install_menu_bar() {
        use freya::tray::menu::Submenu;

        let app_menu = Submenu::with_items(
            constants::WINDOW_TITLE,
            true,
            &[
                &PredefinedMenuItem::about(None, None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::services(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::hide(None),
                &PredefinedMenuItem::hide_others(None),
                &PredefinedMenuItem::show_all(None),
                &PredefinedMenuItem::separator(),
                &PredefinedMenuItem::quit(None),
            ],
        );
        let help_menu = Submenu::with_items(
            t("oneclient.tray.menu_bar.help"),
            true,
            &[
                &MenuItem::with_id(HELP_ID, t("oneclient.tray.menu_bar.get_help"), true, None),
                &MenuItem::with_id(
                    REPORT_ID,
                    t("oneclient.tray.menu_bar.report_issue"),
                    true,
                    None,
                ),
            ],
        );
        let (Ok(app_menu), Ok(help_menu)) = (app_menu, help_menu) else {
            tracing::warn!("failed to build the menu bar");
            return;
        };

        let Ok(menu) = Menu::with_items(&[&app_menu, &help_menu]) else {
            tracing::warn!("failed to build the menu bar");
            return;
        };
        menu.init_for_nsapp();
        // Gives it the system search field
        help_menu.set_as_help_menu_for_nsapp();
        MENU_BAR.with_borrow_mut(|bar| *bar = Some(menu));
    }

    fn play_last() {
        tokio::spawn(async {
            let Ok(state) = crate::launcher::state() else {
                return;
            };
            let Ok(clusters) = state.clusters.list().await else {
                return;
            };
            if let Some(cluster) = crate::utils::sort_clusters_for_home(clusters)
                .into_iter()
                .next()
            {
                ipc::send(IpcCommand::Launch(cluster.folder_name));
            }
        });
    }
}

/// Left alone, Windows opens each new window a step lower than the last, which runs off the bottom
/// of a small screen. Opens in the middle instead, no larger than the screen has room for.
#[cfg(not(target_os = "macos"))]
pub fn centered_on_screen(
    attrs: freya::winit::window::WindowAttributes,
    event_loop: &freya::winit::event_loop::ActiveEventLoop,
    size: (f64, f64),
    min: (f64, f64),
) -> freya::winit::window::WindowAttributes {
    use freya::winit::dpi::{LogicalSize, PhysicalPosition};

    let Some(monitor) = opening_monitor(event_loop) else {
        return attrs;
    };
    let scale = monitor.scale_factor();
    let (origin, room) = usable_area(&monitor);
    let room = room.to_logical::<f64>(scale);
    let (width, height, left, top) = placed_window((room.width, room.height), size, min);
    attrs
        .with_inner_size(LogicalSize::new(width, height))
        .with_position(PhysicalPosition::new(
            origin.x + (left * scale).round() as i32,
            origin.y + (top * scale).round() as i32,
        ))
}

/// The screen the user is working on. Only Windows needs the window placed
#[cfg(not(target_os = "macos"))]
fn opening_monitor(
    event_loop: &freya::winit::event_loop::ActiveEventLoop,
) -> Option<freya::winit::monitor::MonitorHandle> {
    #[cfg(target_os = "windows")]
    return event_loop
        .available_monitors()
        .find(frame::holds_pointer)
        .or_else(|| event_loop.primary_monitor());
    #[cfg(not(target_os = "windows"))]
    {
        let _ = event_loop;
        None
    }
}

/// The screen without its taskbar, wherever that sits
#[cfg(not(target_os = "macos"))]
fn usable_area(
    monitor: &freya::winit::monitor::MonitorHandle,
) -> (
    freya::winit::dpi::PhysicalPosition<i32>,
    freya::winit::dpi::PhysicalSize<u32>,
) {
    #[cfg(target_os = "windows")]
    if let Some(area) = frame::monitor_work_area(monitor) {
        return area;
    }
    (monitor.position(), monitor.size())
}

/// Width, height, left and top of a window of `size` centered in `room`
#[cfg(any(not(target_os = "macos"), test))]
fn placed_window(room: (f64, f64), size: (f64, f64), min: (f64, f64)) -> (f64, f64, f64, f64) {
    let width = size.0.min(room.0).max(min.0);
    let height = size.1.min(room.1).max(min.1);
    (
        width,
        height,
        ((room.0 - width) / 2.).max(0.),
        ((room.1 - height) / 2.).max(0.),
    )
}

/// winit drops a maximize request made while the X11 window is still hidden
/// (rust-windowing/winit#2360), so the request is repeated once the window exists.
/// Remove this once the winit pinned by freya contains that fix.
#[cfg(target_os = "linux")]
fn maximize_on_x11(window: &freya::winit::window::Window) {
    if on_x11(window) {
        window.set_maximized(true);
    }
}

#[cfg(target_os = "linux")]
fn on_x11(window: &freya::winit::window::Window) -> bool {
    use freya::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};

    matches!(
        window.window_handle().map(|handle| handle.as_raw()),
        Ok(RawWindowHandle::Xlib(_) | RawWindowHandle::Xcb(_))
    )
}

pub mod fit {
    use freya::winit::dpi::LogicalSize;
    #[cfg(any(target_os = "windows", target_os = "linux", test))]
    use freya::winit::dpi::{PhysicalPosition, PhysicalSize};
    use freya::winit::window::Window;

    #[cfg(any(target_os = "windows", target_os = "linux", test))]
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct Area {
        pub(super) position: PhysicalPosition<i32>,
        pub(super) size: PhysicalSize<u32>,
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    pub fn fit_to_screen(window: &Window, min_size: LogicalSize<f64>) {
        let Some((current, screen)) = areas(window) else {
            return;
        };
        let fitted = clamp(current, screen);

        if fitted.size != current.size {
            let inner = window.inner_size();
            let size = PhysicalSize::new(
                (fitted.size.width + inner.width).saturating_sub(current.size.width),
                (fitted.size.height + inner.height).saturating_sub(current.size.height),
            )
            .to_logical(window.scale_factor());
            if let Some(min_size) = lowered_min_size(min_size, size) {
                window.set_min_inner_size(Some(min_size));
            }
            let _ = window.request_inner_size(size);
        }

        #[cfg(target_os = "windows")]
        if fitted.position != current.position {
            window.set_outer_position(fitted.position);
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    pub fn fit_to_screen(_window: &Window, _min_size: LogicalSize<f64>) {}

    #[cfg(target_os = "windows")]
    fn areas(window: &Window) -> Option<(Area, Area)> {
        let current = Area {
            position: window.outer_position().ok()?,
            size: window.outer_size(),
        };
        Some((current, super::frame::work_area(window)?))
    }

    #[cfg(target_os = "linux")]
    fn areas(window: &Window) -> Option<(Area, Area)> {
        if !super::on_x11(window) {
            return None;
        }
        let monitor = window
            .current_monitor()
            .filter(|monitor| monitor.size().width > 1)?;
        let screen = Area {
            position: monitor.position(),
            size: monitor.size(),
        };
        let current = Area {
            size: window.inner_size(),
            ..screen
        };
        Some((current, screen))
    }

    #[cfg(any(target_os = "windows", target_os = "linux", test))]
    fn clamp(window: Area, screen: Area) -> Area {
        let size = PhysicalSize::new(
            window.size.width.min(screen.size.width),
            window.size.height.min(screen.size.height),
        );
        let last_x = screen.position.x + (screen.size.width - size.width) as i32;
        let last_y = screen.position.y + (screen.size.height - size.height) as i32;
        Area {
            position: PhysicalPosition::new(
                window.position.x.clamp(screen.position.x, last_x),
                window.position.y.clamp(screen.position.y, last_y),
            ),
            size,
        }
    }

    #[cfg(any(target_os = "windows", target_os = "linux", test))]
    fn lowered_min_size(min: LogicalSize<f64>, size: LogicalSize<f64>) -> Option<LogicalSize<f64>> {
        (size.width < min.width || size.height < min.height)
            .then(|| LogicalSize::new(min.width.min(size.width), min.height.min(size.height)))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn area(x: i32, y: i32, width: u32, height: u32) -> Area {
            Area {
                position: PhysicalPosition::new(x, y),
                size: PhysicalSize::new(width, height),
            }
        }

        fn full_hd(scale: f64) -> Area {
            area(0, 0, 1920, 1080 - (48. * scale) as u32)
        }

        #[test]
        fn a_window_that_fits_is_left_alone() {
            let window = area(52, 52, 1200, 800);
            assert_eq!(clamp(window, full_hd(1.)), window);
        }

        #[test]
        fn at_125_percent_the_window_only_moves_up() {
            assert_eq!(
                clamp(area(65, 65, 1500, 1000), full_hd(1.25)),
                area(65, 20, 1500, 1000)
            );
        }

        #[test]
        fn at_150_percent_the_window_also_shrinks() {
            assert_eq!(
                clamp(area(200, 78, 1800, 1200), full_hd(1.5)),
                area(120, 0, 1800, 1008)
            );
        }

        #[test]
        fn a_monitor_left_of_the_primary_keeps_its_window() {
            let screen = area(-1920, -200, 1920, 1032);
            assert_eq!(
                clamp(area(-1000, 300, 1200, 800), screen),
                area(-1200, 32, 1200, 800)
            );
        }

        #[test]
        fn the_minimum_size_drops_only_when_the_screen_is_smaller() {
            let min = LogicalSize::new(800., 600.);
            assert_eq!(lowered_min_size(min, LogicalSize::new(1200., 672.)), None);

            let screen = area(0, 0, 1366, 720);
            let fitted = clamp(area(0, 0, 1800, 1200), screen);
            assert_eq!(fitted, screen);
            assert_eq!(
                lowered_min_size(min, fitted.size.to_logical(1.5)),
                Some(LogicalSize::new(800., 480.))
            );
        }
    }
}

/// Runs on `WindowCreated` because freya shows the window just before it.
#[cfg(target_os = "linux")]
pub struct MaximizeOnShowPlugin;

#[cfg(target_os = "linux")]
impl freya_winit::plugins::FreyaPlugin for MaximizeOnShowPlugin {
    fn plugin_id(&self) -> &'static str {
        "oneclient-maximize-on-show"
    }

    fn on_event(&mut self, event: &mut freya_winit::plugins::PluginEvent, _handle: PluginHandle) {
        let freya_winit::plugins::PluginEvent::WindowCreated { window, .. } = event else {
            return;
        };
        if MAIN_WINDOW.get() == Some(window.id()) {
            maximize_on_x11(window);
        }
    }
}

#[cfg(target_os = "windows")]
pub mod frame {
    use std::sync::atomic::{AtomicBool, Ordering};

    use freya::prelude::{Area, Platform, Size2D, State};
    use freya::winit::dpi::{PhysicalPosition, PhysicalSize};
    use freya::winit::platform::windows::{CornerPreference, WindowExtWindows};
    use freya::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use freya::winit::window::Window;
    use freya_winit::plugins::{FreyaPlugin, PluginEvent, PluginHandle};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
        MonitorFromWindow, ScreenToClient,
    };
    use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT, TrackMouseEvent,
    };
    use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, GWL_STYLE, GetClientRect, GetCursorPos, GetWindowLongPtrW, HTBOTTOMRIGHT,
        HTCAPTION, HTLEFT, HTMAXBUTTON, IsIconic, IsZoomed, MINMAXINFO, STYLESTRUCT,
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW,
        SetWindowPos, WINDOWPOS, WM_DPICHANGED, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCALCSIZE, WM_NCDESTROY, WM_NCHITTEST, WM_NCLBUTTONDBLCLK,
        WM_NCLBUTTONDOWN, WM_NCLBUTTONUP, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_SIZE,
        WM_STYLECHANGING, WM_WINDOWPOSCHANGING, WS_CAPTION, WS_THICKFRAME,
    };

    use super::fit::Area as ScreenArea;

    /// The window is being dragged or resized
    static ARRANGING: AtomicBool = AtomicBool::new(false);
    static MINIMIZED_DPI_CHANGE: AtomicBool = AtomicBool::new(false);
    /// The pointer is on the maximize button, which Windows counts as outside the page
    static OVER_MAXIMIZE: AtomicBool = AtomicBool::new(false);
    /// The pointer went over the maximize button and hasn't come back to the page since. Leaving the
    /// window doesn't end it: picking a snap layout happens outside, and needs the frame
    static SNAPPING: AtomicBool = AtomicBool::new(false);
    /// The main window runs without its frame styles, see `install`
    static FRAMELESS: AtomicBool = AtomicBool::new(false);

    /// `Some` overrides the GPU detection, from `window_frame_fix` in settings.json
    pub struct FramePlugin(pub Option<bool>);

    impl FreyaPlugin for FramePlugin {
        fn plugin_id(&self) -> &'static str {
            "oneclient-window-frame"
        }

        fn on_event(&mut self, event: &mut PluginEvent, _handle: PluginHandle) {
            let PluginEvent::WindowCreated {
                window,
                graphics_driver,
                gpu_name,
                runner,
                ..
            } = event
            else {
                return;
            };

            let Some(hwnd) = hwnd(window) else {
                return;
            };
            install_window_fixes(hwnd);
            if window.is_decorated() {
                return;
            }

            if super::main_window() == Some(window.id()) {
                let platform = runner.run_in(|| Platform::get().current_window());
                if unsafe { SetWindowSubclass(hwnd, Some(resize), 1, 0) }.as_bool() {
                    MAIN_SIZE.set(Some((hwnd, platform.root_size, platform.scale_factor)));
                } else {
                    tracing::warn!("failed to register the main window resize handler");
                }
            }

            let gpu = gpu_name.unwrap_or("an unknown GPU");
            let composes_frame = *graphics_driver != "OpenGL"
                || gpu.contains("NVIDIA")
                || gpu.contains("Arc")
                || (gpu.contains(" RX ") && !gpu.contains("Vega"));
            match self.0 {
                Some(true) => install(hwnd, gpu),
                Some(false) => decorate(window, hwnd),
                None if composes_frame => decorate(window, hwnd),
                None if gpu.contains("Intel") => install(hwnd, gpu),
                None => {}
            }
        }
    }

    type WindowSizeState = (HWND, State<Size2D>, State<f64>);

    // Freya 0.5.4 normally publishes root_size after measuring the resized
    // window. Notify the layout subscribers before winit queues the redraw so
    // fixed-size panels and the new client area change on the same frame.
    thread_local! {
        static MAIN_SIZE: std::cell::Cell<Option<WindowSizeState>> = const { std::cell::Cell::new(None) };
    }

    thread_local! {
        static MAXIMIZE: std::cell::Cell<Option<(u32, Area)>> = const { std::cell::Cell::new(None) };
    }

    /// Where the main window draws its maximize button. Windows has to know, to open its snap
    /// layouts when the pointer rests there.
    #[derive(Clone, Copy)]
    pub struct MaximizeArea(u32);

    impl MaximizeArea {
        pub fn next() -> Self {
            thread_local!(static NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) });
            Self(NEXT.replace(NEXT.get().wrapping_add(1)))
        }

        pub fn set(self, area: Area) {
            MAXIMIZE.set(Some((self.0, area)));
        }

        /// Leaves the area alone once another button has taken over
        pub fn clear(self) {
            if MAXIMIZE.get().is_some_and(|(owner, _)| owner == self.0) {
                MAXIMIZE.set(None);
            }
        }
    }

    /// Whether a point of the window, in physical pixels, is on the maximize button
    fn on_maximize(hwnd: HWND, at: POINT) -> bool {
        let Some(((_, area), (owner, _, scale))) = MAXIMIZE.get().zip(MAIN_SIZE.get()) else {
            return false;
        };
        let Some(scale) = scale.try_peek().map(|scale| *scale as f32) else {
            return false;
        };
        let (x, y) = (at.x as f32 / scale, at.y as f32 / scale);
        owner == hwnd
            && (area.min_x()..area.max_x()).contains(&x)
            && (area.min_y()..area.max_y()).contains(&y)
    }

    /// A screen position as the page's own messages carry it, when it is on the maximize button
    fn over_maximize(hwnd: HWND, mut at: POINT) -> Option<LPARAM> {
        (unsafe { ScreenToClient(hwnd, &mut at) }.as_bool() && on_maximize(hwnd, at))
            .then_some(LPARAM(((at.y as isize) << 16) | (at.x as isize & 0xffff)))
    }

    fn message_point(lparam: LPARAM) -> POINT {
        POINT {
            x: i32::from(lparam.0 as i16),
            y: i32::from((lparam.0 >> 16) as i16),
        }
    }

    fn snapping(hwnd: HWND, on: bool) {
        // Windows arranges only windows with a sizing frame
        if SNAPPING.swap(on, Ordering::Relaxed) != on && FRAMELESS.load(Ordering::Relaxed) {
            restyle(hwnd);
        }
    }

    /// Answers for the maximize button, so Windows treats it as its own and shows snap layouts.
    /// The pointer then counts as outside the page, so what it does there is passed on as if it
    /// weren't, and the button keeps working like the ones beside it.
    unsafe fn maximize_button(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> Option<LRESULT> {
        let forward = |msg, keys, at| unsafe { DefSubclassProc(hwnd, msg, WPARAM(keys), at) };
        let on_button = wparam.0 as u32 == HTMAXBUTTON;
        match msg {
            WM_NCHITTEST => {
                over_maximize(hwnd, message_point(lparam))?;
                // Windows looks for the frame as soon as it has this answer, before any move arrives
                snapping(hwnd, true);
                return Some(LRESULT(HTMAXBUTTON as isize));
            }
            WM_NCMOUSEMOVE if on_button => {
                let at = over_maximize(hwnd, message_point(lparam))?;
                OVER_MAXIMIZE.store(true, Ordering::Relaxed);
                forward(WM_MOUSEMOVE, 0, at);
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE | TME_NONCLIENT,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut track) };
            }
            // winit captures the pointer on a press, so the release arrives as an ordinary one
            WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if on_button => {
                const MK_LBUTTON: usize = 1;
                let at = over_maximize(hwnd, message_point(lparam))?;
                forward(WM_MOUSEMOVE, 0, at);
                forward(WM_LBUTTONDOWN, MK_LBUTTON, at);
            }
            WM_NCLBUTTONUP if on_button => {
                let at = over_maximize(hwnd, message_point(lparam))?;
                forward(WM_LBUTTONUP, 0, at);
            }
            // Sent when the pointer moves from the page onto the button
            WM_MOUSELEAVE if OVER_MAXIMIZE.load(Ordering::Relaxed) => {}
            WM_NCMOUSELEAVE => {
                OVER_MAXIMIZE.store(false, Ordering::Relaxed);
                forward(WM_MOUSELEAVE, 0, LPARAM(0));
                return None;
            }
            WM_MOUSEMOVE => {
                if !on_maximize(hwnd, message_point(lparam)) {
                    OVER_MAXIMIZE.store(false, Ordering::Relaxed);
                    snapping(hwnd, false);
                }
                return None;
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn logical_size(packed: u32, scale: f32) -> Option<Size2D> {
        let width = packed & 0xffff;
        let height = packed >> 16;
        (width != 0 && height != 0 && scale > 0. && scale.is_finite())
            .then(|| Size2D::new(width as f32, height as f32) / scale)
    }

    unsafe extern "system" fn resize(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        _data: usize,
    ) -> LRESULT {
        if let Some(result) = unsafe { maximize_button(hwnd, msg, wparam, lparam) } {
            return result;
        }
        if msg == WM_SIZE {
            if let Some((owner, mut size, scale)) = MAIN_SIZE.get()
                && owner == hwnd
                && let Some(scale) = scale.try_peek()
                && let Some(next) = logical_size(lparam.0 as u32, *scale as f32)
                && size.try_peek().is_some_and(|current| *current != next)
                && let Some(mut current) = size.try_write()
            {
                *current = next;
            }
        } else if msg == WM_NCDESTROY {
            if MAIN_SIZE.get().is_some_and(|(owner, ..)| owner == hwnd) {
                MAIN_SIZE.set(None);
                // The next main window starts without the pointer on its button
                OVER_MAXIMIZE.store(false, Ordering::Relaxed);
                SNAPPING.store(false, Ordering::Relaxed);
                FRAMELESS.store(false, Ordering::Relaxed);
            }
            let _ = unsafe { RemoveWindowSubclass(hwnd, Some(resize), id) };
        }
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }

    fn hwnd(window: &Window) -> Option<HWND> {
        match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as _)),
            _ => None,
        }
    }

    fn decorate(window: &Window, hwnd: HWND) {
        window.set_corner_preference(CornerPreference::Round);

        let margins = MARGINS {
            cxLeftWidth: 1,
            cxRightWidth: 1,
            // With any frame at the top, Windows never shows snap layouts for our maximize button
            cyTopHeight: 0,
            cyBottomHeight: 1,
        };
        if let Err(err) = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) } {
            tracing::warn!("failed to extend the window frame for its shadow: {err}");
        }
    }

    fn install(hwnd: HWND, gpu: &str) {
        if !unsafe { SetWindowSubclass(hwnd, Some(subclass), 1, 0) }.as_bool() {
            tracing::warn!("failed to subclass the window for the {gpu} frame fix");
            return;
        }
        if MAIN_SIZE.get().is_some_and(|(owner, ..)| owner == hwnd) {
            FRAMELESS.store(true, Ordering::Relaxed);
        }
        restyle(hwnd);
        tracing::info!("dropped the window frame styles for {gpu} on OpenGL");
    }

    fn install_window_fixes(hwnd: HWND) {
        if !unsafe { SetWindowSubclass(hwnd, Some(window_fixes), 2, 0) }.as_bool() {
            tracing::warn!("failed to subclass the window for the DPI and drag fixes");
        }
    }

    unsafe extern "system" fn window_fixes(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_DPICHANGED if has_no_client_area(hwnd) => {
                    MINIMIZED_DPI_CHANGE.store(true, Ordering::Relaxed);
                    let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                    MINIMIZED_DPI_CHANGE.store(false, Ordering::Relaxed);
                    result
                }
                WM_WINDOWPOSCHANGING
                    if MINIMIZED_DPI_CHANGE.load(Ordering::Relaxed) && has_no_client_area(hwnd) =>
                {
                    let pos = &mut *(lparam.0 as *mut WINDOWPOS);
                    pos.flags |= SWP_NOMOVE | SWP_NOSIZE;
                    DefSubclassProc(hwnd, msg, wparam, lparam)
                }
                WM_NCLBUTTONDOWN => {
                    let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                    // The drag is over by now. If the button was let go before Windows could start
                    // it, winit never hears that and ignores every later drag
                    DefSubclassProc(hwnd, WM_EXITSIZEMOVE, WPARAM(0), LPARAM(0));
                    result
                }
                WM_NCDESTROY => {
                    let _ = RemoveWindowSubclass(hwnd, Some(window_fixes), 2);
                    DefSubclassProc(hwnd, msg, wparam, lparam)
                }
                _ => DefSubclassProc(hwnd, msg, wparam, lparam),
            }
        }
    }

    fn has_no_client_area(hwnd: HWND) -> bool {
        if unsafe { IsIconic(hwnd) }.as_bool() {
            return true;
        }
        let mut rect = RECT::default();
        unsafe { GetClientRect(hwnd, &mut rect) }.is_ok()
            && (rect.right <= rect.left || rect.bottom <= rect.top)
    }

    /// Whether Windows needs the sizing frame back for now
    fn wants_frame() -> bool {
        ARRANGING.load(Ordering::Relaxed) || SNAPPING.load(Ordering::Relaxed)
    }

    fn frame_styles(style: u32) -> u32 {
        if wants_frame() {
            (style & !WS_CAPTION.0) | WS_THICKFRAME.0
        } else {
            style & !(WS_CAPTION.0 | WS_THICKFRAME.0)
        }
    }

    pub(super) fn holds_pointer(monitor: &freya::winit::monitor::MonitorHandle) -> bool {
        use freya::winit::platform::windows::MonitorHandleExtWindows;

        let mut at = POINT::default();
        unsafe { GetCursorPos(&mut at) }.is_ok()
            && unsafe { MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST) }.0 as isize
                == monitor.hmonitor()
    }

    pub(super) fn monitor_work_area(
        monitor: &freya::winit::monitor::MonitorHandle,
    ) -> Option<(
        freya::winit::dpi::PhysicalPosition<i32>,
        freya::winit::dpi::PhysicalSize<u32>,
    )> {
        use freya::winit::platform::windows::MonitorHandleExtWindows;

        let work = info_of(HMONITOR(monitor.hmonitor() as *mut _))?.rcWork;
        Some((
            (work.left, work.top).into(),
            (
                (work.right - work.left).max(0) as u32,
                (work.bottom - work.top).max(0) as u32,
            )
                .into(),
        ))
    }

    fn monitor_info(hwnd: HWND) -> Option<MONITORINFO> {
        info_of(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) })
    }

    fn info_of(monitor: HMONITOR) -> Option<MONITORINFO> {
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetMonitorInfoW(monitor, &mut info) }
            .as_bool()
            .then_some(info)
    }

    pub(super) fn work_area(window: &Window) -> Option<ScreenArea> {
        let work = monitor_info(hwnd(window)?)?.rcWork;
        Some(ScreenArea {
            position: PhysicalPosition::new(work.left, work.top),
            size: PhysicalSize::new(
                (work.right - work.left) as u32,
                (work.bottom - work.top) as u32,
            ),
        })
    }

    fn restyle(hwnd: HWND) {
        let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
        unsafe { SetWindowLongPtrW(hwnd, GWL_STYLE, frame_styles(style) as isize) };

        let flags = SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE;
        let zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
        let result = unsafe {
            match monitor_info(hwnd).filter(|_| zoomed) {
                Some(MONITORINFO { rcWork: work, .. }) => SetWindowPos(
                    hwnd,
                    None,
                    work.left,
                    work.top,
                    work.right - work.left,
                    work.bottom - work.top,
                    flags,
                ),
                None => SetWindowPos(hwnd, None, 0, 0, 0, 0, flags | SWP_NOMOVE | SWP_NOSIZE),
            }
        };
        if let Err(err) = result {
            tracing::warn!("failed to apply the window frame styles: {err}");
        }
    }

    unsafe extern "system" fn subclass(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        _id: usize,
        _data: usize,
    ) -> LRESULT {
        unsafe {
            match msg {
                WM_STYLECHANGING if wparam.0 as i32 == GWL_STYLE.0 => {
                    let change = &mut *(lparam.0 as *mut STYLESTRUCT);
                    change.styleNew = frame_styles(change.styleNew);
                    DefSubclassProc(hwnd, msg, wparam, lparam)
                }
                WM_NCCALCSIZE if !wants_frame() => DefWindowProcW(hwnd, msg, wparam, lparam),
                // Without a sizing frame Windows doesn't restore a maximized window that is dragged
                // down, or snap one dragged to a screen edge
                WM_NCLBUTTONDOWN
                    if wparam.0 as u32 == HTCAPTION
                        || (HTLEFT..=HTBOTTOMRIGHT).contains(&(wparam.0 as u32)) =>
                {
                    ARRANGING.store(true, Ordering::Relaxed);
                    restyle(hwnd);
                    let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                    ARRANGING.store(false, Ordering::Relaxed);
                    restyle(hwnd);
                    result
                }
                WM_GETMINMAXINFO => {
                    let result = DefSubclassProc(hwnd, msg, wparam, lparam);
                    if let Some(info) = monitor_info(hwnd) {
                        let (work, monitor) = (info.rcWork, info.rcMonitor);
                        let limits = &mut *(lparam.0 as *mut MINMAXINFO);
                        limits.ptMaxPosition = POINT {
                            x: work.left - monitor.left,
                            y: work.top - monitor.top,
                        };
                        limits.ptMaxSize = POINT {
                            x: work.right - work.left,
                            y: work.bottom - work.top,
                        };
                    }
                    result
                }
                WM_NCDESTROY => {
                    let _ = RemoveWindowSubclass(hwnd, Some(subclass), 1);
                    DefSubclassProc(hwnd, msg, wparam, lparam)
                }
                _ => DefSubclassProc(hwnd, msg, wparam, lparam),
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub mod macos {
    use std::time::Duration;

    pub fn loop_memory_collector() {
        tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(8)).await;

            loop {
                release_unused_memory();
                tokio::time::sleep(Duration::from_secs(60)).await;
            }
        });
    }

    fn release_unused_memory() {
        unsafe {
            unsafe extern "C" {
                fn malloc_zone_pressure_relief(zone: *mut core::ffi::c_void, goal: usize) -> usize;
            }
            malloc_zone_pressure_relief(core::ptr::null_mut(), 0);
        }
    }

    /// Clicking the Dock icon reopens the main window like any other Mac app. winit's app
    /// delegate doesn't answer `applicationShouldHandleReopen:`, so it's added to its class.
    /// Call once the event loop exists, the class is registered when it starts
    pub fn handle_dock_reopen() {
        type Id = *mut core::ffi::c_void;

        // BOOL is one byte on both Intel and Apple silicon
        unsafe extern "C" fn should_handle_reopen(_: Id, _: Id, _: Id, _: i8) -> i8 {
            oneclient_cli::ipc::send(oneclient_cli::ipc::IpcCommand::Focus);
            1
        }

        unsafe {
            unsafe extern "C" {
                fn objc_getClass(name: *const core::ffi::c_char) -> Id;
                fn sel_registerName(name: *const core::ffi::c_char) -> Id;
                fn class_addMethod(
                    class: Id,
                    name: Id,
                    imp: *const core::ffi::c_void,
                    types: *const core::ffi::c_char,
                ) -> bool;
            }

            let class = objc_getClass(c"WinitApplicationDelegate".as_ptr());
            if class.is_null() {
                tracing::warn!(
                    "winit's app delegate is missing, the Dock icon won't reopen the window"
                );
                return;
            }
            // Fails only if a future winit implements it itself, which is just as good
            class_addMethod(
                class,
                sel_registerName(c"applicationShouldHandleReopen:hasVisibleWindows:".as_ptr()),
                should_handle_reopen as *const core::ffi::c_void,
                c"c@:@c".as_ptr(),
            );
        }
    }

    pub fn set_app_icon(png: Option<&[u8]>) {
        type Id = *mut core::ffi::c_void;
        type Msg0 = unsafe extern "C" fn(Id, Id) -> Id;
        type MsgBytes = unsafe extern "C" fn(Id, Id, *const core::ffi::c_void, usize) -> Id;
        type Msg1 = unsafe extern "C" fn(Id, Id, Id) -> Id;
        type MsgVoid1 = unsafe extern "C" fn(Id, Id, Id);
        type MsgVoid = unsafe extern "C" fn(Id, Id);
        type MsgSetSize = unsafe extern "C" fn(Id, Id, f64, f64);
        type MsgSetIcon = unsafe extern "C" fn(Id, Id, Id, Id, usize) -> i8;

        unsafe {
            unsafe extern "C" {
                fn objc_getClass(name: *const core::ffi::c_char) -> Id;
                fn sel_registerName(name: *const core::ffi::c_char) -> Id;
                fn objc_msgSend();
            }

            let msg0: Msg0 = core::mem::transmute(objc_msgSend as *const ());
            let msg_bytes: MsgBytes = core::mem::transmute(objc_msgSend as *const ());
            let msg1: Msg1 = core::mem::transmute(objc_msgSend as *const ());
            let msg_void1: MsgVoid1 = core::mem::transmute(objc_msgSend as *const ());
            let msg_void: MsgVoid = core::mem::transmute(objc_msgSend as *const ());
            let msg_set_size: MsgSetSize = core::mem::transmute(objc_msgSend as *const ());
            let msg_set_icon: MsgSetIcon = core::mem::transmute(objc_msgSend as *const ());

            let image = match png {
                None => core::ptr::null_mut(),
                Some(png) => {
                    let data = msg_bytes(
                        objc_getClass(c"NSData".as_ptr()),
                        sel_registerName(c"dataWithBytes:length:".as_ptr()),
                        png.as_ptr().cast(),
                        png.len(),
                    );
                    let image = msg0(
                        objc_getClass(c"NSImage".as_ptr()),
                        sel_registerName(c"alloc".as_ptr()),
                    );
                    let image = msg1(image, sel_registerName(c"initWithData:".as_ptr()), data);
                    if image.is_null() {
                        return;
                    }
                    image
                }
            };

            let mut dock_image = image;
            if let Some(bundle) = InstalledIcon::find() {
                let workspace = msg0(
                    objc_getClass(c"NSWorkspace".as_ptr()),
                    sel_registerName(c"sharedWorkspace".as_ptr()),
                );
                let path = msg1(
                    objc_getClass(c"NSString".as_ptr()),
                    sel_registerName(c"stringWithUTF8String:".as_ptr()),
                    bundle.path.as_ptr().cast_mut().cast(),
                );
                let set_icon = || {
                    let selector = sel_registerName(c"setIcon:forFile:options:".as_ptr());
                    msg_set_icon(workspace, selector, image, path, 0) != 0
                };
                if bundle.sync(png.is_some(), set_icon) && image.is_null() {
                    let icon_for_file = sel_registerName(c"iconForFile:".as_ptr());
                    dock_image = msg1(workspace, icon_for_file, path);
                    let set_size = sel_registerName(c"setSize:".as_ptr());
                    msg_set_size(dock_image, set_size, 1024.0, 1024.0);
                }
            }

            let app = msg0(
                objc_getClass(c"NSApplication".as_ptr()),
                sel_registerName(c"sharedApplication".as_ptr()),
            );
            let set_dock_icon = sel_registerName(c"setApplicationIconImage:".as_ptr());
            msg_void1(app, set_dock_icon, dock_image);
            if !image.is_null() {
                msg_void(image, sel_registerName(c"release".as_ptr()));
            }
        }
    }

    struct InstalledIcon {
        path: std::ffi::CString,
        custom_icon: std::path::PathBuf,
        set_by_us: std::path::PathBuf,
    }

    impl InstalledIcon {
        fn find() -> Option<Self> {
            let exe = std::env::current_exe().ok()?;
            let bundle = exe
                .ancestors()
                .nth(3)
                .filter(|dir| dir.extension().is_some_and(|extension| extension == "app"))?;
            let dir = oneclient_common::paths::app_icon_dir().ok()?;
            Some(Self {
                path: std::ffi::CString::new(bundle.to_str()?).ok()?,
                custom_icon: bundle.join("Icon\r"),
                set_by_us: dir.join("installed-icon-is-ours"),
            })
        }

        fn sync(&self, dark: bool, set_icon: impl FnOnce() -> bool) -> bool {
            let has_custom_icon = self.custom_icon.exists();
            let ours = self.set_by_us.exists();
            if dark == has_custom_icon || (!dark && !ours) {
                return false;
            }
            if !set_icon() {
                tracing::warn!("couldn't change the installed app's icon");
                return false;
            }
            let recorded = if dark {
                self.set_by_us
                    .parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::write(&self.set_by_us, []))
            } else {
                std::fs::remove_file(&self.set_by_us)
            };
            if let Err(err) = recorded {
                tracing::warn!("couldn't record who set the installed app's icon: {err}");
            }
            true
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn installed(name: &str) -> InstalledIcon {
            let root = std::env::temp_dir().join(format!("oneclient-installed-icon-{name}"));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            InstalledIcon {
                path: c"unused".into(),
                custom_icon: root.join("Icon\r"),
                set_by_us: root.join("config/ours"),
            }
        }

        #[test]
        fn our_icon_is_set_once_then_removed() {
            let icon = installed("round-trip");
            let add = || std::fs::write(&icon.custom_icon, []).is_ok();
            assert!(icon.sync(true, add));
            assert!(!icon.sync(true, || panic!("already dark")));
            assert!(icon.sync(false, || std::fs::remove_file(&icon.custom_icon).is_ok()));
            assert!(!icon.sync(false, || panic!("already light")));
        }

        #[test]
        fn an_update_that_replaced_the_app_gets_the_icon_again() {
            let icon = installed("update");
            let add = || std::fs::write(&icon.custom_icon, []).is_ok();
            assert!(icon.sync(true, add));
            std::fs::remove_file(&icon.custom_icon).unwrap();
            assert!(icon.sync(true, add));
        }

        #[test]
        fn an_icon_the_user_chose_is_kept() {
            let icon = installed("custom");
            std::fs::write(&icon.custom_icon, []).unwrap();
            assert!(!icon.sync(true, || panic!("replaced the user's icon")));
            assert!(!icon.sync(false, || panic!("removed the user's icon")));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::placed_window;

    #[test]
    fn window_opens_centered_and_fits_the_screen() {
        let place = |room| placed_window(room, (1200., 800.), (800., 600.));
        assert_eq!(place((1920., 1032.)), (1200., 800., 360., 116.));
        assert_eq!(place((1280., 672.)), (1200., 672., 40., 0.));
        // Never smaller than the layout allows, and then from the corner so the controls show
        assert_eq!(place((700., 500.)), (800., 600., 0., 0.));
    }
}
