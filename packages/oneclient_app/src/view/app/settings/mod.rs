mod accounts;
mod appearance;
pub(crate) mod appearance_picker;

mod apis;
mod changelog;
mod developer;
mod java;
mod language;
mod launcher;
mod minecraft;
mod storage;
mod theme_editor;

use std::cell::RefCell;

use freya::prelude::*;

pub use accounts::SettingsAccounts;
pub use apis::SettingsApis;
pub use appearance::SettingsAppearance;
pub use changelog::SettingsChangelog;
pub use developer::SettingsDeveloper;
pub use java::SettingsJava;
pub use language::SettingsLanguage;
pub use launcher::SettingsLauncher;
pub use minecraft::SettingsMinecraft;
pub use storage::SettingsStorage;
pub use theme_editor::SettingsThemeEditor;

pub(crate) use launcher::take_terms_review_from_settings;

use crate::{
    Route,
    components::{Button, Icon, IconType, ScrollArea, ScrollAreaCtx},
    i18n::t,
    theme::{colors, rounded, rounded_px, text_size},
    ui::border_all_color,
};

pub(crate) const PAGE_GAP: f32 = 6.;
const ROW_INSET: f32 = 16.;
const ROW_GAP: f32 = 16.;
const ROW_ICON: f32 = 24.;
const MIN_COPY_WIDTH: f32 = 160.;
/// Dropdowns and pickers on settings rows: 28% of the page, between these widths
const CONTROL_MIN_WIDTH: f32 = 160.;
const CONTROL_MAX_WIDTH: f32 = 220.;
const CONTROL_SHARE: f32 = 0.28;
/// WCAG AA for body text
const READABLE_CONTRAST: f32 = 4.5;
/// Disabled rows dim their title and control, never the copy that explains why
const DISABLED_OPACITY: f32 = 0.45;
/// How long a row a search result opened stays outlined
const FOCUS_FLASH: std::time::Duration = std::time::Duration::from_millis(1600);

thread_local! {
    static SETTINGS_SCROLL_CTX: RefCell<Option<ScrollAreaCtx>> = const { RefCell::new(None) };
    static SETTINGS_SCROLL_CONTROLLER: RefCell<Option<ScrollController>> = const { RefCell::new(None) };
    static PENDING_SETTING_FOCUS: RefCell<Option<PendingFocus>> = const { RefCell::new(None) };
}

/// The setting a search result opened, matched by its translated title or description since a
/// search entry's title can be worded differently from its row
#[derive(Clone, PartialEq)]
struct PendingFocus {
    id: &'static str,
    title: &'static str,
    description: &'static str,
    route: Route,
}

impl PendingFocus {
    fn matches(&self, title: &str, description: &str) -> bool {
        self.title == title || (!description.is_empty() && self.description == description)
    }
}

/// Called when a Settings search result is picked, before its page opens
pub(crate) fn set_pending_setting_focus(
    id: &'static str,
    title: &'static str,
    description: &'static str,
    route: Route,
) {
    let pending = PendingFocus {
        id,
        title,
        description,
        route,
    };
    PENDING_SETTING_FOCUS.with(|cell| *cell.borrow_mut() = Some(pending));
}

pub(crate) fn clear_pending_setting_focus() {
    PENDING_SETTING_FOCUS.with(|cell| *cell.borrow_mut() = None);
}

pub(crate) fn retain_pending_setting_focus_for(route: &Route) {
    PENDING_SETTING_FOCUS.with(|cell| {
        if cell
            .borrow()
            .as_ref()
            .is_some_and(|pending| &pending.route != route)
        {
            *cell.borrow_mut() = None;
        }
    });
}

fn clear_failed_setting_focus(route: &Route) {
    PENDING_SETTING_FOCUS.with(|cell| {
        if cell
            .borrow()
            .as_ref()
            .is_some_and(|pending| &pending.route == route)
        {
            *cell.borrow_mut() = None;
        }
    });
}

