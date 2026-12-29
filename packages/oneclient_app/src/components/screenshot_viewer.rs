use std::path::{Path, PathBuf};
use std::rc::Rc;

use freya::prelude::*;
use oneclient_core::ScreenshotInfo;

use crate::components::{
    Button, ContextMenu, Icon, IconType, LocalImage, OVERLAY_BASE_LEVEL, OVERLAY_MAX_LEVEL,
    OverlayPopup, overlay_is_topmost,
};
use crate::hooks::{Actions, delete_screenshots, run_to_end, use_dispatch};
use crate::i18n::{t, tf};
use crate::theme::{colors, glass, rounded, text_size};
use crate::ui::{border_all_color, fmt_date};
use crate::utils::{format_res, format_size};

pub(crate) const BACKDROP_ALPHA: f32 = 232.;
/// Clears the window's minimize, maximize and close buttons
pub(crate) const TOP_PX: f32 = 72.;
pub(crate) const SIDE_PX: f32 = 40.;
pub(crate) const FOOTER_GAP_PX: f32 = 24.;
/// The row of buttons under the picture, which toasts stay above
pub(crate) const FOOTER_SPACE_PX: f32 = FOOTER_GAP_PX + CONTROL_PX + 12.;
pub(crate) const ARROW_GAP_PX: f32 = 12.;
const CONTROL_PX: f32 = 36.;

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
        let mut confirming = use_state(|| None::<PathBuf>);
        let mut stage = use_state(|| (0f32, 0f32));
        let dispatch = use_dispatch();

        let shown = super::overlay_popup::use_popup_intro();
        crate::layout::use_lift_toasts(FOOTER_SPACE_PX, shown);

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
        let backdrop_close = self.on_close.clone();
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
            let doomed = path.clone();

            // Nested inside this viewer's popup, so it has to be raised above it
            screenshot_context_menu(
                x,
                y,
                path,
                dispatch.clone(),
                move |()| confirming.set(Some(doomed.clone())),
                None,
            )
            .overlay_level(OVERLAY_MAX_LEVEL)
            .on_close(move |_| menu.set(None))
            .into_element()
        });
        let confirm_overlay = confirming.read().clone().map(|path| {
            let closed = delete_close.clone();
            ConfirmScreenshotDelete {
                paths: vec![path],
                level: OVERLAY_MAX_LEVEL,
                on_cancel: (move |()| confirming.set(None)).into(),
                on_deleted: (move |()| {
                    confirming.set(None);
                    closed.call(());
                })
                .into(),
            }
            .into_element()
        });

        let tools = rect()
            .horizontal()
            .height(Size::px(CONTROL_PX))
            .child(
                tool_button(
                    IconType::Folder,
                    t("oneclient.components.screenshot_viewer.open_in_folder"),
                    control_ink(),
                )
                .on_press(move |_| {
                    if let Some(dir) = open_path.parent() {
                        crate::platform::open_path(&dir.to_string_lossy());
                    }
                }),
            )
            .child(
                tool_button(IconType::Copy01, t("oneclient.common.copy"), control_ink())
                    .on_press(move |_| copy_screenshot(&copy_dispatch, copy_path.clone())),
            )
            .child(
                tool_button(
                    IconType::Trash01,
                    t("oneclient.common.delete"),
                    colors::danger(),
                )
                .on_press(move |_| confirming.set(Some(delete_path.clone()))),
            );
        let close_button =
            tool_button(IconType::XClose, t("oneclient.common.close"), control_ink())
                .on_press(move |_| close.call(()));

        OverlayPopup::new()
            .enter_shift(0.)
            .on_close(move |_| scrim_close.call(()))
            .child(
                rect()
                    .vertical()
                    .content(Content::Flex)
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    // Dark enough that the page behind never competes with the picture
                    .background(Color::from_argb((BACKDROP_ALPHA * shown) as u8, 0, 0, 0))
                    .opacity(shown)
                    // The window's own buttons stay on top, so the picture starts under them
                    .padding(Gaps::new(TOP_PX, SIDE_PX, FOOTER_GAP_PX, SIDE_PX))
                    .spacing(FOOTER_GAP_PX)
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
                            .horizontal()
                            .width(Size::fill())
                            .height(Size::flex(1.0))
                            .cross_align(Alignment::Center)
                            .content(Content::Flex)
                            .spacing(ARROW_GAP_PX)
                            .child(arrow_button(
                                IconType::ArrowLeft,
                                t("oneclient.common.previous"),
                                has_prev,
                                move |_| {
                                    if idx > 0 {
                                        prev_show(idx - 1);
                                    }
                                },
                            ))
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
                                    .child(
                                        rect()
                                            .width(image_w)
                                            .height(image_h)
                                            .a11y_focusable(false)
                                            .on_press(|e: Event<PressEventData>| {
                                                e.stop_propagation()
                                            })
                                            .on_secondary_down(move |e: Event<PressEventData>| {
                                                if let PressEventData::Mouse(m) = e.data() {
                                                    menu.set(Some((
                                                        m.global_location.x as f32,
                                                        m.global_location.y as f32,
                                                        menu_path.clone(),
                                                    )));
                                                }
                                            })
                                            .child(preview),
                                    ),
                            )
                            .child(arrow_button(
                                IconType::ArrowRight,
                                t("oneclient.common.next"),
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
                            .content(Content::Flex)
                            .cross_align(Alignment::Center)
                            .spacing(8.)
                            .a11y_focusable(false)
                            .on_press(|e: Event<PressEventData>| e.stop_propagation())
                            .child(details(&info, idx, len))
                            .child(control_surface().child(tools))
                            .child(control_surface().child(close_button)),
                    ),
            )
            .maybe_child(menu_overlay)
            .maybe_child(confirm_overlay)
            .into_element()
    }
}

