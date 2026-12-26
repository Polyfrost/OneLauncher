#[cfg(windows)]
mod gate;
#[cfg(windows)]
mod occlusion;
#[cfg(windows)]
mod webview;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::LazyLock;

use freya::prelude::*;
use freya::query::QueriesStorage;
use tokio::sync::watch;

use crate::components::{Button, OVERLAY_MAX_LEVEL};
use crate::hooks::{TermsQuery, terms_document, use_settings_snapshot, use_terms};
use crate::i18n::t;
use crate::theme::{self, colors, text_size};
use crate::ui::window_logical_size;

#[cfg(windows)]
pub use webview::AdsPlugin;

const TERMS_REFRESH: std::time::Duration = std::time::Duration::from_secs(60 * 60);
const WINDOW_CONTROLS_PX: f32 = 170.;

pub const SLOT_WIDTH: f32 = 336.;
pub const SLOT_HEIGHT: f32 = 280.;
pub const SLOTS: usize = 5;
pub const SIDEBAR_WIDTH: f32 = 336.;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Regulation {
    #[default]
    None,
    Tcf,
    Gpp,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdStatus {
    pub slot: bool,
    pub consent: bool,
    pub decided: bool,
    pub regulation: Regulation,
}

static STATUS: LazyLock<watch::Sender<AdStatus>> =
    LazyLock::new(|| watch::channel(AdStatus::default()).0);

thread_local! {
    static HOLDS: Cell<usize> = const { Cell::new(0) };
    static SLOT: Cell<[Option<(Area, f32)>; SLOTS]> = const { Cell::new([None; SLOTS]) };
    static OWED_WIDTH: Cell<f32> = const { Cell::new(0.) };
}

#[derive(Clone, Copy)]
struct SidebarShown(State<bool>);

pub fn use_provide_sidebar() {
    let shown = use_state(|| false);
    use_provide_root_context(move || SidebarShown(shown));
}

pub fn sidebar_inset() -> f32 {
    inset(|shown| *shown.read())
}

pub fn sidebar_inset_now() -> f32 {
    inset(|shown| *shown.peek())
}

fn inset(shown: impl FnOnce(State<bool>) -> bool) -> f32 {
    if try_consume_root_context::<SidebarShown>().is_some_and(|sidebar| shown(sidebar.0)) {
        SIDEBAR_WIDTH
    } else {
        0.
    }
}

struct Hold;

impl Hold {
    fn raise() -> Self {
        HOLDS.set(HOLDS.get() + 1);
        sync();
        Self
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        HOLDS.set(HOLDS.get().saturating_sub(1));
    }
}

pub fn use_ad_hold_when(active: bool) {
    let main = use_hook(|| try_consume_root_context::<crate::hooks::OverlayClaims>().is_some());
    let active = active && main;
    let held = use_hook(|| Rc::new(Cell::new(None::<Hold>)));
    let current = held.take();
    held.set(match current {
        Some(hold) if active => Some(hold),
        None if active => Some(Hold::raise()),
        _ => None,
    });
    use_drop(move || drop(held.take()));
}

pub fn use_ad_status() -> AdStatus {
    use_watched(&STATUS)
}

fn use_watched<T: Copy + PartialEq + 'static>(sender: &'static watch::Sender<T>) -> T {
    let mut value = use_state(|| *sender.borrow());
    use_hook(move || {
        let mut changes = sender.subscribe();
        spawn(async move {
            while changes.changed().await.is_ok() {
                let next = *changes.borrow_and_update();
                value.set_if_modified(next);
            }
        });
    });
    *value.read()
}

pub fn regulation() -> Regulation {
    STATUS.borrow().regulation
}

pub fn consent_open() -> bool {
    STATUS.borrow().consent
}

pub fn use_ads(ready: bool) {
    let terms = use_terms();
    let settings = use_settings_snapshot().settings;
    let accepted = settings.accepted_ads
        && terms_document(&terms).is_some_and(|document| {
            settings.accepted_tos_version >= document.version
                && settings.accepted_privacy_version >= document.privacy_version()
        });

    use_hook(|| {
        spawn(async {
            loop {
                tokio::time::sleep(TERMS_REFRESH).await;
                QueriesStorage::<TermsQuery>::invalidate_all().await;
            }
        });
    });
    use_side_effect_with_deps(&(ready && accepted), |&ready| set_ready(ready));
}

#[cfg(windows)]
use webview::{set_ready, sync};

#[cfg(windows)]
pub use webview::{dismiss_consent, open_privacy_choices};

#[cfg(not(windows))]
fn set_ready(_: bool) {}