/// Whether a search result just opened the settings row titled `title`. A match is consumed, so
/// only the first row to ask scrolls and flashes.
fn take_pending_setting_focus(title: &str, description: &str) -> bool {
    PENDING_SETTING_FOCUS.with(|cell| {
        let hit = cell
            .borrow()
            .as_ref()
            .is_some_and(|pending| pending.matches(title, description));
        if hit {
            *cell.borrow_mut() = None;
        }
        hit
    })
}

/// Whether a search result just opened the target registered as `id` (a section or an action
/// rather than a settings row). Consumed like `take_pending_setting_focus`.
fn take_pending_focus_id(id: &str) -> bool {
    PENDING_SETTING_FOCUS.with(|cell| {
        let hit = cell
            .borrow()
            .as_ref()
            .is_some_and(|pending| pending.id == id);
        if hit {
            *cell.borrow_mut() = None;
        }
        hit
    })
}

/// A search target that isn't a settings row, such as Storage's Free up space section or the
/// Java install actions. `id` is the search entry's id. When its result is picked the page
/// scrolls here and outlines it for a moment, as it does for rows.
pub(crate) fn focus_anchor(id: &'static str, child: impl IntoElement) -> Element {
    FocusAnchor {
        id,
        inline: false,
        heading: None,
        child: child.into_element(),
    }
    .into_element()
}

/// `focus_anchor` for a button in a row of actions, sized to the button
pub(crate) fn inline_focus_anchor(id: &'static str, child: impl IntoElement) -> Element {
    FocusAnchor {
        id,
        inline: true,
        heading: None,
        child: child.into_element(),
    }
    .into_element()
}

#[derive(PartialEq)]
struct FocusAnchor {
    id: &'static str,
    inline: bool,
    heading: Option<&'static str>,
    child: Element,
}

impl Component for FocusAnchor {
    fn render(&self) -> impl IntoElement {
        let flash = use_state(|| false);
        let mut control_height = use_state(|| 0f32);
        let id = self.id;
        // Scroll the heading into view, but flash only the control. Paint the ring last
        // so a control with an opaque background cannot cover it.
        let control = rect()
            .width(if self.inline {
                Size::auto()
            } else {
                Size::fill()
            })
            .on_sized(move |event: Event<SizedEventData>| {
                control_height.set_if_modified(event.area.height());
            })
            .child(self.child.clone())
            .maybe_child((*flash.read()).then(|| {
                rect()
                    .position(Position::new_absolute().top(0.).left(0.))
                    .width(Size::percent(100.))
                    // A percentage would resolve against the page and run past the control
                    .height(Size::px(*control_height.read()))
                    .interactive(false)
                    .corner_radius(rounded(12.))
                    .border(border_all_color(2., colors::brand()).alignment(BorderAlignment::Inner))
            }));
        let content = match self.heading {
            Some(title) => appearance_picker::section(title, control).into_element(),
            None => control.into_element(),
        };
        rect()
            .width(if self.inline {
                Size::auto()
            } else {
                Size::fill()
            })
            .on_sized(move |event: Event<SizedEventData>| {
                if take_pending_focus_id(id) {
                    scroll_settings_to(event.area.min_y());
                    flash_for(flash);
                }
            })
            .child(content)
    }
}

fn flash_for(mut flash: State<bool>) {
    flash.set(true);
    spawn(async move {
        tokio::time::sleep(FOCUS_FLASH).await;
        flash.set(false);
    });
}

/// Space kept above a row the settings page scrolls to
const FOCUS_MARGIN: f32 = 12.;

/// Scrolls the settings page so a row whose top edge sits at `row_top` (window coordinates) starts
/// near the top of the page
fn scroll_settings_to(row_top: f32) {
    let Some(ctx) = SETTINGS_SCROLL_CTX.with(|cell| *cell.borrow()) else {
        return;
    };
    let Some(mut controller) = SETTINGS_SCROLL_CONTROLLER.with(|cell| *cell.borrow()) else {
        return;
    };
    let offset = settings_focus_offset(row_top, *ctx.viewport_top.peek(), ctx.corrected_y);
    controller.scroll_to_y(offset);
}

