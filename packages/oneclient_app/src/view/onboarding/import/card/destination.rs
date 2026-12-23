use freya::prelude::*;
use oneclient_core::ExternalInstance;

use super::{ImportKey, ImportPlan, SourceId, Toast, bottom_reserve, count_text, keyboard_ring};
use crate::components::{Icon, IconType};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all_color, window_logical_size};

/// "New instance ▾" or "Into OneClient 1.8.9 ▾", and its menu. Every
/// picked card has one, so the choice is never a dead label
#[derive(PartialEq)]
pub(super) struct Destination {
    pub(super) instance: ExternalInstance,
    pub(super) source: SourceId,
    pub(super) key: ImportKey,
    pub(super) main: Option<i64>,
    pub(super) target: Option<(i64, String)>,
    pub(super) claimed_by: Option<String>,
    pub(super) plan: State<ImportPlan>,
    pub(super) menu: State<Option<ImportKey>>,
    pub(super) toast: State<Option<Toast>>,
    pub(super) names: std::sync::Arc<[(ImportKey, String)]>,
}

impl Component for Destination {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let mut trigger_area = use_state(|| None::<Area>);
        let mut list_area = use_state(|| None::<Area>);
        let trigger_id = use_a11y();
        let trigger_focus = use_focus(trigger_id);
        let option_ids = [use_a11y(), use_a11y()];
        // Opened from the keyboard: focus goes into the menu
        let mut by_keyboard = use_state(|| false);
        let mut menu = self.menu;
        let open = menu.read().as_deref() == Some(self.key.as_str());
        if !open && list_area.peek().is_some() {
            list_area.set(None);
        }
        let current = match (&self.target, self.main) {
            (Some((_, version)), Some(_)) => {
                tf("oneclient.onboarding.import.card.into", &[version])
            }
            _ => t("oneclient.onboarding.import.card.new_instance").to_string(),
        };
        let key = self.key.clone();
        let sized_key = self.key.clone();
        let mut close_key = self.menu;
        let (_, _, main_possible) = self.main_option();

        // Below the card when it fits above the tally and Back/Next, else
        // above it; never past the window's sides
        let (offset_x, offset_y) = match (*trigger_area.peek(), *list_area.read()) {
            (Some(trigger), Some(list)) => {
                let window = window_logical_size();
                let below = window.height - bottom_reserve() - trigger.max_y();
                let above = trigger.min_y() - 8.;
                let up =
                    list.height() + 4. > below && (list.height() + 4. <= above || above > below);
                let y = if up {
                    -(trigger.height() + list.height() + 8.)
                } else {
                    0.
                };
                let x = (window.width - 12. - (trigger.min_x() + list.width())).min(0.);
                (x, y)
            }
            _ => (0., 0.),
        };

