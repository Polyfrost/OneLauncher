mod app_navbar;
mod onboarding_navbar;

pub use app_navbar::Navbar as AppNavbar;
pub use onboarding_navbar::OnboardingNavbar;

use freya::prelude::*;
#[cfg(target_os = "macos")]
use freya::winit::window::Fullscreen;
use freya::winit::window::Window;

use crate::components::{Button, Icon, IconType};
use crate::hooks::use_settings_snapshot;
use crate::i18n::t;

pub(crate) fn navbar_button(foreground: Option<Color>) -> Button {
    Button::new()
        .ghost()
        .foreground(foreground)
        .icon()
        .width(Size::px(36.))
        .height(Size::px(36.))
}

pub fn window_controls() -> Option<impl IntoElement> {
    window_controls_with(None, close_launcher)
}

pub(crate) fn close_launcher() {
    crate::view::chat::close_chat_window();
    crate::platform::close();
}

#[cfg(target_os = "macos")]
const EXPAND_TOOLTIP: &str = "oneclient.components.navbar.fullscreen";
#[cfg(not(target_os = "macos"))]
const EXPAND_TOOLTIP: &str = "oneclient.components.navbar.maximize";

#[cfg(target_os = "macos")]
fn toggle_expanded(window: &Window) {
    window.set_fullscreen(match window.fullscreen() {
        Some(_) => None,
        None => Some(Fullscreen::Borderless(None)),
    });
}

#[cfg(not(target_os = "macos"))]
fn toggle_expanded(window: &Window) {
    window.set_maximized(!window.is_maximized());
}

pub fn window_controls_with(
    foreground: Option<Color>,
    on_close: fn(),
) -> Option<impl IntoElement> {
    if use_settings_snapshot().settings.hide_title_bar_buttons {
        return None;
    }

    let minimize = |_| {
        Platform::get().with_window(Platform::window_id(), |win| {
            win.set_minimized(true);
        });
    };

    let maximize = |_| {
        Platform::get().with_window(Platform::window_id(), |win| toggle_expanded(win));
    };

    let close = move |_| on_close();

    Some(
        rect()
            .horizontal()
            .main_align(Alignment::End)
            .cross_align(Alignment::Center)
            .spacing(8.)
            .layer(Layer::OverlayLevel(15))
            .child(
                navbar_button(foreground)
                    .tooltip(t("oneclient.components.navbar.minimize"))
                    .child(Icon::new(IconType::Minus))
                    .on_press(minimize),
            )
            .child(
                navbar_button(foreground)
                    .tooltip(t(EXPAND_TOOLTIP))
                    .child(Icon::new(IconType::Maximize01).size(20.))
                    .on_press(maximize),
            )
            .child(
                navbar_button(foreground)
                    .tooltip(t("oneclient.common.close"))
                    .child(Icon::new(IconType::X))
                    .on_press(close),
            ),
    )
}