/// The scroll offset that puts a row `FOCUS_MARGIN` below the top of the viewport
fn settings_focus_offset(row_top: f32, viewport_top: f32, scrolled: f32) -> i32 {
    let in_content = row_top - viewport_top - scrolled;
    -((in_content - FOCUS_MARGIN).max(0.).round() as i32)
}

pub(crate) fn provide_settings_scroll(controller: ScrollController) {
    SETTINGS_SCROLL_CONTROLLER.with(|cell| *cell.borrow_mut() = Some(controller));
}

pub(crate) fn provide_settings_scroll_ctx(ctx: ScrollAreaCtx) {
    SETTINGS_SCROLL_CTX.with(|cell| *cell.borrow_mut() = Some(ctx));
}

fn control_width_for(pane_width: f32) -> f32 {
    (CONTROL_SHARE * pane_width).clamp(CONTROL_MIN_WIDTH, CONTROL_MAX_WIDTH)
}

/// Width for a dropdown, picker or field on a settings row, in Launcher and Instance Settings
pub(crate) fn settings_control_width() -> Size {
    Size::px(control_width_for(
        crate::layout::ClusterShell::workspace_pane_size().0,
    ))
}

/// `secondary` moved toward `primary` just far enough to reach 4.5:1 on `surface`
fn readable_on(secondary: Color, primary: Color, surface: Color) -> Color {
    let mut amount = 0.;
    let mut ink = secondary;
    while colors::contrast_ratio(ink, surface) < READABLE_CONTRAST && amount < 1. {
        amount = (amount + 0.05_f32).min(1.);
        ink = colors::interpolate(secondary, primary, amount);
    }
    ink
}

/// Secondary text that stays readable on settings rows and the dialog surface (about #8B929F in
/// Polyfrost Dark). Themes whose secondary ink already passes keep it.
pub(crate) fn readable_secondary() -> Color {
    let secondary = colors::fg_secondary();
    let primary = colors::fg_primary();
    let on_card = readable_on(secondary, primary, colors::card());
    readable_on(on_card, primary, colors::page_elevated())
}

/// The translated name of a package update mode, for the global and per-instance dropdowns
pub(crate) fn update_mode_label(mode: oneclient_common::PackageUpdateMode) -> &'static str {
    use oneclient_common::PackageUpdateMode::{Automatic, Prompt, Skip};
    match mode {
        Prompt => t("oneclient.settings.update_mode.prompt"),
        Automatic => t("oneclient.settings.update_mode.automatic"),
        Skip => t("oneclient.settings.update_mode.skip"),
    }
}

/// The fade over the cut-off row of a settings page or rail that scrolls
pub(crate) const SCROLL_FADE_HEIGHT: f32 = 24.;

/// A settings page's scroll area. It reaches the dialog's right edge so its thumb sits in the
/// right inset, stays visible while the page overflows, and fades out the cut-off row.
///
/// `fullscreen` comes from the caller, which has to read it before any early return.
pub(crate) fn settings_pane(fullscreen: bool) -> ScrollArea {
    let pane = ScrollArea::new().width(Size::fill()).height(Size::fill());
    if colors::active_theme().liquid_glass {
        pane
    } else {
        pane.bottom_fade(if fullscreen {
            colors::page()
        } else {
            colors::page_elevated()
        })
        .bottom_fade_height(SCROLL_FADE_HEIGHT)
    }
}

/// Whether this page has rows with a reset button
#[derive(Clone, Copy)]
struct ResetColumn;

/// Keeps the reset button's column on every row of the page, so a row without one still ends its
/// control on the same line as its neighbours
pub(crate) fn use_reset_column() {
    use_hook(|| provide_context(ResetColumn));
}

pub fn settings_page() -> Rect {
    rect().vertical().width(Size::fill()).spacing(PAGE_GAP)
}

pub fn first_section_header(text: &'static str) -> impl IntoElement {
    section_label(text, 0.)
}

