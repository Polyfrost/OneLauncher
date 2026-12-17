//! Fallback renderer for prompts no dedicated overlay claims
//! Without it an unrendered prompt leaves the core blocked on `ask()` blocking all later prompts

use freya::prelude::*;
use oneclient_events::{Answer, CheckItem, ChoiceInput, ChoiceStyle};
use oneclient_java::JAVA_CHOICE_DOWNLOAD;

use crate::account_prompt::{
    ACCOUNT_CHOICE_NEVER, ACCOUNT_CHOICE_SWITCH, NICK_MARK, nick_paragraph,
};
use crate::components::{Button, OVERLAY_BASE_LEVEL, OverlayPopup, checkbox_controlled};
use crate::hooks::{use_dispatch, use_notifications_snapshot};
use crate::microsoft_java::MICROSOFT_JAVA_CHOICE_INSTALL;
use crate::notifications::PendingPromptView;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::updater::UPDATE_CHOICE_INSTALL;

fn claimed_elsewhere(prompt: &PendingPromptView) -> bool {
    prompt.has_choice(JAVA_CHOICE_DOWNLOAD)
        || prompt.has_choice(UPDATE_CHOICE_INSTALL)
        || prompt.has_choice(MICROSOFT_JAVA_CHOICE_INSTALL)
}

