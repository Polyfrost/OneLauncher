use std::path::PathBuf;

use freya::prelude::*;
use oneclient_core::ScreenshotInfo;

use crate::components::{
    Button, ContextMenu, Icon, IconType, LocalImage, OVERLAY_BASE_LEVEL, OVERLAY_MAX_LEVEL,
    OverlayPopup, overlay_is_topmost,
};
use crate::hooks::{
    Actions, ScreenshotAction, UseScreenshotAction, use_dispatch, use_screenshot_action,
};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::fmt_date;
use crate::utils::{format_res, format_size};

pub fn copy_screenshot(dispatch: &Actions, path: PathBuf) {
    crate::platform::copy_image_to_clipboard(path);
    dispatch
        .notify(t("oneclient.components.button.copied"))
        .body(t("oneclient.components.screenshot_viewer.copied"))
        .info()
        .icon(IconType::ClipboardCheck)
        .toast_only()
        .send();
}

const SPACING: f32 = 12.;
const HEADER_HEIGHT: f32 = 40.;
const FOOTER_HEIGHT: f32 = 36.;
const CHROME_HEIGHT: f32 = HEADER_HEIGHT + FOOTER_HEIGHT + SPACING * 2.;

#[derive(PartialEq)]
pub struct ScreenshotViewer {
    shots: Vec<ScreenshotInfo>,
    start: usize,
    on_close: EventHandler<()>,
}

impl ScreenshotViewer {
    pub fn new(
        shots: Vec<ScreenshotInfo>,
        start: usize,
        on_close: impl Into<EventHandler<()>>,
    ) -> Self {
        Self {
            shots,
            start,
            on_close: on_close.into(),
        }
    }
}