pub fn section_header(text: &'static str) -> impl IntoElement {
    section_label(text, 24. - PAGE_GAP)
}

fn section_label(text: &'static str, top: f32) -> Rect {
    rect()
        .padding(Gaps::new(top, 0., 8. - PAGE_GAP, 0.))
        .child(section_text(text))
}

fn section_text(text: &str) -> Label {
    label()
        .text(text.to_uppercase())
        .font_size(text_size(11.))
        .font_weight(FontWeight::MEDIUM)
        .color(readable_secondary())
}

/// The status card's padding: the icon, two lines of copy and the action come to about 275 px
/// tall. An explicit min-height would stretch the card in Freya, so the padding carries it.
const STATUS_PADDING: f32 = 40.;
const STATUS_MAX_WIDTH: f32 = 520.;

/// The shared card for an empty page or a failed load: an icon, a title, one line of help and
/// the next step (Retry for a failure)
pub(crate) fn status_card(
    icon: IconType,
    tint: Color,
    title: &str,
    hint: &str,
    action: Element,
) -> Rect {
    rect()
        .vertical()
        .width(Size::fill())
        .max_width(Size::px(STATUS_MAX_WIDTH))
        .padding(Gaps::new_all(STATUS_PADDING))
        .cross_align(Alignment::Center)
        .spacing(8.)
        .corner_radius(rounded(12.))
        .background(colors::card())
        .border(border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner))
        .child(
            rect()
                .width(Size::px(48.))
                .height(Size::px(48.))
                .center()
                .corner_radius(rounded(12.))
                .background(tint.with_a(30))
                .child(Icon::new(icon).size(24.).color(tint)),
        )
        .child(rect().height(Size::px(4.)))
        .child(
            label()
                .text(title.to_string())
                .font_size(text_size(16.))
                .font_weight(FontWeight::SEMI_BOLD)
                .text_align(TextAlign::Center)
                .width(Size::fill())
                .color(colors::fg_primary()),
        )
        .child(
            label()
                .text(hint.to_string())
                .font_size(text_size(13.))
                .text_align(TextAlign::Center)
                .width(Size::fill())
                .color(readable_secondary()),
        )
        .child(rect().height(Size::px(8.)))
        .child(action)
}

/// A Retry button for a `status_card` reporting a failed load
pub(crate) fn retry_button(on_retry: EventHandler<()>) -> Element {
    Button::new()
        .secondary()
        .on_press(move |_| on_retry.call(()))
        .child(Icon::new(IconType::RefreshCw01).size(15.))
        .text(t("oneclient.common.retry"))
        .into_element()
}

/// A small confirmation dialog for settings actions that can't be undone. The same dialog as the
/// instance pages' confirmations (`cluster::dialog`), with this action's own button. Pressing
/// outside it or Escape cancels.
pub(crate) fn confirm_dialog(
    title: impl Into<String>,
    body: impl Into<String>,
    confirm: &'static str,
    on_cancel: EventHandler<()>,
    on_confirm: EventHandler<()>,
) -> Element {
    let cancel = on_cancel.clone();
    crate::view::app::cluster::dialog(
        title.into(),
        body.into(),
        None,
        move || on_cancel.call(()),
        [
            Button::new()
                .secondary()
                .on_press(move |_| cancel.call(()))
                .text(t("oneclient.common.cancel"))
                .into_element(),
            Button::new()
                .danger()
                .on_press(move |_| on_confirm.call(()))
                .text(confirm)
                .into_element(),
        ],
    )
}

pub fn settings_row(
    icon: IconType,
    title: &'static str,
    description: impl Into<String>,
    trailing: impl Into<SettingsControl>,
) -> impl IntoElement {
    settings_row_inner(icon, title, description, trailing.into(), RowTone::Normal)
}

pub fn settings_row_disabled(
    icon: IconType,
    title: &'static str,
    description: impl Into<String>,
    trailing: impl IntoElement,
) -> impl IntoElement {
    settings_row_inner(icon, title, description, trailing.into(), RowTone::Disabled)
}

