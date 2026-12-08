use freya::prelude::*;

use crate::components::{Dropdown, TextInput, validate_memory};
use crate::i18n::t;
use crate::theme::{colors, text_size};
use crate::utils::{format_memory_gb, memory_presets_mb};

/// Presets picker with an input for memory allocation
pub fn memory_field(
    mut memory: State<String>,
    unset_label: &str,
    placeholder: u32,
) -> impl IntoElement {
    let presets = memory_presets_mb();
    let selected = match memory.read().trim() {
        "" => unset_label.to_string(),
        value => value
            .parse::<u32>()
            .ok()
            .filter(|mb| presets.contains(mb))
            .map(format_memory_gb)
            .unwrap_or_else(|| t("oneclient.components.memory_field.custom").to_string()),
    };

    let mut options: Vec<String> = vec![unset_label.to_string()];
    options.extend(presets.iter().copied().map(format_memory_gb));

    rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(8.)
        .child(
            Dropdown::new(selected, options)
                .width(Size::px(100.))
                .height(Size::px(34.))
                .on_select(move |idx: usize| {
                    if idx == 0 {
                        memory.set(String::new());
                    } else if let Some(mb) = presets.get(idx - 1).copied() {
                        memory.set(mb.to_string());
                    }
                }),
        )
        .child(
            TextInput::new(memory)
                .width(Size::px(90.))
                .height(Size::px(34.))
                .placeholder(placeholder.to_string())
                .on_validate(validate_memory)
                .trailing(
                    label()
                        .text("MB")
                        .font_size(text_size(12.))
                        .color(colors::fg_secondary()),
                ),
        )
}

#[cfg(test)]
mod tests {
    use freya_testing::prelude::*;

    use super::*;

    #[test]
    fn the_memory_input_and_dropdown_share_one_height() {
        let test = launch_test(|| {
            memory_field(use_state(|| String::new()), "Default", 2048).into_element()
        });
        for _ in 0..5 {
            test.sync_and_update();
        }

        let height_of = |fill| {
            test.find(|node, element| {
                Rect::try_downcast(element)
                    .filter(|rect| rect.style.background == Fill::Color(fill))
                    .map(|_| node.layout().area.height())
            })
            .unwrap()
        };
        let dropdown = height_of(colors::ghost_overlay());
        let input = height_of(colors::component_bg());
        assert!(
            (dropdown - input).abs() <= 1.,
            "dropdown {dropdown}px and input {input}px must line up"
        );
    }
}