impl Component for ScreenshotViewer {
    fn render(&self) -> impl IntoElement {
        let shots = self.shots.clone();
        let len = shots.len();

        let mut index = use_state({
            let start = self.start.min(len.saturating_sub(1));
            move || start
        });
        let mut menu = use_state(|| None::<(f32, f32)>);
        let mut stage = use_state(|| (0f32, 0f32));
        let action = use_screenshot_action();
        let dispatch = use_dispatch();

        if len == 0 {
            return rect().into_element();
        }
        let idx = (*index.read()).min(len - 1);
        let info = shots[idx].clone();

        let close = self.on_close.clone();
        let scrim_close = self.on_close.clone();
        let delete_close = self.on_close.clone();
        let menu_delete_close = self.on_close.clone();
        let backdrop_close = self.on_close.clone();
        let image_close = self.on_close.clone();
        let (image_w, image_h, column_h) = match info.resolution {
            Some(res) => {
                let (stage_w, stage_h) = *stage.read();
                let (w, h) = fitted_size((stage_w, (stage_h - CHROME_HEIGHT).max(0.)), res);
                (Size::px(w), Size::px(h), Size::auto())
            }
            None => (Size::fill(), Size::flex(1.0), Size::fill()),
        };

        let has_prev = idx > 0;
        let has_next = idx + 1 < len;

        let preview = LocalImage::new(info.path.clone(), 0, false).skeleton(true);

        let open_path = info.path.clone();
        let copy_path = info.path.clone();
        let copy_dispatch = dispatch.clone();
        let delete_path = info.path.clone();

        let menu_overlay = (*menu.read()).map(|(x, y)| {
            let menu_close = menu_delete_close.clone();

            // Nested inside this viewer's popup, so it has to be raised above it
            screenshot_context_menu(
                x,
                y,
                info.path.clone(),
                action,
                dispatch.clone(),
                move |()| menu_close.call(()),
                None,
            )
            .overlay_level(OVERLAY_MAX_LEVEL)
            .on_close(move |_| menu.set(None))
            .into_element()
        });

        OverlayPopup::new()
            .on_close(move |_| scrim_close.call(()))
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .background(Color::from_argb(210, 0, 0, 0))
                    .on_press(move |_| backdrop_close.call(()))
                    .on_global_key_down(move |e: Event<KeyboardEventData>| {
                        if !overlay_is_topmost(OVERLAY_BASE_LEVEL) {
                            return;
                        }
                        match &e.key {
                            Key::Named(NamedKey::ArrowLeft) if idx > 0 => index.set(idx - 1),
                            Key::Named(NamedKey::ArrowRight) if idx + 1 < len => index.set(idx + 1),
                            _ => {}
                        }
                    })
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::window_percent(88.))
                            .height(Size::window_percent(90.))
                            .cross_align(Alignment::Center)
                            .content(Content::Flex)
                            .spacing(12.)
                            .padding(Gaps::new_all(16.))
                            .on_press(|e: Event<PressEventData>| e.stop_propagation())
                            .child(chevron_btn(IconType::ArrowLeft, has_prev, move |_| {
                                if idx > 0 {
                                    index.set(idx - 1);
                                }
                            }))
                            .child(
                                rect()
                                    .width(Size::flex(1.0))
                                    .height(Size::fill())
                                    .on_sized(move |e: Event<SizedEventData>| {
                                        let size = (e.area.width(), e.area.height());
                                        if *stage.read() != size {
                                            stage.set(size);
                                        }
                                    })
                                    .center()
                                    .on_press(move |_| image_close.call(()))
                                    .child(
                                        rect()
                                            .vertical()
                                            .width(image_w)
                                            .height(column_h)
                                            .content(Content::Flex)
                                            .spacing(SPACING)
                                            .on_press(|e: Event<PressEventData>| {
                                                e.stop_propagation()
                                            })
                                            .child(header_row(&info, idx, len, move |_| {
                                                close.call(())
                                            }))
                                            .child(
                                                rect()
                                                    .width(Size::fill())
                                                    .height(image_h)
                                                    .on_secondary_down(
                                                        move |e: Event<PressEventData>| {
                                                            if let PressEventData::Mouse(m) =
                                                                e.data()
                                                            {
                                                                menu.set(Some((
                                                                    m.global_location.x as f32,
                                                                    m.global_location.y as f32,
                                                                )));
                                                            }
                                                        },
                                                    )
                                                    .child(preview),
                                            )
                                            .child(
                                                rect()
                                                    .horizontal()
                                                    .width(Size::fill())
                                                    .height(Size::px(FOOTER_HEIGHT))
                                                    .cross_align(Alignment::Center)
                                                    .main_align(Alignment::SpaceBetween)
                                                    .child(
                                                        rect()
                                                            .horizontal()
                                                            .spacing(8.)
                                                            .child(
                                                                Button::new()
                                                                    .secondary()
                                                                    .on_press(move |_| {
                                                                        if let Some(dir) =
                                                                            open_path.parent()
                                                                        {
                                                                            crate::platform::open_path(
                                                                                &dir.to_string_lossy(),
                                                                            );
                                                                        }
                                                                    })
                                                                    .child(
                                                                        Icon::new(IconType::Folder)
                                                                            .size(14.),
                                                                    )
                                                                    .text(t(
                                                                        "oneclient.components.screenshot_viewer.open_in_folder",
                                                                    )),
                                                            )
                                                            .child(
                                                                Button::new()
                                                                    .secondary()
                                                                    .on_press(move |_| {
                                                                        copy_screenshot(
                                                                            &copy_dispatch,
                                                                            copy_path.clone(),
                                                                        );
                                                                    })
                                                                    .child(
                                                                        Icon::new(IconType::Copy01)
                                                                            .size(14.),
                                                                    )
                                                                    .text(t("oneclient.common.copy")),
                                                            ),
                                                    )
                                                    .child(
                                                        Button::new()
                                                            .danger()
                                                            .on_press(move |_| {
                                                                action.mutate(
                                                                    ScreenshotAction::Delete {
                                                                        path: delete_path.clone(),
                                                                    },
                                                                );
                                                                delete_close.call(());
                                                            })
                                                            .child(
                                                                Icon::new(IconType::Trash01).size(14.),
                                                            )
                                                            .text(t("oneclient.common.delete")),
                                                    ),
                                            ),
                                    ),
                            )
                            .child(chevron_btn(IconType::ArrowRight, has_next, move |_| {
                                if idx + 1 < len {
                                    index.set(idx + 1);
                                }
                            })),
                    ),
            )
            .maybe_child(menu_overlay)
            .into_element()
    }
}