        let trigger = rect()
            .horizontal()
            .height(Size::px(28.))
            .max_width(Size::fill())
            .cross_align(Alignment::Center)
            .spacing(4.)
            .padding(Gaps::new_symmetric(0., 8.))
            .corner_radius(rounded(7.))
            .background(if *hovering.read() || open {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .border(keyboard_ring(trigger_focus()))
            .a11y_id(trigger_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_sized(move |e: Event<SizedEventData>| {
                // The card scrolled while its menu was open: the menu
                // closes rather than float away from it
                let moved = trigger_area
                    .peek()
                    .is_some_and(|was: Area| (was.min_y() - e.area.min_y()).abs() > 0.5);
                trigger_area.set_if_modified(Some(e.area));
                if moved && menu.peek().as_deref() == Some(sized_key.as_str()) {
                    menu.set(None);
                }
            })
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |e: Event<PressEventData>| {
                e.stop_propagation();
                let now = menu.peek().as_deref() == Some(key.as_str());
                by_keyboard.set(matches!(&*e, PressEventData::Keyboard(_)));
                menu.set(if now { None } else { Some(key.clone()) });
            })
            .child(
                label()
                    .text(current)
                    .font_size(text_size(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .color(colors::fg_primary()),
            )
            .child(
                Icon::new(IconType::ChevronDown)
                    .size(14.)
                    .color(colors::fg_secondary_readable()),
            );

        rect()
            .width(Size::fill())
            .on_global_key_down(move |e: Event<KeyboardEventData>| {
                if !open {
                    return;
                }
                match &e.key {
                    Key::Named(NamedKey::Escape) => {
                        close_key.set(None);
                        trigger_id.request_focus();
                    }
                    // Up and down move between the two choices; one that
                    // can't be picked is skipped
                    Key::Named(NamedKey::ArrowDown | NamedKey::ArrowUp) => {
                        let at = option_ids.iter().position(|id| id.is_focused());
                        let next = match at {
                            Some(0) if main_possible => 1,
                            Some(_) => 0,
                            None => 0,
                        };
                        option_ids[next].request_focus();
                    }
                    _ => {}
                }
            })
            .child(trigger)
            .maybe_child(open.then(|| {
                self.menu_list(
                    offset_x,
                    offset_y,
                    list_area,
                    trigger_id,
                    option_ids,
                    *by_keyboard.read(),
                )
            }))
    }
}

impl Destination {
    /// The second option's words: what using it as a main version does, or
    /// why it can't be one
    fn main_option(&self) -> (String, String, bool) {
        let Some((_, version)) = self.target.clone() else {
            let reason = if self.instance.hints.not_installed {
                t("oneclient.onboarding.import.card.main_not_installed").to_string()
            } else {
                tf(
                    "oneclient.onboarding.import.card.main_none",
                    &[&self.instance.mc_version],
                )
            };
            return (
                t("oneclient.onboarding.import.card.use_as_any").to_string(),
                reason,
                false,
            );
        };
        let mut notes: Vec<String> = Vec::new();
        match &self.claimed_by {
            Some(other) => {
                notes.push(tf(
                    "oneclient.onboarding.import.card.main_note",
                    &[&version],
                ));
                notes.push(tf("oneclient.onboarding.import.card.main_taken", &[other]));
            }
            None => notes.push(tf(
                "oneclient.onboarding.import.card.main_note",
                &[&version],
            )),
        }
        let mods = self.instance.hints.mods;
        if mods > 0 {
            notes.push(count_text(
                mods,
                "oneclient.onboarding.import.card.main_mods.one",
                "oneclient.onboarding.import.card.main_mods.other",
            ));
        }
        if self.instance.mc_version != version {
            notes.push(tf(
                "oneclient.onboarding.import.card.main_newer",
                &[&version],
            ));
        }
        (
            tf("oneclient.onboarding.import.card.use_as", &[&version]),
            notes.join(" "),
            true,
        )
    }

    fn menu_list(
        &self,
        offset_x: f32,
        offset_y: f32,
        mut list_area: State<Option<Area>>,
        trigger_id: AccessibilityId,
        option_ids: [AccessibilityId; 2],
        by_keyboard: bool,
    ) -> Element {
        let target = self.target.as_ref().map(|(id, _)| *id);
        let (main_label, main_note, main_possible) = self.main_option();
        let is_main = self.main.is_some() && self.main == target;

        let choose = |main: Option<i64>| {
            let mut plan = self.plan;
            let mut menu = self.menu;
            let mut toast = self.toast;
            let source = self.source.clone();
            let key = self.key.clone();
            let names = self.names.clone();
            move |e: Event<PressEventData>| {
                e.stop_propagation();
                let undo = plan.write().set_main(&source, &key, main);
                if let Some(undo) = undo
                    && let Some((_, name)) = names.iter().find(|(k, _)| *k == undo.other)
                {
                    toast.set(Some(Toast {
                        text: tf("oneclient.onboarding.import.card.now_separate", &[name]),
                        undo,
                    }));
                }
                menu.set(None);
                trigger_id.request_focus();
            }
        };
        let mut close = self.menu;

        rect()
            .width(Size::px(0.))
            .height(Size::px(0.))
            .child(
                rect()
                    .layer(Layer::Overlay)
                    .position(Position::new_global().top(0.).left(0.))
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .on_press(move |e: Event<PressEventData>| {
                        e.stop_propagation();
                        close.set(None);
                    }),
            )
            .child(
                // The offset goes on a plain layer around the panel, as the
                // shared dropdown does, so the panel moves as one piece
                rect()
                    .layer(Layer::Overlay)
                    .width(Size::px(310.))
                    .margin(Gaps::new(4., 0., 0., 0.))
                    .offset_x(offset_x)
                    .offset_y(offset_y)
                    .content(Content::Fit)
                    .on_sized(move |e: Event<SizedEventData>| {
                        list_area.set_if_modified(Some(e.area));
                    })
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .padding(Gaps::new_all(4.))
                            .corner_radius(rounded(10.))
                            .border(border_all_color(1., colors::component_border_hover()))
                            .background(colors::page_elevated())
                            .shadow(Shadow::from((
                                0.,
                                6.,
                                18.,
                                0.,
                                Color::from_argb(70, 0, 0, 0),
                            )))
                            .spacing(2.)
                            .child(MenuOption {
                                text: t("oneclient.onboarding.import.card.new_instance")
                                    .to_string(),
                                note: Some(
                                    if self.instance.hints.mods > 0 {
                                        t("oneclient.onboarding.import.card.new_note")
                                    } else {
                                        t("oneclient.onboarding.import.card.new_note_plain")
                                    }
                                    .to_string(),
                                ),
                                on: self.main.is_none(),
                                disabled: false,
                                a11y_id: option_ids[0],
                                auto_focus: by_keyboard && !is_main,
                                on_press: EventHandler::new(choose(None)),
                            })
                            .child(MenuOption {
                                text: main_label,
                                note: Some(main_note),
                                on: is_main,
                                disabled: !main_possible,
                                a11y_id: option_ids[1],
                                auto_focus: by_keyboard && is_main,
                                on_press: EventHandler::new(choose(target)),
                            }),
                    ),
            )
            .into_element()
    }
}

#[derive(PartialEq)]
struct MenuOption {
    text: String,
    note: Option<String>,
    on: bool,
    /// Shown with its reason, not pickable
    disabled: bool,
    a11y_id: AccessibilityId,
    /// Takes focus as the menu opens (from the keyboard)
    auto_focus: bool,
    on_press: EventHandler<Event<PressEventData>>,
}

impl Component for MenuOption {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let focus = use_focus(self.a11y_id);
        let on_press = self.on_press.clone();
        let disabled = self.disabled;
        let lit = (*hovering.read() || focus().is_focused()) && !disabled;
        let mut option = rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .spacing(8.)
            .padding(Gaps::new(8., 10., 8., 10.))
            .corner_radius(rounded(7.))
            .background(if lit {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .border(keyboard_ring(focus()).filter(|_| !disabled))
            .a11y_id(self.a11y_id)
            .a11y_focusable(!disabled)
            .a11y_auto_focus(self.auto_focus && !disabled)
            .a11y_role(AccessibilityRole::MenuItem);
        option = if disabled {
            option
                .cursor(CursorIcon::NotAllowed)
                .on_press(|e: Event<PressEventData>| e.stop_propagation())
        } else {
            option
                .cursor(CursorIcon::Pointer)
                .on_pointer_enter(move |_| hovering.set(true))
                .on_pointer_leave(move |_| hovering.set(false))
                .on_press(move |e| on_press.call(e))
        };
        option
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.))
                    .spacing(3.)
                    .child(
                        label()
                            .text(self.text.clone())
                            .font_size(text_size(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(if disabled {
                                colors::fg_primary_disabled()
                            } else {
                                colors::fg_primary()
                            }),
                    )
                    .maybe_child(self.note.clone().map(|note| {
                        label()
                            .text(note)
                            .font_size(text_size(11.5))
                            .width(Size::fill())
                            .color(colors::fg_secondary_readable())
                            .into_element()
                    })),
            )
            .child(rect().width(Size::px(16.)).child(if self.on {
                Icon::new(IconType::Check)
                    .size(15.)
                    .color(colors::brand_text())
                    .into_element()
            } else {
                rect().into_element()
            }))
    }
}
