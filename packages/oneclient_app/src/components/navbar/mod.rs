mod app_navbar;
mod onboarding_navbar;

pub use app_navbar::Navbar as AppNavbar;
pub use onboarding_navbar::OnboardingNavbar;

use freya::prelude::*;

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

pub fn window_controls_with(foreground: Option<Color>, on_close: fn()) -> Option<impl IntoElement> {
    if use_settings_snapshot().settings.hide_title_bar_buttons {
        return None;
    }

    let minimize = |_| {
        Platform::get().with_window(Platform::window_id(), |win| {
            win.set_minimized(true);
        });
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
            .child(MaximizeButton { foreground })
            .child(
                navbar_button(foreground)
                    .tooltip(t("oneclient.common.close"))
                    .child(Icon::new(IconType::X))
                    .on_press(close),
            ),
    )
}

/// Shows Restore while the window is maximized
#[derive(PartialEq)]
struct MaximizeButton {
    foreground: Option<Color>,
}

impl Component for MaximizeButton {
    fn render(&self) -> impl IntoElement {
        let mut maximized = use_state(|| false);
        // Dragging to the top edge or a system shortcut maximizes too, and every way resizes it
        let size = *Platform::get().current_window().root_size.read();
        use_side_effect_with_deps(&(size.width, size.height), move |_| {
            Platform::get().with_window(Platform::window_id(), move |win| {
                maximized.set_if_modified(win.is_maximized());
            });
        });

        let (icon, name) = if maximized() {
            (
                IconType::Minimize01,
                t("oneclient.components.navbar.restore"),
            )
        } else {
            (
                IconType::Maximize01,
                t("oneclient.components.navbar.maximize"),
            )
        };
        let button = navbar_button(self.foreground)
            .alt(name)
            // Windows shows its snap layouts there
            .maybe(!cfg!(target_os = "windows"), |button| button.tooltip(name))
            .child(Icon::new(icon).size(20.))
            .on_press(|_| {
                Platform::get().with_window(Platform::window_id(), |win| {
                    win.set_maximized(!win.is_maximized());
                });
            });
        #[cfg(target_os = "windows")]
        let button = {
            use crate::platform::frame;

            let owner = use_hook(frame::MaximizeArea::next);
            let main = crate::platform::main_window() == Some(Platform::window_id());
            use_drop(move || owner.clear());
            rect()
                .maybe(main, |el| {
                    el.on_sized(move |event: Event<SizedEventData>| owner.set(event.area))
                })
                .child(button)
        };
        button
    }
}
