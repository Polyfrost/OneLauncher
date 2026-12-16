use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use freya::prelude::{GlobalContexts, Platform, WinitPlatformExt, spawn_global};
use freya::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use freya::winit::window::{Window, WindowId};
use freya_winit::plugins::{FreyaPlugin, PluginEvent, PluginHandle};
use serde_json::{Value, json};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::time::MissedTickBehavior;
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_PROCESS_FAILED_KIND, COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED,
    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED,
    COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE, COREWEBVIEW2_WEB_ERROR_STATUS,
    COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED, ICoreWebView2, ICoreWebView2_8,
    ICoreWebView2_11, ICoreWebView2_13, ICoreWebView2Controller3, ICoreWebView2Profile3,
    ICoreWebView2Settings2, ICoreWebView2Settings9,
};
use webview2_com::{
    CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler,
    NavigationCompletedEventHandler, ProcessFailedEventHandler, take_pwstr,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute,
};
use windows::Win32::Graphics::Gdi::{ClientToScreen, EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GW_HWNDNEXT, GWL_EXSTYLE, GetClientRect, GetCursorPos, GetForegroundWindow, GetTopWindow,
    GetWindow, GetWindowLongPtrW, IsIconic, IsWindow, IsWindowVisible, WM_DPICHANGED,
    WM_LBUTTONDOWN, WM_MOVE, WM_PARENTNOTIFY, WM_POINTERDOWN, WM_SHOWWINDOW, WM_SIZE,
    WS_EX_LAYERED, WS_EX_TRANSPARENT,
};
use windows::core::{BOOL, HSTRING, Interface, PWSTR};
use wry::dpi::{PhysicalPosition, PhysicalSize};
use wry::http::Response;
use wry::{
    NewWindowResponse, PermissionResponse, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

use super::gate::Gate;
use super::occlusion::{Area, Occlusion, half_covered, mostly_off};
use super::{AdStatus, HOLDS, Regulation, SLOT, SLOT_HEIGHT, SLOT_WIDTH, SLOTS, STATUS};
use crate::i18n::t;
use crate::theme;

const AD_URL: &str = if option_env!("ONECLIENT_LIVE_ADS").is_some() && !cfg!(debug_assertions) {
    "https://polyfrost.org/ads/app"
} else {
    "https://polyfrost.org/ads/app?ad_dev=true"
};
const CONSENT_URL: &str = "https://polyfrost.org/ads/consent";
const DEVTOOLS: bool = option_env!("ONECLIENT_ADS_DEVTOOLS").is_some();
const BOOT_SCHEME: &str = "oneclient-ads";
const BOOT_URL: &str = "https://oneclient-ads.localhost/";
const TICK: Duration = Duration::from_millis(250);
const RESYNC_AFTER: Duration = Duration::from_millis(100);
const SUBCLASS_ID: usize = 2;
const RELOAD_AFTER: Duration = Duration::from_secs(600);
const DESTROY_AFTER: Duration = Duration::from_secs(5);
const RETRY_AFTER: Duration = Duration::from_secs(60);
const PRESS_TTL: Duration = Duration::from_secs(2);
const CONSENT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MESSAGE: usize = 16 * 1024;
const OFF_SCREEN: i32 = -32000;
const READ_BRANDS: &str = r#"navigator.userAgentData.getHighEntropyValues(["architecture","bitness","fullVersionList","model","platformVersion","wow64"])"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Ad(usize),
    Consent,
}

