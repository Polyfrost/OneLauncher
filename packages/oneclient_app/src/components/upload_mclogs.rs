use std::path::PathBuf;

use freya::prelude::*;
use freya::query::MutationStateData;
use freya::text_edit::Clipboard;

use crate::components::{Button, Icon, IconType, OVERLAY_BASE_LEVEL, OverlayPopup};
use crate::hooks::{UseUploadLog, use_dispatch};
use crate::i18n::{t, tf};
use crate::launcher::off_ui;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::app::cluster::logs::Confirm;

#[derive(PartialEq)]
pub struct UploadToMclogs {
    path: Option<PathBuf>,
    confirm: State<Option<Confirm>>,
    toolbar: bool,
}

impl UploadToMclogs {
    pub fn new(path: Option<PathBuf>, confirm: State<Option<Confirm>>) -> Self {
        Self {
            path,
            confirm,
            toolbar: false,
        }
    }

    pub fn toolbar(mut self) -> Self {
        self.toolbar = true;
        self
    }
}

impl Component for UploadToMclogs {
    fn render(&self) -> impl IntoElement {
        let mut confirm = self.confirm;
        let path = self.path.clone();
        let current_path = use_reactive(&self.path);

        let button = Button::new().secondary();
        let button = if self.toolbar {
            button.height(Size::px(34.)).font_size(text_size(12.))
        } else {
            button
        };
        button
            .enabled(path.is_some())
            .on_press(move |_| {
                let Some(path) = path.clone() else {
                    return;
                };
                spawn(async move {
                    let checked = path.clone();
                    let check =
                        off_ui(
                            async move { oneclient_core::log_exceeds_upload_limit(&checked).await },
                        )
                        .await;
                    if *current_path.peek() != Some(path) {
                        return;
                    }
                    let too_long = match check {
                        Ok(too_long) => too_long,
                        Err(err) => {
                            tracing::warn!("log size check failed: {err:?}");
                            false
                        }
                    };
                    confirm.set(Some(if too_long {
                        Confirm::UploadTooLong
                    } else {
                        Confirm::Upload
                    }));
                });
            })
            .child(Icon::new(IconType::LinkExternal01).size(15.))
            .text(t("oneclient.components.upload_mclogs.upload"))
    }
}

pub fn notify_log_truncated(dispatch: &crate::Actions) {
    dispatch
        .notify(t("oneclient.components.upload_mclogs.truncated.title"))
        .body(t("oneclient.components.upload_mclogs.truncated.body"))
        .info()
        .icon(IconType::AlertTriangle)
        .send();
}

pub fn use_mclogs_feedback(upload: UseUploadLog) -> Option<impl IntoElement> {
    let dispatch = use_dispatch();
    let mut success = use_state(|| None::<String>);
    let mut handled = use_state(|| match &*upload.peek().state() {
        MutationStateData::Settled {
            settlement_instant, ..
        } => Some(*settlement_instant),
        _ => None,
    });

    use_side_effect(move || {
        let reader = upload.read();
        let state = reader.state();
        let MutationStateData::Settled {
            res,
            settlement_instant,
        } = &*state
        else {
            return;
        };

        if *handled.peek() == Some(*settlement_instant) {
            return;
        }
        handled.set(Some(*settlement_instant));

        match res {
            Ok(result) => {
                let body = match Clipboard::set(result.url.clone()) {
                    Ok(()) => tf(
                        "oneclient.components.upload_mclogs.uploaded.body",
                        &[&result.url],
                    ),
                    Err(err) => {
                        tracing::warn!("clipboard copy failed: {err:?}");
                        result.url.clone()
                    }
                };
                success.set(Some(body));

                if result.truncated {
                    notify_log_truncated(&dispatch);
                }
            }
            Err(err) => {
                dispatch
                    .notify(t("oneclient.components.upload_mclogs.failed"))
                    .body(err.to_string())
                    .error()
                    .send();
            }
        }
    });

    success.read().clone().map(|body| UploadSuccessDialog {
        body,
        on_close: EventHandler::from(move |()| success.set(None)),
    })
}

#[derive(PartialEq)]
struct UploadSuccessDialog {
    body: String,
    on_close: EventHandler<()>,
}