fn ticked(checklist: &[CheckItem], toggled: &[&'static str]) -> Vec<&'static str> {
    checklist
        .iter()
        .filter(|item| item.checked != toggled.contains(&item.id))
        .map(|item| item.id)
        .collect()
}

fn flips_for(toggled: &(u64, Vec<&'static str>), seq: u64) -> Vec<&'static str> {
    match toggled {
        (owner, flips) if *owner == seq => flips.clone(),
        _ => Vec::new(),
    }
}

#[derive(PartialEq)]
pub struct GenericPromptOverlay;

impl Component for GenericPromptOverlay {
    fn render(&self) -> impl IntoElement {
        // Hooks run unconditionally before any early return to keep the hook count stable
        let snapshot = use_notifications_snapshot();
        let dispatch = use_dispatch();
        let mut toggled = use_state(|| (0u64, Vec::<&'static str>::new()));

        let Some(prompt) = snapshot.pending_prompt.clone() else {
            return rect().into_element();
        };

        if claimed_elsewhere(&prompt) {
            return rect().into_element();
        }

        let close = dispatch.clone();
        let seq = prompt.seq;
        let checklist = prompt.checklist.clone();
        let checked = ticked(&checklist, &flips_for(&toggled.read(), seq));
        let stacked = prompt.has_choice(ACCOUNT_CHOICE_SWITCH);
        let mut stack = rect().vertical().width(Size::fill()).spacing(8.);

        let mut secondary = rect()
            .horizontal()
            .content(Content::Wrap {
                wrap_spacing: Some(8.),
            })
            .width(Size::flex(1.))
            .spacing(8.);
        let mut primary = rect().horizontal().spacing(8.);

        let mut dismiss_button = None;
        let mut trailing_button = None;
        if let Some(dismiss) = prompt.dismiss.clone() {
            let cancel = dispatch.clone();
            let button = Button::new()
                .secondary()
                .text(dismiss)
                .on_press(move |_| cancel.dismiss_prompt());
            if stacked {
                dismiss_button = Some(button.width(Size::fill()));
            } else {
                secondary = secondary.child(button);
            }
        }

        for choice in &prompt.choices {
            let dispatch = dispatch.clone();
            let id = choice.id;
            let input = choice.input.clone();
            let checklist = checklist.clone();

            let button = Button::new()
                .alt(choice.label.replace(NICK_MARK, ""))
                .child(nick_paragraph(&choice.label).max_lines(1));
            let trailing = stacked && id == ACCOUNT_CHOICE_NEVER;
            let (button, is_secondary) = match choice.style {
                _ if trailing => (button.ghost(), true),
                ChoiceStyle::Primary => (button.primary(), false),
                ChoiceStyle::Danger => (button.danger(), false),
                ChoiceStyle::Secondary => (button.secondary(), true),
            };

            let button = button.on_press(move |_| {
                let answer = Answer::new(id)
                    .with_checked(ticked(&checklist, &flips_for(&toggled.read(), seq)));
                match &input {
                    // Answered from the dialog callback not the press since no folder is picked yet
                    Some(ChoiceInput::Folder { title }) => {
                        let dispatch = dispatch.clone();
                        let title = title.clone();
                        spawn(async move {
                            if let Some(handle) = rfd::AsyncFileDialog::new()
                                .set_title(title)
                                .pick_folder()
                                .await
                            {
                                dispatch.answer_prompt(answer.with_folder(handle.path()));
                            }
                        });
                    }
                    // No picker here answering with `selection() == None` beats blocking the core
                    Some(ChoiceInput::Selection { hint }) => {
                        tracing::warn!(
                            choice = id,
                            hint,
                            "a prompt asked for a selection with no overlay to collect it"
                        );
                        dispatch.answer_prompt(answer);
                    }
                    None => dispatch.answer_prompt(answer),
                }
            });
            if trailing {
                trailing_button = Some(button.width(Size::fill()));
            } else if stacked {
                stack = stack.child(button.width(Size::fill()));
            } else if is_secondary {
                secondary = secondary.child(button);
            } else {
                primary = primary.child(button);
            }
        }

        let buttons = rect()
            .horizontal()
            .content(Content::Flex)
            .width(Size::fill())
            .spacing(8.)
            .child(secondary)
            .child(primary);
        let buttons = if stacked {
            stack
                .maybe_child(dismiss_button)
                .maybe_child(trailing_button)
        } else {
            buttons
        };

        let boxes = (!checklist.is_empty()).then(|| {
            checklist.iter().fold(
                rect().vertical().width(Size::fill()).spacing(10.),
                |boxes, item| {
                    let id = item.id;
                    let on_toggle: EventHandler<()> = (move |()| {
                        let mut next = flips_for(&toggled.read(), seq);
                        if let Some(at) = next.iter().position(|flipped| *flipped == id) {
                            next.remove(at);
                        } else {
                            next.push(id);
                        }
                        toggled.set((seq, next));
                    })
                    .into();
                    boxes.child(rect().key(id).child(checkbox_controlled(
                        checked.contains(&id),
                        item.label.as_str(),
                        on_toggle,
                    )))
                },
            )
        });

        OverlayPopup::new()
            .overlay_level(OVERLAY_BASE_LEVEL + 3)
            .on_close(move |_| close.dismiss_prompt())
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
                                    .text(prompt.title.clone())
                                    .font_size(text_size(16.))
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .color(colors::fg_primary()),
                            )
                            .child(
                                nick_paragraph(&prompt.question)
                                    .font_size(text_size(12.))
                                    .max_lines(12)
                                    .width(Size::fill())
                                    .color(colors::fg_secondary()),
                            )
                            .maybe_child(boxes)
                            .child(buttons),
                    ),
            )
            .into_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oneclient_events::Choice;

    fn prompt(choices: Vec<Choice>) -> PendingPromptView {
        PendingPromptView {
            seq: 1,
            title: "Title".to_string(),
            question: "Question".to_string(),
            choices,
            checklist: Vec::new(),
            dismiss: Some("Cancel".to_string()),
        }
    }

    #[test]
    fn the_rich_overlays_keep_their_own_prompts() {
        for id in [
            JAVA_CHOICE_DOWNLOAD,
            UPDATE_CHOICE_INSTALL,
            MICROSOFT_JAVA_CHOICE_INSTALL,
        ] {
            assert!(
                claimed_elsewhere(&prompt(vec![Choice::primary(id, "Download")])),
                "{id} has its own overlay"
            );
        }
    }

    #[test]
    fn ticked_boxes_are_the_defaults_with_flips_applied() {
        let item = |id, checked| CheckItem {
            id,
            label: id.to_string(),
            checked,
        };
        let checklist = [
            item("config", true),
            item("worlds", false),
            item("shots", false),
        ];

        assert_eq!(ticked(&checklist, &[]), vec!["config"]);
        assert_eq!(ticked(&checklist, &["config", "worlds"]), vec!["worlds"]);
    }

    #[test]
    fn flips_from_a_replaced_prompt_are_dropped() {
        let toggled = (1, vec!["worlds"]);

        assert_eq!(flips_for(&toggled, 1), vec!["worlds"]);
        assert!(flips_for(&toggled, 2).is_empty());
    }

    #[test]
    fn every_other_prompt_falls_through_to_the_generic_overlay() {
        for choices in [
            vec![Choice::new("launch", "Launch anyway")],
            vec![Choice::primary("verify", "Verify and repair")],
            vec![Choice::danger("delete", "Delete")],
            Vec::new(),
        ] {
            assert!(
                !claimed_elsewhere(&prompt(choices)),
                "an unclaimed prompt must render somewhere"
            );
        }
    }
}