/// For destructive actions, tinted red like the other danger notices
pub fn settings_row_danger(
    icon: IconType,
    title: &'static str,
    description: impl Into<String>,
    trailing: impl IntoElement,
) -> impl IntoElement {
    settings_row_inner(icon, title, description, trailing.into(), RowTone::Danger)
}

#[derive(Clone, Copy, PartialEq)]
enum RowTone {
    Normal,
    Disabled,
    Danger,
}

fn settings_row_inner(
    icon: IconType,
    title: &'static str,
    description: impl Into<String>,
    trailing: SettingsControl,
    tone: RowTone,
) -> impl IntoElement {
    SettingsRow {
        icon,
        title,
        description: description.into(),
        trailing,
        tone,
    }
}

#[derive(PartialEq)]
struct SettingsRow {
    icon: IconType,
    title: &'static str,
    description: String,
    trailing: SettingsControl,
    tone: RowTone,
}

pub(crate) fn settings_row_surface(danger: bool) -> Rect {
    let theme = colors::active_theme();
    let tint = if danger {
        colors::danger().with_a(26)
    } else {
        colors::card()
    };
    let surface = if theme.liquid_glass && !danger {
        crate::theme::glass::content(rect(), colors::component_bg(), rounded_px(12.))
    } else {
        rect().corner_radius(rounded(12.)).background(tint)
    };
    surface
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(ROW_GAP)
        .min_height(Size::px(64.))
        .padding(Gaps::new_symmetric(14., ROW_INSET))
        .maybe(danger, |el| {
            el.border(border_all_color(1., colors::danger().with_a(128)))
        })
}

impl Component for SettingsRow {
    fn render(&self) -> impl IntoElement {
        let mut width = use_state(|| None::<f32>);
        let mut control_width = use_state(|| 0.);
        // Measure the control itself so switches can stay inline when wide pickers
        // and translated status messages need a second line.
        let stacked = width().is_some_and(|width| {
            width - 2. * ROW_INSET - ROW_ICON - 2. * ROW_GAP - control_width() < MIN_COPY_WIDTH
        });
        let reset_column =
            use_hook(|| try_consume_context::<ResetColumn>().is_some()) || self.trailing.resettable;
        // Its own column, so nothing moves when it shows and both layouts measure the same
        let reset = || {
            reset_column.then(|| {
                rect()
                    .width(Size::px(RESET_W))
                    .center()
                    .maybe_child(self.trailing.reset.clone())
            })
        };
        let danger = self.tone == RowTone::Danger;
        let description_ink = readable_secondary();
        // A search result that opened this row scrolls to it and outlines it for a moment
        let flash = use_state(|| false);
        let focus_title = self.title;
        let focus_description = self.description.clone();
        let content_opacity = if self.tone == RowTone::Disabled {
            DISABLED_OPACITY
        } else {
            1.
        };

        settings_row_surface(danger)
            .cross_align(if stacked {
                Alignment::Start
            } else {
                Alignment::Center
            })
            .on_sized(move |event: Event<SizedEventData>| {
                width.set_if_modified(Some(event.area.width()));
                if take_pending_setting_focus(focus_title, &focus_description) {
                    scroll_settings_to(event.area.min_y());
                    flash_for(flash);
                }
            })
            .maybe(*flash.read(), |el| {
                el.border(border_all_color(2., colors::brand()).alignment(BorderAlignment::Inner))
            })
            .child(
                rect().opacity(content_opacity).child(
                    Icon::new(self.icon)
                        .size(ROW_ICON)
                        .maybe(danger, |icon| icon.color(colors::danger())),
                ),
            )
            .child(
                rect()
                    .width(Size::flex(1.))
                    .content(Content::Flex)
                    .maybe(stacked, |el| el.vertical().spacing(8.))
                    .maybe(!stacked, |el| {
                        el.horizontal()
                            .spacing(ROW_GAP)
                            .cross_align(Alignment::Center)
                    })
                    .child(
                        rect()
                            .vertical()
                            .width(if stacked {
                                Size::fill()
                            } else {
                                Size::flex(1.)
                            })
                            .spacing(2.)
                            .child(
                                rect()
                                    .horizontal()
                                    .width(Size::fill())
                                    .opacity(content_opacity)
                                    .cross_align(Alignment::Center)
                                    .spacing(6.)
                                    .child(
                                        label()
                                            .width(Size::fill())
                                            .text(self.title)
                                            .font_size(text_size(16.))
                                            .font_weight(FontWeight::MEDIUM)
                                            .color(colors::fg_primary()),
                                    ),
                            )
                            .child(
                                label()
                                    .text(self.description.clone())
                                    .font_size(text_size(12.))
                                    .color(description_ink),
                            ),
                    )
                    .child(
                        rect()
                            .max_width(Size::fill())
                            .opacity(content_opacity)
                            .on_sized(move |event: Event<SizedEventData>| {
                                control_width.set_if_modified(event.area.width());
                            })
                            .horizontal()
                            .cross_align(Alignment::Center)
                            .spacing(RESET_GAP)
                            // Before the control, so every control ends at the row's edge, and
                            // after it once the control moves under the text
                            .maybe_child((!stacked).then(reset).flatten())
                            .child(self.trailing.control.clone())
                            .maybe_child(stacked.then(reset).flatten()),
                    ),
            )
    }
}