/// The screenshot menu shown both by the grid and by this viewer, so the two
/// cannot drift apart
pub fn screenshot_context_menu(
    x: f32,
    y: f32,
    path: PathBuf,
    dispatch: Actions,
    on_delete: impl Into<EventHandler<()>>,
    on_select: Option<EventHandler<()>>,
) -> ContextMenu {
    let open_path = path.clone();
    let copy_path = path;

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
        .danger_action(
            IconType::Trash01,
            t("oneclient.common.delete"),
            on_delete.into(),
        )
}

/// Asks before deleting, and stays open until the files are gone
#[derive(PartialEq)]
pub struct ConfirmScreenshotDelete {
    pub paths: Vec<PathBuf>,
    pub level: u8,
    pub on_cancel: EventHandler<()>,
    pub on_deleted: EventHandler<()>,
}

impl Component for ConfirmScreenshotDelete {
    fn render(&self) -> impl IntoElement {
        let mut deleting = use_state(|| false);
        let dispatch = use_dispatch();
        let paths = self.paths.clone();
        let count = paths.len();
        let cancel = self.on_cancel.clone();
        let failed_cancel = self.on_cancel.clone();
        let on_cancel = self.on_cancel.clone();
        let on_deleted = self.on_deleted.clone();
        crate::view::app::cluster::dialog_at(
            self.level,
            tf(
                if count == 1 {
                    "oneclient.cluster.screenshots.delete.title.one"
                } else {
                    "oneclient.cluster.screenshots.delete.title.other"
                },
                &[&count],
            ),
            t("oneclient.cluster.screenshots.delete.body").to_string(),
            None,
            move || {
                if !deleting() {
                    on_cancel.call(());
                }
            },
            [
                Button::new()
                    .secondary()
                    .enabled(!deleting())
                    .on_press(move |_| cancel.call(()))
                    .text(t("oneclient.common.cancel"))
                    .into_element(),
                Button::new()
                    .danger()
                    .enabled(!deleting())
                    .on_press(move |_| {
                        deleting.set(true);
                        let (paths, dispatch) = (paths.clone(), dispatch.clone());
                        let (failed_cancel, on_deleted) =
                            (failed_cancel.clone(), on_deleted.clone());
                        let work = async move {
                            let failed = delete_screenshots(paths).await;
                            if let Some(first) = failed.first() {
                                let name = first.file_name().unwrap_or_default().to_string_lossy();
                                dispatch
                                    .notify(match failed.len() {
                                        1 => tf(
                                            "oneclient.cluster.screenshots.delete.failed.one",
                                            &[&name],
                                        ),
                                        n => tf(
                                            "oneclient.cluster.screenshots.delete.failed.other",
                                            &[&n],
                                        ),
                                    })
                                    .error()
                                    .send();
                            }
                            failed.is_empty()
                        };
                        run_to_end(work, move |deleted| {
                            if deleted {
                                on_deleted.call(());
                            } else {
                                failed_cancel.call(());
                            }
                        });
                    })
                    .child(Icon::new(IconType::Trash01).size(14.))
                    .text(t("oneclient.common.delete"))
                    .into_element(),
            ],
        )
    }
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

/// The ink of the viewer's controls, on [`control_surface`]
pub(crate) fn control_ink() -> Color {
    if colors::active_theme().liquid_glass {
        colors::on_media()
    } else {
        colors::fg_primary()
    }
}

/// The box the viewer's controls sit in, readable over any picture
pub(crate) fn control_surface() -> Rect {
    if colors::active_theme().liquid_glass {
        // Lighter than on a picture, since the page behind the viewer is nearly black
        let fill = Color::from_rgb(84, 88, 101);
        return glass::content(rect().overflow(Overflow::Clip), fill, CONTROL_PX / 2.);
    }
    rect()
        .corner_radius(rounded(9.))
        .overflow(Overflow::Clip)
        .background(colors::component_bg())
        .border(border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner))
}