impl Kind {
    fn url(self) -> &'static str {
        match self {
            Self::Ad(_) => AD_URL,
            Self::Consent => CONSENT_URL,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Message {
    Click,
    Open {
        url: String,
    },
    Consent {
        state: ConsentState,
        regulation: Regulation,
    },
    Debug {
        state: String,
    },
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum ConsentState {
    Show,
    Done,
    Failed,
    Unavailable,
}

enum Event {
    Brands(Value),
    Window,
    Ready(Kind),
    Loaded(Kind),
    Failed(Kind),
    Lost,
    Message(Kind, Message),
    Choices,
}

struct View {
    web: WebView,
    gate: Gate,
    area: Area,
    shown: bool,
    ready: bool,
    loaded_at: Option<Instant>,
    occlusion: Occlusion,
    unmounted_since: Option<Instant>,
}

impl View {
    fn place(&mut self, area: Area, host: HWND) {
        if self.area == area {
            return;
        }
        let resized = extent(self.area) != extent(area);
        match self.web.set_bounds(bounds(area)) {
            Ok(()) => {
                self.area = area;
                if resized {
                    set_viewport(self, host);
                }
            }
            Err(err) => tracing::warn!("failed to place an ad webview: {err}"),
        }
    }

    fn destroyed(&self) -> bool {
        !unsafe { IsWindow(Some(self.web.hwnd())) }.as_bool()
    }

    fn show(&mut self, shown: bool, host: HWND) {
        if self.shown == shown {
            return;
        }
        if let Err(err) = self.web.set_visible(shown) {
            tracing::warn!("failed to toggle an ad webview: {err}");
            return;
        }
        self.shown = shown;
        if !shown && unsafe { GetForegroundWindow() } == host {
            let _ = self.web.focus_parent();
        }
    }
}

struct Controller {
    window: WindowId,
    host: HWND,
    events: UnboundedSender<Event>,
    started: Instant,
    consent: Option<View>,
    consent_open: bool,
    consent_done: bool,
    dismissed: bool,
    press: Option<(Instant, POINT)>,
    failures: u32,
    retry_at: Option<Instant>,
    ads: [Option<View>; SLOTS],
    origin: Option<(i32, i32)>,
    helper: Option<WebView>,
    brands: Value,
}

thread_local! {
    static CONTROLLER: RefCell<Option<Controller>> = const { RefCell::new(None) };
    static READY: Cell<bool> = const { Cell::new(false) };
    static RESTARTS: Cell<u32> = const { Cell::new(0) };
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    static CONTEXT: Cell<Option<WebContext>> = const { Cell::new(None) };
}

pub struct AdsPlugin;

impl FreyaPlugin for AdsPlugin {
    fn plugin_id(&self) -> &'static str {
        "oneclient-ads"
    }

    fn on_event(&mut self, event: &mut PluginEvent, _handle: PluginHandle) {
        match event {
            PluginEvent::AfterRedraw { .. } => sync(),
            PluginEvent::WindowClosed { window, .. } if runs_in(window.id()) => stop(),
            _ => {}
        }
    }
}

fn with<T>(f: impl FnOnce(&mut Controller) -> T) -> Option<T> {
    CONTROLLER.with(|slot| slot.try_borrow_mut().ok()?.as_mut().map(f))
}

fn runs_in(window: WindowId) -> bool {
    with(|c| c.window == window).unwrap_or(false)
}

fn stop() {
    let stopped = CONTROLLER.with(|slot| slot.try_borrow_mut().ok().and_then(|mut c| c.take()));
    if let Some(stopped) = stopped {
        let _ = unsafe { RemoveWindowSubclass(stopped.host, Some(window_events), SUBCLASS_ID) };
    }
    STATUS.send_replace(AdStatus::default());
}

fn backoff(failures: u32) -> Duration {
    RETRY_AFTER * 2u32.pow(failures.min(5))
}

fn bump() -> u64 {
    let generation = GENERATION.get() + 1;
    GENERATION.set(generation);
    generation
}

fn restart_later() {
    let Some(window) = with(|c| c.window) else {
        return;
    };
    stop();
    let failures = RESTARTS.get();
    RESTARTS.set(failures.saturating_add(1));
    let generation = bump();
    spawn_global(async move {
        tokio::time::sleep(backoff(failures)).await;
        if GENERATION.get() == generation {
            launch(window);
        }
    });
}

pub fn set_ready(ready: bool) {
    bump();
    READY.set(ready);
    let window = Platform::window_id();
    if ready {
        launch(window);
    } else if runs_in(window) {
        stop();
    }
}

fn launch(window: WindowId) {
    if !READY.get() || oneclient_common::consent::blocks_url(AD_URL) || with(|_| ()).is_some() {
        return;
    }
    if let Err(err) = wry::webview_version() {
        tracing::info!("no WebView2 runtime, ads stay off: {err}");
        return;
    }

    let (events, mut received) = unbounded_channel();
    let platform = Platform::get();
    spawn_global(async move {
        let prepared = platform
            .post_callback(move |ctx| {
                let app = ctx.windows().get(&window)?;
                let host = host_handle(app.window())?;
                if with(|_| ()).is_some() {
                    return None;
                }
                CONTROLLER.set(Some(Controller {
                    window,
                    host,
                    events,
                    started: Instant::now(),
                    consent: None,
                    consent_open: false,
                    consent_done: false,
                    dismissed: false,
                    press: None,
                    failures: 0,
                    retry_at: None,
                    ads: Default::default(),
                    origin: None,
                    helper: None,
                    brands: Value::Null,
                }));
                unsafe { SetWindowSubclass(host, Some(window_events), SUBCLASS_ID, 0) }
                    .ok()
                    .ok()?;
                read_brands(app.window());
                Some(())
            })
            .await;
        if !matches!(prepared, Ok(Some(()))) {
            return;
        }

        let mut ticks = tokio::time::interval(TICK);
        ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut resync = None::<tokio::time::Instant>;
        while runs_in(window) {
            let delayed = async {
                match resync {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            };
            let mut next = Vec::new();
            let event = tokio::select! {
                biased;
                _ = ticks.tick() => {
                    next = tick();
                    None
                }
                () = delayed => {
                    resync = None;
                    None
                }
                event = received.recv() => match event {
                    Some(event) => Some(event),
                    None => return,
                },
            };
            if matches!(event, Some(Event::Window)) {
                resync = Some(tokio::time::Instant::now() + RESYNC_AFTER);
            }
            if let Some(event) = event {
                next = handle(event);
            }
            if !next.is_empty() {
                let _ = platform
                    .post_callback(move |ctx| {
                        if let Some(app) = ctx.windows().get(&window) {
                            for kind in next {
                                create(app.window(), kind);
                            }
                        }
                    })
                    .await;
            }
            sync();
        }
    });
}

pub fn open_privacy_choices() {
    let applies = STATUS.borrow().regulation != Regulation::None;
    if !applies || with(|c| c.events.send(Event::Choices).ok()).is_none() {
        tell(t("oneclient.settings.launcher.privacy_choices.unavailable"));
    }
}

pub fn dismiss_consent() {
    with(|c| {
        c.consent_open = false;
        c.dismissed = true;
    });
    STATUS.send_modify(|status| status.consent = false);
    sync();
}

fn tell(message: &'static str) {
    if let Some(actions) = GlobalContexts::get().try_get_context::<crate::Actions>() {
        actions.notify(message).send();
    }
}

fn handle(event: Event) -> Vec<Kind> {
    let mut give_up = false;
    let mut helper = None;
    let mut unavailable = false;
    let next = with(|c| {
        match event {
            Event::Window => {}
            Event::Brands(brands) => {
                helper = c.helper.take();
                c.brands = brands;
                return vec![Kind::Consent];
            }
            Event::Message(kind, Message::Debug { state }) => {
                let state: String = state.chars().take(200).collect();
                tracing::debug!(?kind, ?state, "ad webview debug state");
            }
            Event::Ready(kind) => {
                if let Some(view) = c.view(kind) {
                    view.ready = true;
                    match kind {
                        Kind::Consent => load(view, kind),
                        Kind::Ad(_) => c.publish_slot(),
                    }
                }
            }
            Event::Failed(Kind::Ad(slot)) => {
                tracing::warn!(slot, "the ad page did not load, trying again later");
                c.retry_ad_later(slot);
            }
            Event::Loaded(Kind::Ad(_)) => c.failures = 0,
            Event::Loaded(Kind::Consent) => {}
            Event::Lost => {
                tracing::warn!("the browser process stopped, starting over later");
                give_up = true;
            }
            Event::Failed(Kind::Consent) => {
                tracing::warn!("the consent page did not load, trying again later");
                give_up = true;
            }
            Event::Choices => {
                if let Some(view) = &c.consent
                    && let Err(err) = view
                        .web
                        .evaluate_script("window.__oneclientPrivacyChoices?.()")
                {
                    tracing::warn!("failed to open the privacy choices: {err}");
                }
            }
            Event::Message(kind, Message::Click) => {
                if let Some(view) = c.view(kind) {
                    view.gate.click(Instant::now());
                }
                c.open_pending(kind);
            }
            Event::Message(kind, Message::Open { url }) => {
                if let Some(view) = c.view(kind) {
                    if is_page(&url, kind.url()) {
                        view.gate
                            .refuse("leads back to its own page", Instant::now());
                    } else {
                        view.gate.request(url, Instant::now());
                    }
                }
                c.open_pending(kind);
            }
            Event::Message(Kind::Ad(_), Message::Consent { .. }) => {}
            Event::Message(Kind::Consent, Message::Consent { state, regulation }) => {
                if matches!(state, ConsentState::Unavailable) {
                    unavailable = true;
                    return Vec::new();
                }
                STATUS.send_if_modified(|status| {
                    let changed = status.regulation != regulation;
                    status.regulation = regulation;
                    changed
                });
                match state {
                    ConsentState::Show => {
                        c.consent_open = true;
                        STATUS.send_modify(|status| status.consent = true);
                    }
                    ConsentState::Unavailable => {}
                    ConsentState::Failed => {
                        tracing::warn!("the consent platform did not start, trying again later");
                        give_up = true;
                    }
                    ConsentState::Done => {
                        if std::mem::take(&mut c.consent_open) || c.dismissed {
                            c.dismissed = false;
                            for view in c.ads.iter_mut().flatten() {
                                view.loaded_at = None;
                            }
                            STATUS.send_modify(|status| status.consent = false);
                        }
                        RESTARTS.set(0);
                        STATUS.send_if_modified(|status| {
                            !std::mem::replace(&mut status.decided, true)
                        });
                        let first = !std::mem::replace(&mut c.consent_done, true);
                        return if first { vec![Kind::Ad(0)] } else { Vec::new() };
                    }
                }
            }
        }
        Vec::new()
    });
    drop(helper);
    if give_up {
        restart_later();
    }
    if unavailable {
        tell(t("oneclient.settings.launcher.privacy_choices.failed"));
    }
    next.unwrap_or_default()
}

fn tick() -> Vec<Kind> {
    if oneclient_common::consent::blocks_url(AD_URL) {
        stop();
        return Vec::new();
    }
    let mut failed = None;
    let mut unused = Vec::new();
    let next = with(|c| {
        let now = Instant::now();
        let mounted = SLOT.get();
        let visible = on_screen(c.host);
        for slot in 1..SLOTS {
            let Some(view) = &mut c.ads[slot] else {
                continue;
            };
            if mounted[slot].is_some() || !visible {
                view.unmounted_since = None;
            } else if now.duration_since(*view.unmounted_since.get_or_insert(now)) >= DESTROY_AFTER
            {
                unused.extend(c.ads[slot].take());
            }
        }
        if !unused.is_empty() {
            c.publish_slot();
        }
        for slot in 0..SLOTS {
            c.open_pending(Kind::Ad(slot));
            let wanted = c.wanted(slot);
            let host = c.host;
            if let Some(view) = &mut c.ads[slot] {
                match wanted {
                    Some(area) => view.occlusion.update(covered(host, area), Instant::now()),
                    None => view.occlusion.pause(),
                }
            }
        }
        c.open_pending(Kind::Consent);
        if c.consent.as_ref().is_some_and(View::destroyed) {
            failed = Some("the consent webview was closed");
            return Vec::new();
        }
        if !c.consent_done
            && !c.consent_open
            && !c.dismissed
            && c.started.elapsed() > CONSENT_TIMEOUT
        {
            failed = Some("no answer from the consent page");
            return Vec::new();
        }
        for slot in 0..SLOTS {
            if c.ads[slot].as_ref().is_some_and(View::destroyed) {
                tracing::warn!(slot, "the ad webview was closed, trying again later");
                c.retry_ad_later(slot);
            }
        }
        if c.retry_at.is_some_and(|at| at > Instant::now()) {
            return Vec::new();
        }
        if c.retry_at.take().is_some() {
            for view in c.ads.iter_mut().flatten() {
                view.ready = true;
                view.loaded_at = None;
            }
            c.publish_slot();
        }
        if !c.consent_done {
            return Vec::new();
        }
        (0..SLOTS)
            .filter(|&slot| c.ads[slot].is_none() && (slot == 0 || mounted[slot].is_some()))
            .map(Kind::Ad)
            .collect()
    })
    .unwrap_or_default();
    drop(unused);

    if let Some(reason) = failed {
        tracing::warn!("{reason}, trying again later");
        restart_later();
    }
    next
}

pub fn sync() {
    with(Controller::sync);
}

impl Controller {
    fn view(&mut self, kind: Kind) -> Option<&mut View> {
        match kind {
            Kind::Ad(slot) => self.ads[slot].as_mut(),
            Kind::Consent => self.consent.as_mut(),
        }
    }

    fn sync(&mut self) {
        let host = self.host;
        let on_screen = on_screen(host);

        if let Some(view) = &mut self.consent {
            if on_screen && let Some(area) = content_area(host) {
                view.place(area, host);
            }
            view.show(on_screen && self.consent_open, host);
        }

        let origin = screen_point(host, 0, 0);
        if origin != self.origin {
            self.origin = origin;
            for view in std::iter::once(&self.consent).chain(&self.ads).flatten() {
                let _ = unsafe { view.web.controller().NotifyParentWindowPositionChanged() };
            }
        }

        let wanted: [Option<Area>; SLOTS] = std::array::from_fn(|slot| self.wanted(slot));
        for (slot, (view, wanted)) in self.ads.iter_mut().zip(wanted).enumerate() {
            let Some(view) = view else { continue };
            match wanted.filter(|_| !view.occlusion.hidden) {
                Some(area) => {
                    if view.loaded_at.is_none_or(|at| at.elapsed() >= RELOAD_AFTER) {
                        view.loaded_at = Some(Instant::now());
                        load(view, Kind::Ad(slot));
                    }
                    view.place(area, host);
                    view.show(true, host);
                }
                None => {
                    view.show(false, host);
                    view.place(off_screen(host), host);
                }
            }
        }
    }

    fn publish_slot(&self) {
        let any = self.ads.iter().flatten().any(|view| view.ready);
        STATUS.send_if_modified(|status| std::mem::replace(&mut status.slot, any) != any);
    }

    fn retry_ad_later(&mut self, slot: usize) {
        if self.ads[slot].as_ref().is_some_and(View::destroyed) {
            self.ads[slot] = None;
        }
        if let Some(view) = &mut self.ads[slot] {
            view.ready = false;
            view.loaded_at = None;
        }
        self.publish_slot();
        if self.retry_at.is_none() {
            self.retry_at = Some(Instant::now() + backoff(self.failures));
            self.failures = self.failures.saturating_add(1);
        }
    }

    fn wanted(&self, slot: usize) -> Option<Area> {
        let ready = self.ads[slot].as_ref().is_some_and(|view| view.ready);
        SLOT.get()[slot]
            .filter(|_| ready && on_screen(self.host) && HOLDS.get() == 0 && !self.consent_open)
            .map(|(area, scale)| physical(area, scale))
            .filter(|area| {
                to_screen(self.host, *area)
                    .is_some_and(|target| !mostly_off(target, &monitors(target)))
            })
    }

    fn open_pending(&mut self, kind: Kind) {
        let host = self.host;
        let press = self.press;
        let Some(view) = self.view(kind) else { return };
        let (area, shown) = (view.area, view.shown);
        let now = Instant::now();
        let pressed = press.filter(|(at, _)| now.duration_since(*at) <= PRESS_TTL);
        let opened = view.gate.take(now, || {
            shown
                && to_screen(host, area).is_some_and(|area| {
                    focused_under_cursor(host, area)
                        && pressed.is_some_and(|(_, point)| area.contains(point.x, point.y))
                })
        });
        if let Some(url) = opened {
            self.press = None;
            crate::platform::open_url(&url);
        }
    }
}

fn extent(area: Area) -> (i32, i32) {
    (area.right - area.left, area.bottom - area.top)
}

fn bounds(area: Area) -> wry::Rect {
    wry::Rect {
        position: PhysicalPosition::new(area.left, area.top).into(),
        size: PhysicalSize::new(area.right - area.left, area.bottom - area.top).into(),
    }
}

fn physical(area: freya::prelude::Area, scale: f32) -> Area {
    let left = (area.min_x() * scale).round() as i32;
    let top = (area.min_y() * scale).round() as i32;
    Area {
        left,
        top,
        right: left + (area.width() * scale).round() as i32,
        bottom: top + (area.height() * scale).round() as i32,
    }
}

fn dpi_scale(host: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(host) };
    dpi as f32 / 96.
}

fn off_screen(host: HWND) -> Area {
    let scale = dpi_scale(host);
    Area {
        left: OFF_SCREEN,
        top: OFF_SCREEN,
        right: OFF_SCREEN + (SLOT_WIDTH * scale).round() as i32,
        bottom: OFF_SCREEN + (SLOT_HEIGHT * scale).round() as i32,
    }
}

fn content_area(host: HWND) -> Option<Area> {
    let mut client = RECT::default();
    unsafe { GetClientRect(host, &mut client) }.ok()?;
    let area = Area {
        left: 0,
        top: (theme::NAVBAR_HEIGHT_PX * dpi_scale(host)).round() as i32,
        right: client.right,
        bottom: client.bottom,
    };
    (area.right > 0 && area.bottom > area.top).then_some(area)
}

fn host_handle(window: &Window) -> Option<HWND> {
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as _)),
        _ => None,
    }
}