const RESET_W: f32 = 22.;
const RESET_GAP: f32 = 8.;

#[derive(PartialEq)]
pub struct SettingsControl {
    control: Element,
    reset: Option<Element>,
    resettable: bool,
}

impl<T: IntoElement> From<T> for SettingsControl {
    fn from(control: T) -> Self {
        Self {
            control: control.into_element(),
            reset: None,
            resettable: false,
        }
    }
}

impl SettingsControl {
    pub(crate) fn with_reset(control: impl IntoElement, reset: Option<Element>) -> Self {
        Self {
            control: control.into_element(),
            reset,
            resettable: true,
        }
    }
}

pub(crate) fn reset_button(label: &'static str, on_reset: EventHandler<()>) -> Element {
    Button::new()
        .ghost()
        .icon()
        .width(Size::px(22.))
        .height(Size::px(20.))
        .alt(label)
        .tooltip(label)
        .on_press(move |_| on_reset.call(()))
        .child(
            Icon::new(IconType::RefreshCcw02)
                .size(13.)
                .color(colors::fg_secondary()),
        )
        .into_element()
}

/// A reset for a control that keeps its value elsewhere. It shows while `changed`
pub(crate) fn resettable_when(
    control: impl IntoElement,
    changed: bool,
    on_reset: impl Into<EventHandler<()>>,
) -> SettingsControl {
    SettingsControl::with_reset(
        control,
        changed.then(|| reset_button(t("oneclient.settings.reset.to_default"), on_reset.into())),
    )
}

#[derive(PartialEq)]
struct ResetButton<T: Clone + PartialEq + 'static> {
    values: Vec<(State<T>, T)>,
}

impl<T: Clone + PartialEq + 'static> Component for ResetButton<T> {
    fn render(&self) -> impl IntoElement {
        let at_default = self
            .values
            .iter()
            .all(|(value, default)| *value.read() == *default);

        if at_default {
            return rect().into_element();
        }

        let values = self.values.clone();
        reset_button(
            t("oneclient.settings.reset.to_default"),
            (move |()| {
                for (value, default) in &values {
                    let mut value = *value;
                    value.set_if_modified(default.clone());
                }
            })
            .into(),
        )
    }
}

pub fn resettable<T: Clone + PartialEq + 'static>(
    control: impl IntoElement,
    value: State<T>,
    default: T,
) -> SettingsControl {
    resettable_all(control, vec![(value, default)])
}

pub fn resettable_all<T: Clone + PartialEq + 'static>(
    control: impl IntoElement,
    values: Vec<(State<T>, T)>,
) -> SettingsControl {
    SettingsControl::with_reset(control, Some(ResetButton { values }.into_element()))
}
