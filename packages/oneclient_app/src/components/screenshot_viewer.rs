use std::path::{Path, PathBuf};
use std::rc::Rc;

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

#[derive(PartialEq)]
pub struct ScreenshotViewer {
    shots: Rc<[ScreenshotInfo]>,
    start: PathBuf,
    on_close: EventHandler<()>,
}

impl ScreenshotViewer {
    pub fn new(
        shots: Rc<[ScreenshotInfo]>,
        start: PathBuf,
        on_close: impl Into<EventHandler<()>>,
    ) -> Self {
        Self {
            shots,
            start,
            on_close: on_close.into(),
        }
    }
}

/// Where the viewed screenshot is now. A refresh shifts positions, so it is found by its file; only
/// once that's gone does the viewer take whatever moved into its place
fn viewed_index(shots: &[ScreenshotInfo], viewed: &Path, last: usize) -> Option<usize> {
    shots
        .iter()
        .position(|shot| shot.path == viewed)
        .or_else(|| shots.len().checked_sub(1).map(|end| last.min(end)))
}

impl Component for ScreenshotViewer {
    fn render(&self) -> impl IntoElement {
        let shots = self.shots.clone();
        let len = shots.len();

        let mut viewed = use_state(|| self.start.clone());
        let mut last_index = use_state(|| 0usize);
        let mut menu = use_state(|| None::<(f32, f32, PathBuf)>);
        let mut stage = use_state(|| (0f32, 0f32));
        let action = use_screenshot_action();
        let dispatch = use_dispatch();

        let found = viewed_index(&shots, &viewed.read(), *last_index.peek());
        let Some(idx) = found else {
            return rect().into_element();
        };
        let info = shots[idx].clone();
        last_index.set_if_modified(idx);
        // Later refreshes follow the file now on screen, not the one that disappeared
        if *viewed.peek() != info.path {
            viewed.set(info.path.clone());
        }
        let mut show = {
            let shots = shots.clone();
            move |to: usize| {
                if let Some(shot) = shots.get(to) {
                    viewed.set(shot.path.clone());
                }
            }
        };
        let mut key_show = show.clone();
        let mut prev_show = show.clone();

        let close = self.on_close.clone();
        let scrim_close = self.on_close.clone();
        let delete_close = self.on_close.clone();
        let menu_delete_close = self.on_close.clone();
        let backdrop_close = self.on_close.clone();
        let image_close = self.on_close.clone();
        let (image_w, image_h) = match info.resolution {
            Some(res) => {
                let (w, h) = fitted_size(*stage.read(), res);
                (Size::px(w), Size::px(h))
            }
            None => (Size::fill(), Size::fill()),
        };

        let has_prev = idx > 0;
        let has_next = idx + 1 < len;

        let preview = LocalImage::new(info.path.clone(), 0, false).skeleton(true);

        let open_path = info.path.clone();
        let copy_path = info.path.clone();
        let copy_dispatch = dispatch.clone();
        let delete_path = info.path.clone();

        let menu_path = info.path.clone();
        let menu_overlay = menu.read().clone().map(|(x, y, path)| {
            let menu_close = menu_delete_close.clone();

            // Nested inside this viewer's popup, so it has to be raised above it
            screenshot_context_menu(
                x,
                y,
                path,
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
                    .on_press(move |_| backdrop_close.call(()))
                    .on_global_key_down(move |e: Event<KeyboardEventData>| {
                        if !overlay_is_topmost(OVERLAY_BASE_LEVEL) {
                            return;
                        }
                        match &e.key {
                            Key::Named(NamedKey::ArrowLeft) if idx > 0 => key_show(idx - 1),
                            Key::Named(NamedKey::ArrowRight) if idx + 1 < len => key_show(idx + 1),
                            _ => {}
                        }
                    })
                    .child(
                        rect()
                            .vertical()
                            .width(Size::window_percent(88.))
                            .height(Size::window_percent(90.))
                            .spacing(12.)
                            .padding(Gaps::new_all(16.))
                            .content(Content::Flex)
                            .on_press(|e: Event<PressEventData>| e.stop_propagation())
                            .child(header_row(&info, idx, len, move |_| close.call(())))
                            .child(
                                rect()
                                    .width(Size::fill())
                                    .height(Size::flex(1.0))
                                    .horizontal()
                                    .cross_align(Alignment::Center)
                                    .content(Content::Flex)
                                    .spacing(12.)
                                    .overflow(Overflow::Clip)
                                    .child(chevron_btn(IconType::ArrowLeft, has_prev, move |_| {
                                        if idx > 0 {
                                            prev_show(idx - 1);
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
                                                    .width(image_w)
                                                    .height(image_h)
                                                    .on_press(|e: Event<PressEventData>| {
                                                        e.stop_propagation()
                                                    })
                                                    .on_secondary_down(
                                                        move |e: Event<PressEventData>| {
                                                            if let PressEventData::Mouse(m) =
                                                                e.data()
                                                            {
                                                                menu.set(Some((
                                                                    m.global_location.x as f32,
                                                                    m.global_location.y as f32,
                                                                    menu_path.clone(),
                                                                )));
                                                            }
                                                        },
                                                    )
                                                    .child(preview),
                                            ),
                                    )
                                    .child(chevron_btn(
                                        IconType::ArrowRight,
                                        has_next,
                                        move |_| {
                                            if idx + 1 < len {
                                                show(idx + 1);
                                            }
                                        },
                                    )),
                            )
                            .child(
                                rect()
                                    .horizontal()
                                    .width(Size::fill())
                                    .main_align(Alignment::End)
                                    .spacing(8.)
                                    .child(
                                        Button::new()
                                            .secondary()
                                            .on_press(move |_| {
                                                if let Some(dir) = open_path.parent() {
                                                    crate::platform::open_path(
                                                        &dir.to_string_lossy(),
                                                    );
                                                }
                                            })
                                            .child(Icon::new(IconType::Folder).size(14.))
                                            .text(t(
                                                "oneclient.components.screenshot_viewer.open_in_folder",
                                            )),
                                    )
                                    .child(
                                        Button::new()
                                            .secondary()
                                            .on_press(move |_| {
                                                copy_screenshot(&copy_dispatch, copy_path.clone());
                                            })
                                            .child(Icon::new(IconType::Copy01).size(14.))
                                            .text(t("oneclient.common.copy")),
                                    )
                                    .child(
                                        Button::new()
                                            .danger()
                                            .on_press(move |_| {
                                                action.mutate(ScreenshotAction::Delete {
                                                    path: delete_path.clone(),
                                                });
                                                delete_close.call(());
                                            })
                                            .child(Icon::new(IconType::Trash01).size(14.))
                                            .text(t("oneclient.common.delete")),
                                    ),
                            ),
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

pub fn copy_screenshot(dispatch: &Actions, path: PathBuf) {
    let dispatch = dispatch.clone();
    spawn_global(async move {
        match crate::platform::copy_image_to_clipboard(path).await {
            Ok(()) => dispatch
                .notify(t("oneclient.components.button.copied"))
                .body(t("oneclient.components.screenshot_viewer.copied"))
                .info()
                .icon(IconType::ClipboardCheck)
                .toast_only()
                .send(),
            Err(error) => {
                tracing::warn!(%error, "could not copy screenshot to the clipboard");
                dispatch
                    .notify(t("oneclient.components.screenshot_viewer.copy_failed"))
                    .error()
                    .send()
            }
        }
    });
}

fn fitted_size((w, h): (f32, f32), (iw, ih): (u32, u32)) -> (f32, f32) {
    if iw == 0 || ih == 0 {
        return (w, h);
    }
    let scale = (w / iw as f32).min(h / ih as f32);
    (iw as f32 * scale, ih as f32 * scale)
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
        .height(Size::px(42.))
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
                        .width(Size::fill())
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis)
                        .font_size(text_size(15.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(meta)
                        .width(Size::fill())
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_viewed_screenshot_is_followed_by_file_across_refreshes() {
        let shot = |name: &str| ScreenshotInfo {
            name: name.to_string(),
            size_bytes: 1,
            created: Default::default(),
            resolution: None,
            path: PathBuf::from(name),
        };
        let viewed = Path::new("b.png");

        let before = [shot("a.png"), shot("b.png"), shot("c.png")];
        assert_eq!(viewed_index(&before, viewed, 0), Some(1));
        // A new screenshot arrives above it
        let added = [shot("new.png"), shot("a.png"), shot("b.png"), shot("c.png")];
        assert_eq!(viewed_index(&added, viewed, 1), Some(2));

        // Deleted outside the launcher: whatever took its place, or the new last one
        let removed = [shot("a.png"), shot("c.png")];
        assert_eq!(viewed_index(&removed, viewed, 1), Some(1));
        assert_eq!(viewed_index(&removed, viewed, 5), Some(1));
        assert_eq!(viewed_index(&[], viewed, 1), None);
    }

    #[test]
    fn fitted_size_keeps_aspect() {
        assert_eq!(fitted_size((200., 100.), (100, 100)), (100., 100.));
        assert_eq!(fitted_size((100., 200.), (100, 50)), (100., 50.));
        assert_eq!(fitted_size((100., 200.), (0, 50)), (100., 200.));
    }
}