/// The screenshot menu shown both by the grid and by this viewer, so the two
/// cannot drift apart
pub fn screenshot_context_menu(
    x: f32,
    y: f32,
    path: PathBuf,
    action: UseScreenshotAction,
    dispatch: Actions,
    on_deleted: impl Into<EventHandler<()>>,
    on_select: Option<EventHandler<()>>,
) -> ContextMenu {
    let open_path = path.clone();
    let copy_path = path.clone();
    let delete_path = path;
    let on_deleted = on_deleted.into();

    let context_menu = match on_select {
        Some(on_select) => ContextMenu::new(x, y)
            .action(
                IconType::Check,
                t("oneclient.components.screenshot_viewer.select"),
                on_select,
            )
            .separator(),
        None => ContextMenu::new(x, y),
    };
    context_menu
        .action(
            IconType::Folder,
            t("oneclient.components.screenshot_viewer.open_in_folder"),
            move |()| {
                if let Some(dir) = open_path.parent() {
                    crate::platform::open_path(&dir.to_string_lossy());
                }
            },
        )
        .action(IconType::Copy01, t("oneclient.common.copy"), move |()| {
            copy_screenshot(&dispatch, copy_path.clone());
        })
        .separator()
        .danger_action(IconType::Trash01, t("oneclient.common.delete"), move |()| {
            action.mutate(ScreenshotAction::Delete {
                path: delete_path.clone(),
            });
            on_deleted.call(());
        })
}

fn fitted_size((w, h): (f32, f32), (iw, ih): (u32, u32)) -> (f32, f32) {
    if iw == 0 || ih == 0 {
        return (w, h);
    }
    let scale = (w / iw as f32).min(h / ih as f32);
    (iw as f32 * scale, ih as f32 * scale)
}

#[cfg(test)]
mod tests {
    use super::fitted_size;

    #[test]
    fn fitted_size_keeps_aspect() {
        assert_eq!(fitted_size((200., 100.), (100, 100)), (100., 100.));
        assert_eq!(fitted_size((100., 200.), (100, 50)), (100., 50.));
        assert_eq!(fitted_size((100., 200.), (0, 50)), (100., 200.));
    }
}

fn chevron_btn(
    icon: IconType,
    enabled: bool,
    on_press: impl Into<EventHandler<Event<PressEventData>>>,
) -> impl IntoElement {
    let base = rect()
        .width(Size::px(44.))
        .height(Size::px(44.))
        .center()
        .corner_radius(rounded(22.));

    if !enabled {
        return base
            .background(Color::from_argb(70, 0, 0, 0))
            .on_press(|_| {})
            .child(
                Icon::new(icon)
                    .size(26.)
                    .color(colors::on_media().with_a(90)),
            )
            .into_element();
    }

    base.background(Color::from_argb(140, 0, 0, 0))
        .cursor(CursorIcon::Pointer)
        .on_press(on_press)
        .child(Icon::new(icon).size(26.).color(colors::on_media()))
        .into_element()
}

fn header_row(
    info: &ScreenshotInfo,
    idx: usize,
    len: usize,
    on_close: impl Into<EventHandler<Event<PressEventData>>>,
) -> impl IntoElement {
    let mut meta = format!(
        "{} • {}",
        format_size(info.size_bytes),
        fmt_date(info.created)
    );

    if let Some(res) = info.resolution {
        meta = format!("{} • {}", format_res(res), meta);
    }

    if len > 1 {
        meta = tf(
            "oneclient.components.screenshot_viewer.position",
            &[&(idx + 1), &len, &meta],
        );
    }

    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(HEADER_HEIGHT))
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .child(
            rect()
                .vertical()
                .width(Size::flex(1.0))
                .spacing(2.)
                .child(
                    label()
                        .text(info.name.clone())
                        .font_size(text_size(15.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(meta)
                        .font_size(text_size(11.))
                        .color(colors::fg_secondary()),
                ),
        )
        .child(
            Button::new()
                .ghost()
                .icon()
                .tooltip(t("oneclient.common.close"))
                .on_press(on_close)
                .child(Icon::new(IconType::XClose).size(18.)),
        )
        .into_element()
}