fn screen_point(host: HWND, x: i32, y: i32) -> Option<(i32, i32)> {
    let mut point = POINT { x, y };
    unsafe { ClientToScreen(host, &mut point) }
        .as_bool()
        .then_some((point.x, point.y))
}

fn to_screen(host: HWND, area: Area) -> Option<Area> {
    let (left, top) = screen_point(host, area.left, area.top)?;
    Some(Area {
        left,
        top,
        right: left + area.right - area.left,
        bottom: top + area.bottom - area.top,
    })
}

fn focused_under_cursor(host: HWND, area: Area) -> bool {
    let mut cursor = POINT::default();
    unsafe { GetCursorPos(&mut cursor) }.is_ok()
        && unsafe { GetForegroundWindow() } == host
        && area.contains(cursor.x, cursor.y)
}

fn covered(host: HWND, area: Area) -> bool {
    let Some(target) = to_screen(host, area) else {
        return false;
    };
    let mut above = Vec::new();
    let mut next = unsafe { GetTopWindow(None) };
    while let Ok(window) = next
        && window != host
    {
        above.extend(covering_area(window));
        next = unsafe { GetWindow(window, GW_HWNDNEXT) };
    }
    half_covered(target, &above, &monitors(target))
}

fn monitors(fallback: Area) -> Vec<Area> {
    unsafe extern "system" fn collect(
        _: HMONITOR,
        _: HDC,
        frame: *mut RECT,
        found: LPARAM,
    ) -> BOOL {
        let (found, frame) = unsafe { (&mut *(found.0 as *mut Vec<Area>), *frame) };
        found.push(Area {
            left: frame.left,
            top: frame.top,
            right: frame.right,
            bottom: frame.bottom,
        });
        true.into()
    }
    let mut found = Vec::new();
    let target = LPARAM(&raw mut found as isize);
    let listed = unsafe { EnumDisplayMonitors(None, None, Some(collect), target) };
    if !listed.as_bool() || found.is_empty() {
        return vec![fallback];
    }
    found
}

