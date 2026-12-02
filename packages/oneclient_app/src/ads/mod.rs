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
    static SLOT: Cell<Option<(Area, f32)>> = const { Cell::new(None) };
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

pub fn near_slot(x: f32, y: f32, reach: f32) -> bool {
    SLOT.get().is_some_and(|(area, _)| {
        x + reach >= area.min_x()
            && x - reach <= area.max_x()
            && y + reach >= area.min_y()
            && y - reach <= area.max_y()
    })
}

pub fn use_ad_status() -> AdStatus {
    let mut status = use_state(|| *STATUS.borrow());
    use_hook(move || {
        let mut changes = STATUS.subscribe();
        spawn(async move {
            while changes.changed().await.is_ok() {
                let next = *changes.borrow_and_update();
                status.set_if_modified(next);
            }
        });
    });
    *status.read()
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

#[derive(PartialEq)]
pub struct AdSlot;

impl Component for AdSlot {
    fn render(&self) -> impl IntoElement {
        let paint = use_hook(|| {
            RenderCallback::new(|ctx: &mut FillRenderContext| {
                SLOT.set(Some((
                    Area::new(ctx.origin, ctx.size),
                    ctx.scale_factor as f32,
                )));
            })
        });
        use_drop(|| {
            SLOT.set(None);
            sync();
        });

        rect()
            .width(Size::px(SLOT_WIDTH))
            .height(Size::px(SLOT_HEIGHT))
            .background(paint)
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
