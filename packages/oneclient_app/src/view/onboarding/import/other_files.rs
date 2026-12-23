//! "Other files" on the "What should come along?" screen: one row like the
//! rest, which opens to pick single files and folders

use freya::prelude::*;

use super::bring::{PartRow, size_or_small};
use super::card::{check_box, check_box_some};
use super::frame::keyboard_ring;
use super::plan::{ImportPlan, SourceId};
use crate::components::{Icon, IconType};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};

/// A folder with more than this is not one anyone picks through
const ITEMS_SHOWN: usize = 150;

#[derive(PartialEq)]
pub(super) struct OtherFiles {
    /// The row itself, as any other part's
    pub(super) row: PartRow,
    /// Everything it holds with its size, largest first; empty until measured
    pub(super) items: Vec<(String, u64)>,
    /// Whether each of `items` comes along
    pub(super) on: Vec<bool>,
    pub(super) source: SourceId,
    pub(super) plan: State<ImportPlan>,
    pub(super) scroll: ScrollController,
    /// Where the list's content starts, in the window
    pub(super) anchors: State<(f32, Option<f32>)>,
}

impl Component for OtherFiles {
    fn render(&self) -> impl IntoElement {
        let mut open = use_state(|| false);
        // Just opened: its files are below the edge until the list moves
        let mut reveal = use_state(|| false);
        let mut top = use_state(|| 0.0_f32);
        let anchors = self.anchors;
        let mut scroll = self.scroll;

        let names: Vec<String> = self.items.iter().map(|(name, _)| name.clone()).collect();
        let mut row = self.row.clone();
        row.mixed = row.on && self.on.contains(&false);
        let mut plan = self.plan;
        let (source, all) = (self.source.clone(), names.clone());
        row.on_toggle = Some(EventHandler::new(move |()| {
            if let Some(source) = plan.write().source_mut(&source) {
                source.toggle_other(&all);
            }
        }));
        row.choose = (!self.items.is_empty()).then(|| {
            let press = EventHandler::new(move |()| {
                let now = !*open.peek();
                open.set(now);
                reveal.set(now);
            });
            (*open.read(), press)
        });

        let more = self.items.len().saturating_sub(ITEMS_SHOWN);
        let files = open.read().then(|| {
            let rows =
                self.items
                    .iter()
                    .zip(&self.on)
                    .take(ITEMS_SHOWN)
                    .map(|((name, bytes), on)| {
                        FileRow {
                            name: name.clone(),
                            bytes: *bytes,
                            on: *on,
                            all: names.clone(),
                            source: self.source.clone(),
                            plan: self.plan,
                        }
                        .into_element()
                    });
            rect()
                .vertical()
                .width(Size::fill())
                .padding(Gaps::new(2., 0., 6., 30.))
                .on_sized(move |_| {
                    if *reveal.peek() {
                        reveal.set(false);
                        let above = (*top.peek() - anchors.peek().0).max(0.);
                        scroll.scroll_to_y(-(above.round() as i32));
                    }
                })
                .children(rows)
                .maybe_child((more > 0).then(|| {
                    label()
                        .text(tf("oneclient.onboarding.import.bring.other_more", &[&more]))
                        .font_size(text_size(12.))
                        .margin(Gaps::new(6., 10., 6., 10.))
                        .color(colors::fg_secondary_readable())
                }))
        });
        rect()
            .vertical()
            .width(Size::fill())
            .on_sized(move |e: Event<SizedEventData>| top.set_if_modified(e.area.min_y()))
            .child(row)
            .maybe_child(files)
    }
}

/// One file or folder in "Other files"
#[derive(PartialEq)]
struct FileRow {
    name: String,
    bytes: u64,
    on: bool,
    /// Every name in the list
    all: Vec<String>,
    source: SourceId,
    plan: State<ImportPlan>,
}

impl Component for FileRow {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let mut plan = self.plan;
        let (source, name, all) = (self.source.clone(), self.name.clone(), self.all.clone());
        let on = self.on;
        let color = if on {
            colors::fg_primary()
        } else {
            colors::fg_secondary_readable()
        };
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(34.))
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_symmetric(0., 10.))
            .corner_radius(rounded(9.))
            .background(if *hovering.read() {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::CheckBox)
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |_| {
                if let Some(source) = plan.write().source_mut(&source) {
                    source.set_other(&name, &all, !on);
                }
            })
            .child(check_box(on))
            .child(
                label()
                    .text(self.name.clone())
                    .font_size(text_size(12.5))
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .width(Size::flex(1.))
                    .color(color),
            )
            .child(
                label()
                    .text(size_or_small(self.bytes))
                    .font_size(text_size(12.))
                    .max_lines(1)
                    .width(Size::px(84.))
                    .text_align(TextAlign::End)
                    .color(color),
            )
    }
}

/// The row's box: everything, some of it, or nothing
pub(super) fn row_box(on: bool, mixed: bool) -> Element {
    if mixed {
        check_box_some()
    } else {
        check_box(on)
    }
}

/// "Choose", which opens the row
#[derive(PartialEq)]
pub(super) struct ChooseButton {
    pub(super) open: bool,
    pub(super) on_press: EventHandler<()>,
}

impl Component for ChooseButton {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let on_press = self.on_press.clone();
        let (text, icon) = if self.open {
            (
                t("oneclient.onboarding.import.bring.other_close"),
                IconType::ChevronDown,
            )
        } else {
            (
                t("oneclient.onboarding.import.bring.other_open"),
                IconType::ChevronRight,
            )
        };
        rect()
            .horizontal()
            .height(Size::px(28.))
            .cross_align(Alignment::Center)
            .spacing(4.)
            .padding(Gaps::new_symmetric(0., 8.))
            .corner_radius(rounded(7.))
            .background(if *hovering.read() {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |e: Event<PressEventData>| {
                e.stop_propagation();
                on_press.call(());
            })
            .child(
                label()
                    .text(text)
                    .font_size(text_size(12.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .max_lines(1)
                    .color(colors::brand_text()),
            )
            .child(Icon::new(icon).size(14.).color(colors::brand_text()))
    }
}