fn cloaked(window: HWND) -> bool {
    let mut cloaked = 0u32;
    let checked = unsafe {
        DwmGetWindowAttribute(
            window,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            size_of::<u32>() as u32,
        )
    };
    checked.is_ok() && cloaked != 0
}

fn covering_area(window: HWND) -> Option<Area> {
    unsafe {
        if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
            return None;
        }
        let style = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
        let click_through = WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0;
        if style & click_through == click_through {
            return None;
        }
        if cloaked(window) {
            return None;
        }
        let mut frame = RECT::default();
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut frame).cast(),
            size_of::<RECT>() as u32,
        )
        .ok()?;
        Some(Area {
            left: frame.left,
            top: frame.top,
            right: frame.right,
            bottom: frame.bottom,
        })
    }
}

fn on_screen(host: HWND) -> bool {
    unsafe { IsWindowVisible(host).as_bool() && !IsIconic(host).as_bool() && !cloaked(host) }
}

fn set_viewport(view: &View, host: HWND) {
    let scale = dpi_scale(host);
    let raster = view
        .web
        .controller()
        .cast::<ICoreWebView2Controller3>()
        .and_then(|controller| unsafe {
            controller.SetShouldDetectMonitorScaleChanges(false)?;
            controller.SetRasterizationScale(f64::from(scale))
        });
    if let Err(err) = raster {
        tracing::warn!("failed to set an ad webview's scale: {err}");
    }
    let css = |pixels: i32| (pixels as f32 / scale).round() as i32;
    let (width, height) = extent(view.area);
    let params = json!({
        "width": css(width),
        "height": css(height),
        "deviceScaleFactor": scale,
        "mobile": false,
    });
    devtools(
        &view.web.webview(),
        None,
        "Emulation.setDeviceMetricsOverride",
        &params,
        |set| {
            if let Err(err) = set {
                tracing::warn!("failed to resize an ad webview's page: {err}");
            }
        },
    );
}

