use freya::prelude::*;
use oneclient_common::domain::GameLoader;
use oneclient_common::parse_mc_version;

use super::shell::RAIL_WIDTH;
use crate::components::DynamicArt;
use crate::theme::{colors, text_size};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RowState {
    Done,
    Current,
    Pending,
}

pub struct Rail {
    pub title: String,
    pub subtitle: String,
    pub card: Element,
    pub tags: Vec<String>,
}

pub fn version_art(version: Option<&str>, loader: Option<GameLoader>) -> DynamicArt {
    match version.and_then(parse_mc_version) {
        Some(parsed) => DynamicArt::for_version(parsed.major, parsed.key(), loader),
        None => DynamicArt::fallback(),
    }
}

pub fn steps_card(rows: Vec<(&'static str, String, RowState)>) -> Element {
    rows_list(
        rows.into_iter()
            .map(|(name, value, state)| {
                let name_color = match state {
                    RowState::Current => colors::fg_primary(),
                    RowState::Done | RowState::Pending => colors::fg_secondary(),
                };
                row(name, &value, name_color)
            })
            .collect(),
    )
}

pub fn facts_card(rows: Vec<(&'static str, String)>) -> Element {
    rows_list(
        rows.into_iter()
            .map(|(name, value)| row(name, &value, colors::fg_secondary()))
            .collect(),
    )
}

fn rows_list(rows: Vec<Element>) -> Element {
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(10.)
        .children(rows)
        .into_element()
}

fn row(name: &'static str, value: &str, name_color: Color) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(12.)
        .child(
            label()
                .text(name)
                .width(Size::px(76.))
                .font_size(text_size(13.))
                .max_lines(1)
                .color(name_color),
        )
        .child(
            label()
                .text(value.to_string())
                .width(Size::flex(1.0))
                .font_size(text_size(13.))
                .font_weight(FontWeight::MEDIUM)
                .max_lines(1)
                .text_align(TextAlign::Right)
                .color(colors::fg_primary()),
        )
        .into_element()
}

pub fn rail(parts: Rail) -> Element {
    let Rail {
        title,
        subtitle,
        card,
        tags,
    } = parts;

    rect()
        .vertical()
        .width(Size::px(RAIL_WIDTH))
        .height(Size::fill())
        .overflow(Overflow::Clip)
        .padding(Gaps::new_all(16.))
        .spacing(16.)
        .background(colors::component_bg())
        .border(
            Border::new()
                .fill(colors::component_border())
                .width(BorderWidth {
                    top: 0.,
                    right: 1.,
                    bottom: 0.,
                    left: 0.,
                }),
        )
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(4.)
                .child(
                    label()
                        .text(title)
                        .font_size(text_size(16.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .max_lines(2)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(subtitle)
                        .font_size(text_size(12.))
                        .line_height(1.35)
                        .max_lines(3)
                        .color(colors::fg_secondary()),
                ),
        )
        .child(card)
        .maybe_child((!tags.is_empty()).then(|| {
            label()
                .text(tags.join(", "))
                .font_size(text_size(12.))
                .max_lines(3)
                .color(colors::fg_secondary())
                .into_element()
        }))
        .into_element()
}
