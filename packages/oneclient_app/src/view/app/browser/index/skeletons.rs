use super::*;

use freya::animation::{AnimNum, Ease, Function, OnCreation, OnFinish, use_animation};

use crate::theme::{colors, rounded};
use crate::ui::border_all_color;

fn skeleton_block(width: Size, height: f32) -> impl IntoElement {
    rect()
        .width(width)
        .height(Size::px(height))
        .corner_radius(rounded(6.))
        .background(colors::with_alpha(colors::fg_primary(), 30))
        .into_element()
}

fn use_skeleton_pulse() -> f32 {
    let pulse = use_animation(|conf| {
        conf.on_creation(OnCreation::Run);
        conf.on_finish(OnFinish::reverse());
        AnimNum::new(0.4, 0.9)
            .time(800)
            .ease(Ease::InOut)
            .function(Function::Sine)
    });
    pulse.read().value()
}

#[derive(PartialEq)]
struct SkeletonCard;

impl Component for SkeletonCard {
    fn render(&self) -> impl IntoElement {
        let pulse = use_skeleton_pulse();
        rect()
            .vertical()
            .width(Size::flex(1.0))
            .height(Size::px(CARD_H))
            .content(Content::Flex)
            .corner_radius(rounded(8.))
            .background(colors::component_bg())
            .border(border_all_color(1., colors::component_border()))
            .overflow(Overflow::Clip)
            .opacity(pulse)
            .padding(Gaps::new_all(CARD_PAD))
            .spacing(10.)
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .cross_align(Alignment::Center)
                    .content(Content::Flex)
                    .spacing(12.)
                    .child(skeleton_block(Size::px(CARD_ICON), CARD_ICON))
                    .child(
                        rect()
                            .vertical()
                            .width(Size::flex(1.0))
                            .spacing(6.)
                            .child(skeleton_block(Size::percent(65.), 14.))
                            .child(skeleton_block(Size::percent(45.), 10.)),
                    ),
            )
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .spacing(6.)
                    .child(skeleton_block(Size::fill(), 10.))
                    .child(skeleton_block(Size::percent(90.), 10.)),
            )
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .main_align(Alignment::SpaceBetween)
                    .cross_align(Alignment::Center)
                    .child(skeleton_block(Size::px(48.), 10.))
                    .child(skeleton_block(Size::px(76.), 28.)),
            )
    }
}

#[derive(PartialEq)]
pub(super) struct SkeletonListRow;

impl Component for SkeletonListRow {
    fn render(&self) -> impl IntoElement {
        let pulse = use_skeleton_pulse();
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(LIST_ROW_H))
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_all(10.))
            .corner_radius(rounded(8.))
            .background(colors::component_bg())
            .border(border_all_color(1., colors::component_border()))
            .opacity(pulse)
            .child(skeleton_block(Size::px(48.), 48.))
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(6.)
                    .child(skeleton_block(Size::percent(45.), 14.))
                    .child(skeleton_block(Size::percent(80.), 10.)),
            )
    }
}

pub(super) fn skeleton_grid_row(cols: usize) -> impl IntoElement {
    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(CARD_H))
        .spacing(GRID_SPACING)
        .content(Content::Flex)
        .children((0..cols).map(|_| SkeletonCard.into_element()))
        .into_element()
}

/// A placeholder result inside the instance pop-up, the size and surface of its rows
#[derive(PartialEq)]
pub(super) struct InstanceSkeletonRow;

impl Component for InstanceSkeletonRow {
    fn render(&self) -> impl IntoElement {
        let pulse = use_skeleton_pulse();
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(crate::components::CARD_H))
            .cross_align(Alignment::Center)
            .content(Content::Flex)
            .spacing(12.)
            .padding(Gaps::new_all(12.))
            .corner_radius(rounded(crate::components::ROW_RADIUS))
            .background(colors::card())
            .border(
                border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner),
            )
            .opacity(pulse)
            .child(skeleton_block(
                Size::px(crate::components::ROW_ICON),
                crate::components::ROW_ICON,
            ))
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(8.)
                    .child(skeleton_block(Size::percent(30.), 12.))
                    .child(skeleton_block(Size::percent(60.), 10.)),
            )
            .child(skeleton_block(Size::px(64.), 28.))
    }
}