unsafe extern "system" fn window_events(
    host: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if message == WM_PARENTNOTIFY
        && matches!(wparam.0 as u32 & 0xffff, WM_LBUTTONDOWN | WM_POINTERDOWN)
    {
        let mut point = POINT::default();
        if unsafe { GetCursorPos(&mut point) }.is_ok() {
            with(|c| c.press = Some((Instant::now(), point)));
        }
    }
    let result = unsafe { DefSubclassProc(host, message, wparam, lparam) };
    if matches!(message, WM_SIZE | WM_MOVE | WM_DPICHANGED | WM_SHOWWINDOW) {
        with(|c| c.events.send(Event::Window).ok());
    }
    result
}

fn load(view: &View, kind: Kind) {
    if let Err(err) = view.web.load_url(kind.url()) {
        tracing::warn!("failed to load an ad webview: {err}");
    }
}

fn is_page(uri: &str, page: &str) -> bool {
    uri.split_once('#').map_or(uri, |(base, _)| base) == page
}

fn read_brands(window: &Window) {
    let Some(events) = with(|c| c.events.clone()) else {
        return;
    };
    let mut context = take_context();
    let booted = events.clone();
    let built = WebViewBuilder::new_with_web_context(&mut context)
        .with_bounds(bounds(Area {
            left: OFF_SCREEN,
            top: OFF_SCREEN,
            right: OFF_SCREEN + 1,
            bottom: OFF_SCREEN + 1,
        }))
        .with_visible(false)
        .with_focused(false)
        .with_https_scheme(true)
        .with_custom_protocol(BOOT_SCHEME.to_string(), |_, _| {
            let mut page = Response::new(Cow::Borrowed(b"<!doctype html>".as_slice()));
            page.headers_mut().insert(
                wry::http::header::CONTENT_TYPE,
                wry::http::HeaderValue::from_static("text/html"),
            );
            page
        })
        .build_as_child(window);
    CONTEXT.set(Some(context));

    let started = built.and_then(|web| {
        let page = web.webview();
        let mut token = 0;
        let read = NavigationCompletedEventHandler::create(Box::new(move |web, _| {
            if let Some(web) = web {
                let events = booted.clone();
                let params = json!({
                    "expression": READ_BRANDS,
                    "awaitPromise": true,
                    "returnByValue": true,
                });
                devtools(&web, None, "Runtime.evaluate", &params, move |read| {
                    let brands = read
                        .ok()
                        .and_then(|body| serde_json::from_str::<Value>(&body).ok())
                        .map_or(Value::Null, |mut body| body["result"]["value"].take());
                    let _ = events.send(Event::Brands(brands));
                });
            }
            Ok(())
        }));
        unsafe { page.add_NavigationCompleted(&read, &mut token) }
            .map_err(|err| wry::Error::WebView2Error(webview2_com::Error::WindowsError(err)))?;
        web.load_url(BOOT_URL)?;
        Ok(web)
    });
    match started {
        Ok(web) => {
            with(|c| c.helper = Some(web));
        }
        Err(err) => {
            tracing::warn!("could not read the webview's brands: {err}");
            let _ = events.send(Event::Brands(Value::Null));
        }
    }
}