#[cfg(not(windows))]
pub fn dismiss_consent() {}

#[cfg(not(windows))]
fn sync() {}

#[cfg(not(windows))]
pub fn open_privacy_choices() {}

fn set_slot(index: usize, slot: Option<(Area, f32)>) {
    let mut slots = SLOT.get();
    slots[index] = slot;
    SLOT.set(slots);
}

#[derive(PartialEq)]
struct AdSlot(usize);

impl Component for AdSlot {
    fn render(&self) -> impl IntoElement {
        let index = self.0;
        let paint = use_hook(|| {
            RenderCallback::new(move |ctx: &mut FillRenderContext| {
                set_slot(
                    index,
                    Some((Area::new(ctx.origin, ctx.size), ctx.scale_factor as f32)),
                );
            })
        });
        use_drop(move || {
            set_slot(index, None);
            sync();
        });

        rect()
            .width(Size::px(SLOT_WIDTH))
            .height(Size::px(SLOT_HEIGHT))
            .background(paint)
    }
}

fn grow_window(by: f32) {
    OWED_WIDTH.set(OWED_WIDTH.get() + by);
    settle_window();
}

fn settle_window() {
    if OWED_WIDTH.get() == 0. {
        return;
    }
    let platform = Platform::get();
    let Some(CurrentWindowId(id)) = try_consume_root_context::<CurrentWindowId>()
        .filter(|id| platform.try_window(id.0).is_some())
    else {
        return;
    };
    platform.with_window(id.into(), |win| {
        if win.is_maximized() || win.fullscreen().is_some() {
            return;
        }
        let by = OWED_WIDTH.replace(0.);
        let size = win.inner_size().to_logical::<f64>(win.scale_factor());
        let _ = win.request_inner_size(freya::winit::dpi::LogicalSize::new(
            size.width + f64::from(by),
            size.height,
        ));
    });
}

#[derive(PartialEq)]
pub struct AdSidebar;

impl Component for AdSidebar {
    fn render(&self) -> impl IntoElement {
        let status = use_ad_status();
        let mut room = use_state(|| 0f32);
        let shown = use_hook(consume_root_context::<SidebarShown>).0;
        use_side_effect_with_deps(&status.slot, move |&slot| {
            let mut shown = shown;
            if *shown.peek() != slot {
                shown.set(slot);
                grow_window(if slot { SIDEBAR_WIDTH } else { -SIDEBAR_WIDTH });
            }
        });
        use_drop(move || {
            let mut shown = shown;
            if *shown.peek() {
                shown.set(false);
                grow_window(-SIDEBAR_WIDTH);
            }
        });
        let _ = Platform::get().current_window().root_size.read();
        settle_window();
        if !status.slot {
            return rect().into_element();
        }

        let fits = ((*room.read() / SLOT_HEIGHT) as usize).min(SLOTS);

        rect()
            .vertical()
            .width(Size::px(SIDEBAR_WIDTH))
            .height(Size::fill())
            .cross_align(Alignment::Center)
            .background(colors::page())
            .on_sized(move |e: Event<SizedEventData>| {
                room.set_if_modified(e.area.height());
            })
            .children((0..fits).map(|index| AdSlot(index).into_element()))
            .into_element()
    }
}

#[derive(PartialEq)]
pub struct ConsentBar;

impl Component for ConsentBar {
    fn render(&self) -> impl IntoElement {
        let status = use_ad_status();
        let onboarded = use_settings_snapshot().settings.seen_onboarding;
        let _ = Platform::get().current_window().root_size.read();
        if !status.consent {
            return rect().into_element();
        }
        let title = if status.regulation == Regulation::Gpp {
            t("oneclient.settings.launcher.privacy_choices.us_title")
        } else {
            t("oneclient.settings.launcher.privacy_choices.title")
        };

        rect()
            .position(Position::new_global().top(0.).left(0.))
            .layer(Layer::OverlayLevel(OVERLAY_MAX_LEVEL))
            .width(Size::px(window_logical_size().width - WINDOW_CONTROLS_PX))
            .height(Size::px(theme::NAVBAR_HEIGHT_PX))
            .background(colors::page())
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(16.)
            .padding(Gaps::new_symmetric(0., theme::HOME_PADDING_PX))
            .child(
                label()
                    .text(title)
                    .max_lines(1)
                    .font_size(text_size(18.))
                    .color(colors::fg_primary()),
            )
            .maybe_child(onboarded.then(|| {
                Button::new()
                    .secondary()
                    .small()
                    .on_press(|_| dismiss_consent())
                    .text(t("oneclient.common.close"))
                    .into_element()
            }))
            .into_element()
    }
}