impl Component for UploadSuccessDialog {
    fn render(&self) -> impl IntoElement {
        let previous_focus = use_hook(|| {
            *Platform::get()
                .current_window()
                .focused_accessibility_id
                .peek()
        });
        let close_button = use_a11y();
        let on_close = self.on_close.clone();
        let close = move |_| {
            on_close.call(());
            previous_focus.request_focus();
        };
        let close_from_button = close.clone();
        let title = t("oneclient.components.upload_mclogs.uploaded.title");

        OverlayPopup::new()
            .overlay_level(OVERLAY_BASE_LEVEL + 3)
            .a11y_label(title)
            .on_close(close)
            .on_key_down(move |event: Event<KeyboardEventData>| {
                if event.key == Key::Named(NamedKey::Tab)
                    && (event.modifiers.is_empty() || event.modifiers == Modifiers::SHIFT)
                {
                    event.prevent_default();
                    close_button.request_focus();
                }
            })
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .child(
                        rect()
                            .vertical()
                            .width(Size::px(440.))
                            .max_width(Size::window_percent(90.))
                            .spacing(14.)
                            .padding(Gaps::new_all(20.))
                            .corner_radius(rounded(14.))
                            .background(colors::card())
                            .border(border_all_color(1., colors::component_border()))
                            .child(
                                label()
                                    .text(title)
                                    .font_size(text_size(16.))
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .color(colors::fg_primary()),
                            )
                            .child(
                                label()
                                    .text(self.body.clone())
                                    .width(Size::fill())
                                    .font_size(text_size(12.))
                                    .color(colors::fg_secondary()),
                            )
                            .child(
                                rect()
                                    .horizontal()
                                    .width(Size::fill())
                                    .main_align(Alignment::End)
                                    .child(
                                        Button::new()
                                            .primary()
                                            .a11y_id(close_button)
                                            .on_press(move |_| close_from_button(()))
                                            .text(t("oneclient.common.close")),
                                    ),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use freya_testing::prelude::*;

    use super::*;

    const TRIGGER: AccessibilityId = AccessibilityId(900_501);

    fn app() -> Element {
        let mut success = use_state(|| false);
        rect()
            .child(
                Button::new()
                    .a11y_id(TRIGGER)
                    .on_press(move |_| success.set(true))
                    .text("Finish upload"),
            )
            .maybe_child(success.read().then(|| UploadSuccessDialog {
                body: "https://mclo.gs/example".to_owned(),
                on_close: EventHandler::from(move |()| success.set(false)),
            }))
            .into_element()
    }

    fn focused(test: &TestingRunner) -> AccessibilityId {
        test.run_in(|| {
            *Platform::get()
                .current_window()
                .focused_accessibility_id
                .peek()
        })
    }

    fn press(test: &mut TestingRunner, key: NamedKey, code: Code, modifiers: Modifiers) {
        test.send_event(PlatformEvent::Keyboard {
            name: KeyboardEventName::KeyDown,
            key: Key::Named(key),
            code,
            modifiers,
        });
        test.sync_and_update();
        test.sync_and_update();
    }

    #[test]
    fn upload_success_dialog_contains_keyboard_focus_and_restores_it_on_close() {
        let mut test = launch_test(app);
        test.run_in(|| TRIGGER.request_focus());
        test.sync_and_update();
        assert_eq!(focused(&test), TRIGGER);

        press(&mut test, NamedKey::Enter, Code::Enter, Modifiers::empty());
        let dialog = focused(&test);
        assert_ne!(dialog, TRIGGER);
        test.run_in(|| {
            let window = Platform::get().current_window();
            let node = window.focused_accessibility_node.peek();
            assert_eq!(node.role(), AccessibilityRole::Dialog);
            assert_eq!(
                node.label(),
                Some(t("oneclient.components.upload_mclogs.uploaded.title")),
            );
        });

        press(&mut test, NamedKey::Tab, Code::Tab, Modifiers::empty());
        let close_button = focused(&test);
        assert_ne!(close_button, dialog);
        assert_ne!(close_button, TRIGGER);

        press(&mut test, NamedKey::Tab, Code::Tab, Modifiers::SHIFT);
        assert_eq!(focused(&test), close_button);

        press(&mut test, NamedKey::Enter, Code::Enter, Modifiers::empty());
        assert_eq!(focused(&test), TRIGGER);

        press(&mut test, NamedKey::Enter, Code::Enter, Modifiers::empty());
        assert_ne!(focused(&test), TRIGGER);
        press(
            &mut test,
            NamedKey::Escape,
            Code::Escape,
            Modifiers::empty(),
        );
        assert_eq!(focused(&test), TRIGGER);
    }
}
