use super::*;

use crate::components::ScrollArea;
use crate::i18n::t;
use crate::theme::{colors, text_size};
use crate::ui::border_all_color;
use crate::utils::capitalize;

pub(super) const CATEGORY_SCROLLBAR_GUTTER: f32 = 14.;

// Match the query even when a restored category is no longer offered by the provider.
fn all_selected(selected: &[String], offered: &[String]) -> bool {
    known_categories(selected, offered).is_empty()
}

fn toggle_category(mut selected: State<Vec<String>>, category: &str) -> EventHandler<()> {
    let category = category.to_owned();
    EventHandler::new(move |()| {
        let mut current = selected.write();
        if let Some(index) = current.iter().position(|name| name == &category) {
            current.remove(index);
        } else {
            current.push(category.clone());
        }
    })
}

#[derive(PartialEq)]
pub(super) struct CategorySidebar {
    pub(super) categories: Vec<String>,
    pub(super) selected: State<Vec<String>>,
    pub(super) fade_surface: Color,
}

impl Component for CategorySidebar {
    fn render(&self) -> impl IntoElement {
        // Bottom inset lets the last category scroll clear of the window edge the list now runs to
        let list = rect()
            .vertical()
            .width(Size::fill())
            .spacing(1.)
            .padding(Gaps::new(0., 0., SCROLL_END_INSET, 0.))
            .children(category_rows(self.selected, &self.categories, 32.));

        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::flex(1.0))
            .spacing(12.)
            .child(category_heading())
            .child(
                ScrollArea::new()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    // Reserve the thumb's track even when the list fits.
                    .padding(Gaps::new(0., CATEGORY_SCROLLBAR_GUTTER, 0., 0.))
                    .bottom_fade(self.fade_surface)
                    .children([list.into_element()]),
            )
    }
}

pub(super) fn category_heading() -> Rect {
    // As tall as the toolbar, so the heading sits on the search's centre line
    rect()
        .width(Size::fill())
        .height(Size::px(CONTROL_H))
        .padding(Gaps::new(0., 0., 0., 10.))
        .main_align(Alignment::Center)
        .child(
            label()
                .text(t("oneclient.browser.index.categories"))
                .font_size(text_size(11.))
                .font_weight(FontWeight::SEMI_BOLD)
                .color(ClusterShell::workspace_rail_ink()),
        )
}

pub(super) fn category_rows(
    mut selected: State<Vec<String>>,
    categories: &[String],
    row_height: f32,
) -> impl Iterator<Item = Element> {
    let none_selected = all_selected(&selected.read(), categories);

    let all = RailCategory {
        name: t("oneclient.clusters.page.filter.all").to_string(),
        selected: none_selected,
        check: false,
        height: row_height,
        on_press: (move |()| selected.set(Vec::new())).into(),
        key: DiffKey::None,
    }
    .key("all")
    .into_element();
    let rows = categories.iter().map(move |category| {
        let is_selected = selected.read().contains(category);
        RailCategory {
            name: capitalize(category),
            selected: is_selected,
            check: true,
            height: row_height,
            on_press: toggle_category(selected, category),
            key: DiffKey::None,
        }
        .key(category.clone())
        .into_element()
    });

    std::iter::once(all).chain(rows)
}

#[derive(PartialEq)]
struct RailCategory {
    name: String,
    selected: bool,
    /// Categories combine, so each picked one shows a check; "All" doesn't need one
    check: bool,
    height: f32,
    on_press: EventHandler<()>,
    key: DiffKey,
}

impl KeyExt for RailCategory {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for RailCategory {
    fn render(&self) -> impl IntoElement {
        let mut hover = use_state(|| false);
        let id = use_a11y();
        let focus = use_focus(id);
        let keyboard = focus() == Focus::Keyboard;
        let selected = self.selected;
        let ink = if selected || hover() || keyboard {
            colors::fg_primary()
        } else {
            ClusterShell::workspace_rail_ink()
        };
        let on_press = self.on_press.clone();

        rect()
            .horizontal()
            .content(Content::Flex)
            .width(Size::fill())
            .height(Size::px(self.height))
            .padding(Gaps::new_symmetric(0., 10.))
            .spacing(10.)
            .cross_align(Alignment::Center)
            .corner_radius(crate::theme::rounded(8.))
            .background(if selected {
                colors::brand().with_a(if colors::is_light() { 34 } else { 67 })
            } else if hover() {
                colors::ghost_overlay_hover()
            } else {
                Color::TRANSPARENT
            })
            .maybe(keyboard, |el| {
                el.border(border_all_color(1., colors::fg_primary()))
            })
            .a11y_id(id)
            .a11y_role(AccessibilityRole::Button)
            .a11y_focusable(true)
            .a11y_alt(self.name.clone())
            .a11y_builder(move |node| node.set_selected(selected))
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hover.set_if_modified(true))
            .on_pointer_leave(move |_| hover.set_if_modified(false))
            .on_press(move |_| on_press.call(()))
            .child(
                label()
                    .text(self.name.clone())
                    .width(Size::flex(1.))
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .font_size(text_size(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .color(ink),
            )
            .maybe_child(
                (selected && self.check).then(|| Icon::new(IconType::Check).size(14.).color(ink)),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use freya_testing::TestingRunner;

    use super::*;

    #[test]
    fn all_matches_the_effective_filter_after_categories_load() {
        let saved = vec!["removed".to_string()];
        assert!(!all_selected(&saved, &[]));
        assert!(all_selected(&saved, &["adventure".to_string()]));
        assert!(!all_selected(&saved, &saved));
        assert!(all_selected(&[], &saved));
    }

    #[test]
    fn category_rows_keep_the_same_gutter_with_and_without_overflow() {
        for count in [1, 30] {
            let (mut test, ()) = TestingRunner::new(
                move || {
                    rect()
                        .vertical()
                        .width(Size::px(CATEGORY_SIDEBAR_W))
                        .height(Size::fill())
                        .child(CategorySidebar {
                            categories: (0..count).map(|i| format!("Category {i}")).collect(),
                            selected: use_state(Vec::new),
                            fade_surface: colors::card(),
                        })
                },
                (800., 180.).into(),
                |_| (),
                1.,
            );
            test.poll_n(Duration::ZERO, 5);

            let row = test
                .find(|node, element| {
                    (element.accessibility().builder.role() == AccessibilityRole::Button)
                        .then(|| node.layout().area)
                })
                .unwrap();
            assert_eq!(row.min_x(), 0.);
            assert_eq!(row.max_x(), CATEGORY_SIDEBAR_W - CATEGORY_SCROLLBAR_GUTTER);
        }
    }
}