fn take_context() -> WebContext {
    CONTEXT
        .take()
        .unwrap_or_else(|| WebContext::new(oneclient_common::paths::ads_webview_dir().ok()))
}

fn create(window: &Window, kind: Kind) {
    let Some((host, events, brands)) = with(|c| (c.host, c.events.clone(), c.brands.clone()))
    else {
        return;
    };
    let mut context = take_context();
    let failed = events.clone();
    let built = build(window, host, &mut context, kind, events, brands);
    CONTEXT.set(Some(context));

    match built {
        Ok((web, area)) => {
            let view = View {
                web,
                gate: Gate::default(),
                area,
                shown: false,
                ready: false,
                loaded_at: None,
                occlusion: Occlusion::default(),
                unmounted_since: None,
            };
            set_viewport(&view, host);
            if DEVTOOLS {
                view.web.open_devtools();
            }
            with(|c| match kind {
                Kind::Ad(slot) => c.ads[slot] = Some(view),
                Kind::Consent => c.consent = Some(view),
            });
        }
        Err(err) => {
            tracing::warn!("failed to create the {kind:?} webview: {err}");
            let _ = failed.send(Event::Failed(kind));
        }
    }
}

fn build(
    window: &Window,
    host: HWND,
    context: &mut WebContext,
    kind: Kind,
    events: UnboundedSender<Event>,
    brands: Value,
) -> Result<(WebView, Area), wry::Error> {
    let area = match kind {
        Kind::Ad(_) => off_screen(host),
        Kind::Consent => content_area(host).unwrap_or(Area {
            left: 0,
            top: 0,
            right: 800,
            bottom: 600,
        }),
    };
    let navigations = events.clone();
    let messages = events.clone();

    let mut builder = WebViewBuilder::new_with_web_context(context)
        .with_bounds(bounds(area))
        .with_visible(false)
        .with_focused(false)
        .with_transparent(true)
        .with_hotkeys_zoom(false)
        .with_devtools(cfg!(debug_assertions) || DEVTOOLS)
        .with_browser_accelerator_keys(false)
        .with_default_context_menus(false)
        .with_initialization_script_for_main_only(include_str!("guard.js"), false)
        .with_permission_handler(|_| PermissionResponse::Deny)
        .with_download_started_handler(|_, _| false)
        .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
        .with_navigation_handler(move |uri| {
            let allowed = uri == "about:blank"
                || (is_page(&uri, kind.url()) && !oneclient_common::consent::blocks_url(&uri));
            if !allowed {
                let _ = navigations.send(Event::Message(kind, Message::Open { url: uri }));
            }
            allowed
        })
        .with_ipc_handler(move |request| {
            if request.body().len() > MAX_MESSAGE
                || !is_page(&request.uri().to_string(), kind.url())
            {
                return;
            }
            if let Ok(message) = serde_json::from_str(request.body()) {
                let _ = messages.send(Event::Message(kind, message));
            }
        })
        .with_url("about:blank");
    if kind == Kind::Consent {
        builder =
            builder.with_initialization_script_for_main_only(include_str!("consent.js"), true);
    }

    let web = builder.build_as_child(window)?;
    configure(&web.webview(), kind, events, brands)
        .map_err(|err| wry::Error::WebView2Error(webview2_com::Error::WindowsError(err)))?;
    Ok((web, area))
}