pub(crate) fn tool_button(icon: IconType, name: &'static str, ink: Color) -> Button {
    Button::new()
        .ghost()
        .icon()
        .width(Size::px(CONTROL_PX))
        .height(Size::px(CONTROL_PX))
        .alt(name)
        .tooltip(name)
        .child(Icon::new(icon).size(17.).color(ink))
}

pub(crate) fn arrow_button(
    icon: IconType,
    name: &'static str,
    enabled: bool,
    on_press: impl Into<EventHandler<Event<PressEventData>>>,
) -> impl IntoElement {
    let on_press = on_press.into();
    control_surface()
        .opacity(if enabled { 1. } else { 0.45 })
        // A press on a spent arrow must not fall through and close the viewer
        .a11y_focusable(false)
        .on_press(|e: Event<PressEventData>| e.stop_propagation())
        .child(
            Button::new()
                .ghost()
                .icon()
                .width(Size::px(CONTROL_PX))
                .height(Size::px(CONTROL_PX))
                .enabled(enabled)
                .alt(name)
                .tooltip(name)
                .on_press(move |e: Event<PressEventData>| {
                    e.stop_propagation();
                    on_press.call(e);
                })
                .child(Icon::new(icon).size(18.).color(control_ink())),
        )
}

/// File name, then its place in the list, resolution, size and date
fn details(info: &ScreenshotInfo, idx: usize, len: usize) -> impl IntoElement {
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
    let line = |text: String| {
        label()
            .text(text)
            .width(Size::fill())
            .max_lines(1)
            .text_overflow(TextOverflow::Ellipsis)
    };

    rect()
        .vertical()
        .width(Size::flex(1.0))
        .spacing(2.)
        .child(
            line(info.name.clone())
                .font_size(text_size(15.))
                .font_weight(FontWeight::SEMI_BOLD)
                .color(colors::on_media()),
        )
        .child(
            line(meta)
                .font_size(text_size(12.))
                .color(colors::on_media().with_a(190)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fitted_size_keeps_aspect() {
        assert_eq!(fitted_size((200., 100.), (100, 100)), (100., 100.));
        assert_eq!(fitted_size((100., 200.), (100, 50)), (100., 50.));
        assert_eq!(fitted_size((100., 200.), (0, 50)), (100., 200.));
    }
}