fn configure(
    web: &ICoreWebView2,
    kind: Kind,
    events: UnboundedSender<Event>,
    brands: Value,
) -> windows::core::Result<()> {
    unsafe {
        web.cast::<ICoreWebView2_8>()?.SetIsMuted(true)?;
        if let Ok(settings) = web.Settings()?.cast::<ICoreWebView2Settings9>() {
            settings.SetIsNonClientRegionSupportEnabled(false)?;
        }
        let profile = web
            .cast::<ICoreWebView2_13>()
            .and_then(|web| web.Profile())
            .and_then(|profile| profile.cast::<ICoreWebView2Profile3>());
        if let Ok(profile) = profile {
            profile
                .SetPreferredTrackingPreventionLevel(COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE)?;
        }

        let mut token = 0;
        let crashed = events.clone();
        web.add_ProcessFailed(
            &ProcessFailedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else {
                    return Ok(());
                };
                let mut failure = COREWEBVIEW2_PROCESS_FAILED_KIND::default();
                args.ProcessFailedKind(&mut failure)?;
                let event = match failure {
                    COREWEBVIEW2_PROCESS_FAILED_KIND_BROWSER_PROCESS_EXITED => Event::Lost,
                    COREWEBVIEW2_PROCESS_FAILED_KIND_RENDER_PROCESS_EXITED => Event::Failed(kind),
                    _ => return Ok(()),
                };
                let _ = crashed.send(event);
                Ok(())
            })),
            &mut token,
        )?;

        let booted = Cell::new(false);
        web.add_NavigationCompleted(
            &NavigationCompletedEventHandler::create(Box::new(move |web, args| {
                let (Some(web), Some(args)) = (web, args) else {
                    return Ok(());
                };
                let mut success = BOOL::default();
                args.IsSuccess(&mut success)?;
                if success.as_bool() {
                    if booted.replace(true) {
                        let _ = events.send(Event::Loaded(kind));
                    } else {
                        identify(&web, kind, events.clone(), &brands);
                    }
                    return Ok(());
                }
                let mut status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                args.WebErrorStatus(&mut status)?;
                if status != COREWEBVIEW2_WEB_ERROR_STATUS_OPERATION_CANCELED {
                    let _ = events.send(Event::Failed(kind));
                }
                Ok(())
            })),
            &mut token,
        )
    }
}

fn devtools(
    web: &ICoreWebView2,
    session: Option<&str>,
    method: &str,
    params: &Value,
    done: impl FnOnce(windows::core::Result<String>) + 'static,
) {
    let done = Rc::new(Cell::new(Some(done)));
    let completed = done.clone();
    let handler =
        CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, body| {
            if let Some(done) = completed.take() {
                done(result.map(|()| body));
            }
            Ok(())
        }));
    let (method, params) = (HSTRING::from(method), HSTRING::from(params.to_string()));
    let called = unsafe {
        match session {
            None => web.CallDevToolsProtocolMethod(&method, &params, &handler),
            Some(session) => web.cast::<ICoreWebView2_11>().and_then(|web| {
                web.CallDevToolsProtocolMethodForSession(
                    &HSTRING::from(session),
                    &method,
                    &params,
                    &handler,
                )
            }),
        }
    };
    if let Err(err) = called
        && let Some(done) = done.take()
    {
        done(Err(err));
    }
}

fn identify(web: &ICoreWebView2, kind: Kind, events: UnboundedSender<Event>, brands: &Value) {
    let params = default_user_agent(web).and_then(|agent| user_agent_override(&agent, brands));
    let Some(params) = params else {
        tracing::warn!("could not read the webview's user agent, keeping its default");
        let _ = events.send(Event::Ready(kind));
        return;
    };
    tracing::info!(agent = %params["userAgent"], "ad webview user agent");
    if let Err(err) = follow_frames(web, params.clone()) {
        tracing::warn!("could not give the webview's frames its user agent: {err}");
    }
    devtools(web, None, "Emulation.setUserAgentOverride", &params, move |set| {
        if let Err(err) = set {
            tracing::warn!("could not set the webview's user agent: {err}");
        }
        let _ = events.send(Event::Ready(kind));
    });
}

fn auto_attach() -> Value {
    json!({ "autoAttach": true, "waitForDebuggerOnStart": true, "flatten": true })
}

fn follow_frames(web: &ICoreWebView2, agent: Value) -> windows::core::Result<()> {
    web.cast::<ICoreWebView2_11>()?;
    let attached = DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |web, args| {
        let (Some(web), Some(args)) = (web, args) else {
            return Ok(());
        };
        let mut body = PWSTR::null();
        unsafe { args.ParameterObjectAsJson(&mut body) }?;
        let session = serde_json::from_str::<Value>(&take_pwstr(body))
            .ok()
            .and_then(|body| body["sessionId"].as_str().map(str::to_owned));
        if let Some(session) = session {
            follow_frame(web, session, &agent);
        }
        Ok(())
    }));
    let mut token = 0;
    unsafe {
        web.GetDevToolsProtocolEventReceiver(&HSTRING::from("Target.attachedToTarget"))?
            .add_DevToolsProtocolEventReceived(&attached, &mut token)?;
    }
    devtools(web, None, "Target.setAutoAttach", &auto_attach(), |set| {
        if let Err(err) = set {
            tracing::warn!("could not follow the webview's frames: {err}");
        }
    });
    Ok(())
}

fn follow_frame(web: ICoreWebView2, session: String, agent: &Value) {
    let (page, id) = (web.clone(), session.clone());
    devtools(&web, Some(&session), "Emulation.setUserAgentOverride", agent, move |_| {
        let (frame, id_again) = (page.clone(), id.clone());
        devtools(&page, Some(&id), "Target.setAutoAttach", &auto_attach(), move |_| {
            devtools(
                &frame,
                Some(&id_again),
                "Runtime.runIfWaitingForDebugger",
                &json!({}),
                |_| {},
            );
        });
    });
}

fn default_user_agent(web: &ICoreWebView2) -> Option<String> {
    unsafe {
        let settings = web.Settings().ok()?.cast::<ICoreWebView2Settings2>().ok()?;
        let mut agent = PWSTR::null();
        settings.UserAgent(&mut agent).ok()?;
        Some(take_pwstr(agent))
    }
}

fn user_agent_override(agent: &str, brands: &Value) -> Option<Value> {
    let version = env!("CARGO_PKG_VERSION");
    let mut data = brands.clone();
    for list in ["brands", "fullVersionList"] {
        data.get_mut(list)?
            .as_array_mut()?
            .push(json!({ "brand": "OneClient", "version": version }));
    }
    data["platform"] = "Windows".into();
    Some(json!({
        "userAgent": format!("{agent} OneClient/{version}"),
        "userAgentMetadata": data,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_user_agent_keeps_the_engine_and_adds_one_token() {
        let brand = json!({ "brand": "Chromium", "version": "158" });
        let read = json!({ "brands": [brand], "fullVersionList": [brand], "architecture": "x86" });
        let params = user_agent_override("Mozilla/5.0 Edg/158.0.0.0", &read).unwrap();
        let version = env!("CARGO_PKG_VERSION");

        assert_eq!(
            params["userAgent"],
            format!("Mozilla/5.0 Edg/158.0.0.0 OneClient/{version}")
        );
        let meta = &params["userAgentMetadata"];
        assert_eq!(meta["brands"][0], brand);
        assert_eq!(meta["brands"][1]["brand"], "OneClient");
        assert_eq!(meta["architecture"], "x86");
        assert_eq!(user_agent_override("", &json!({})), None);
    }
}
