use freya::prelude::*;

use crate::components::{Button, Icon, IconType, OverlayPopup};
use crate::hooks::use_search_target;
use crate::i18n::t;
use crate::keyboard_shortcuts::app_shortcut;
use crate::platform::type_line_break;
use crate::theme::{colors, glass, rounded, text_size};
use crate::ui::clamp_to_window;

const GAP_VERT: f32 = 8.0;
const GAP_HORI: f32 = 12.0;

const EXPANDED_WIDTH: f32 = 440.;
const EXPANDED_HEIGHT: f32 = 180.;

fn text_input(value: impl Into<WritableSetter<String>>) -> Input {
    Input::new(value)
        .padding(Gaps::new_symmetric(GAP_VERT, GAP_HORI))
        .corner_radius(rounded(8.))
        .background(colors::component_bg())
        .focus_background(colors::component_bg_pressed())
        .border_fill(colors::component_border())
        .focus_border_fill(colors::component_border_pressed())
        .color(colors::fg_primary())
        .placeholder_color(colors::fg_secondary())
}

/// Freya draws the caret over the start of the placeholder, so without a leading space it covers
/// part of the first letter
fn clear_of_caret(placeholder: &str) -> String {
    if placeholder.is_empty() {
        String::new()
    } else {
        format!(" {placeholder}")
    }
}

pub fn validate_number(validator: InputValidator) {
    let text = validator.text();

    let valid = text.is_empty() || text.parse::<u32>().is_ok();

    validator.set_valid(valid);
}

/// Validates the input if user has entered more MB of memory than his machine has
pub fn validate_memory(validator: InputValidator) {
    let text = validator.text();

    let valid = text.is_empty()
        || text
            .parse::<u32>()
            .is_ok_and(|mb| mb <= crate::utils::total_ram_mb());

    validator.set_valid(valid);
}

#[derive(Clone, PartialEq)]
pub struct TextInput {
    input: Input,
    value: Writable<String>,
    on_submit: Option<EventHandler<String>>,
    multiline: bool,
    expandable: bool,
    enabled: bool,
    search: bool,
    pre_key_down: Option<Callback<Event<KeyboardEventData>, bool>>,
    clearable: bool,
    a11y_id: Option<AccessibilityId>,
    max_grow: Option<f32>,
    placeholder: String,
    padding: Gaps,
    layout: LayoutData,
    style: StyleState,
    text_style: TextStyleData,
    elements: Vec<Element>,
    key: DiffKey,
}

#[allow(dead_code)]
impl TextInput {
    pub fn new(value: impl Into<Writable<String>>) -> Self {
        let value = value.into();
        Self {
            input: text_input(value.clone()),
            value,
            on_submit: None,
            multiline: false,
            expandable: false,
            enabled: true,
            search: false,
            pre_key_down: None,
            clearable: false,
            a11y_id: None,
            max_grow: None,
            placeholder: String::new(),
            padding: Gaps::new_symmetric(GAP_VERT, GAP_HORI),
            layout: LayoutData::default(),
            style: StyleState::default(),
            text_style: TextStyleData::default(),
            elements: Vec::new(),
            key: DiffKey::None,
        }
        .font_size(text_size(14.))
    }

    pub fn enabled(mut self, enabled: impl Into<bool>) -> Self {
        self.enabled = enabled.into();
        self.input = self.input.enabled(self.enabled);
        self
    }

    /// Lets Ctrl/Cmd+F and Ctrl/Cmd+L focus this field while it is on screen.
    pub fn search(mut self) -> Self {
        self.search = true;
        self
    }

    pub fn placeholder(mut self, placeholder: impl Into<std::borrow::Cow<'static, str>>) -> Self {
        let placeholder = placeholder.into();
        self.placeholder = placeholder.to_string();
        self.input = self.input.placeholder(clear_of_caret(&placeholder));
        self
    }

    pub fn on_validate(mut self, on_validate: impl Into<EventHandler<InputValidator>>) -> Self {
        self.input = self.input.on_validate(on_validate);
        self
    }

    pub fn on_submit(mut self, on_submit: impl Into<EventHandler<String>>) -> Self {
        let on_submit = on_submit.into();
        self.input = self.input.on_submit(on_submit.clone());
        self.on_submit = Some(on_submit);
        self
    }

    pub fn compact(mut self) -> Self {
        self.padding = Gaps::new_symmetric(GAP_VERT / 2., GAP_HORI / 1.5);
        self.input = self.input.padding(self.padding);
        self.font_size(text_size(12.))
    }

    pub fn bare(mut self) -> Self {
        self.padding = Gaps::new_symmetric(0., 4.);
        self.input = self
            .input
            .padding(self.padding)
            .background(Color::TRANSPARENT)
            .focus_background(Color::TRANSPARENT)
            .border_fill(Color::TRANSPARENT)
            .focus_border_fill(Color::TRANSPARENT);
        self
    }

    pub fn multiline(mut self, multiline: bool) -> Self {
        self.input = self.input.multiline(multiline);
        self.multiline = multiline;
        self
    }

    pub fn auto_grow(mut self, max_height: f32) -> Self {
        self.max_grow = Some(max_height);
        self.multiline(true)
    }

    pub fn expandable(mut self, expandable: bool) -> Self {
        self.expandable = expandable;
        self
    }

    pub fn clearable(mut self) -> Self {
        self.clearable = true;
        self
    }

    pub fn mode(mut self, mode: InputMode) -> Self {
        self.input = self.input.mode(mode);
        self
    }

    pub fn auto_focus(mut self, auto_focus: impl Into<bool>) -> Self {
        self.input = self.input.auto_focus(auto_focus);
        self
    }

    pub fn a11y_id(mut self, a11y_id: impl Into<AccessibilityId>) -> Self {
        let a11y_id = a11y_id.into();
        self.a11y_id = Some(a11y_id);
        self.input = self.input.a11y_id(a11y_id);
        self
    }

    pub fn leading(mut self, leading: impl Into<Element>) -> Self {
        self.input = self.input.leading(leading);
        self
    }

    pub fn trailing(mut self, trailing: impl Into<Element>) -> Self {
        self.input = self.input.trailing(trailing);
        self
    }

    pub fn on_pre_key_down(
        mut self,
        on_pre_key_down: impl Into<Callback<Event<KeyboardEventData>, bool>>,
    ) -> Self {
        self.pre_key_down = Some(on_pre_key_down.into());
        self
    }
}

impl ChildrenExt for TextInput {
    fn children_mut(&mut self) -> &mut Vec<Element> {
        &mut self.elements
    }
}

impl KeyExt for TextInput {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl LayoutExt for TextInput {
    fn layout_mut(&mut self) -> &mut LayoutData {
        &mut self.layout
    }
}

impl TextStyleExt for TextInput {
    fn text_style_data_mut(&mut self) -> &mut TextStyleData {
        &mut self.text_style
    }
}

impl ContainerExt for TextInput {}
impl ContainerWithContentExt for TextInput {}

impl StyleExt for TextInput {
    fn style_mut(&mut self) -> &mut StyleState {
        &mut self.style
    }
}

pub fn submit_on_enter(
    value: Writable<String>,
    on_submit: EventHandler<String>,
    needs_modifier: bool,
) -> Callback<Event<KeyboardEventData>, bool> {
    Callback::new(move |e: Event<KeyboardEventData>| match &e.key {
        Key::Named(NamedKey::Enter)
            if e.modifiers.contains(if needs_modifier {
                Modifiers::ctrl_or_meta()
            } else {
                Modifiers::SHIFT
            }) == needs_modifier =>
        {
            e.stop_propagation();
            e.prevent_default();
            let text = value.read().clone();
            on_submit.call(text);
            false
        }
        _ => handle_multiline_key(&e),
    })
}

fn line_break_on_enter() -> Callback<Event<KeyboardEventData>, bool> {
    Callback::new(|e: Event<KeyboardEventData>| handle_multiline_key(&e))
}

fn handle_multiline_key(e: &Event<KeyboardEventData>) -> bool {
    match &e.key {
        Key::Named(NamedKey::Escape) | Key::Named(NamedKey::Shift) => true,
        Key::Named(NamedKey::Tab) => false,
        key => {
            e.stop_propagation();
            e.prevent_default();
            *key != Key::Named(NamedKey::Enter) || !type_line_break()
        }
    }
}

fn trailing_button(
    icon: IconType,
    tooltip: &'static str,
    mut on_press: impl FnMut(Event<PressEventData>) + 'static,
) -> Rect {
    rect()
        .on_pointer_down(|e: Event<PointerEventData>| e.stop_propagation())
        .child(
            Button::new()
                .ghost()
                .icon()
                .width(Size::px(22.))
                .height(Size::px(22.))
                .padding(3.)
                .tooltip(tooltip)
                .on_press(move |e: Event<PressEventData>| {
                    e.stop_propagation();
                    // The global pointer up would unfocus the input
                    e.prevent_default();
                    on_press(e);
                })
                .child(Icon::new(icon).size(14.).color(colors::fg_secondary())),
        )
}

/// What Freya's `Input` does with a key when no pre-handler is set.
fn default_pre_key_down(e: &Event<KeyboardEventData>) -> bool {
    e.key == Key::Named(NamedKey::Enter) || handle_multiline_key(e)
}

impl Component for TextInput {
    fn render(&self) -> impl IntoElement {
        let mut expanded = use_state(|| false);
        let mut area = use_state(Area::default);
        let field_id = use_hook(|| self.a11y_id.unwrap_or_else(AccessibilityId::new_unique));
        use_search_target(field_id, self.search && self.enabled);
        let mut text_height = use_state(|| 0f32);

        let mut card = rect()
            .layout(self.layout.clone())
            .text_style(self.text_style.clone())
            .children(self.elements.clone())
            .maybe(self.expandable, |el| {
                el.on_sized(move |e: Event<SizedEventData>| area.set_if_modified(e.area))
            });

        card.style_mut().clone_from(&self.style);

        let sizer = self.max_grow.map(|max| {
            card = card.clone().height(Size::px(text_height().ceil().min(max)));

            let text = self.value.read().clone();
            rect()
                .position(Position::new_absolute().top(0.).left(0.))
                .width(Size::fill())
                .padding(self.padding)
                .opacity(0.)
                .interactive(false)
                .on_sized(move |e: Event<SizedEventData>| {
                    text_height.set_if_modified(e.area.height());
                })
                .child(
                    paragraph()
                        .width(Size::fill())
                        .a11y_builder(|node| node.set_hidden())
                        .span(if text.is_empty() {
                            self.placeholder.clone()
                        } else {
                            text
                        }),
                )
        });

        let mut input = self.input.clone();
        // Single-line fields join the PolyGlass capsule; a text area keeps its soft rectangle
        if !self.multiline {
            input = input.corner_radius(glass::control_radius(8.));
        }
        if self.search || self.clearable {
            input = input.a11y_id(field_id);
        }
        let pre_key_down = self.pre_key_down.clone().or_else(|| {
            self.multiline.then(|| match self.on_submit.clone() {
                Some(on_submit) => submit_on_enter(self.value.clone(), on_submit, true),
                None => line_break_on_enter(),
            })
        });
        input = input.on_pre_key_down(move |e: Event<KeyboardEventData>| {
            // A focused input swallows every key
            if app_shortcut(&e.key, e.code, e.modifiers, Modifiers::ctrl_or_meta()).is_some() {
                return false;
            }
            match &pre_key_down {
                Some(pre_key_down) => pre_key_down.call(e),
                None => default_pre_key_down(&e),
            }
        });
        if self.max_grow.is_some() || !matches!(self.layout.height, Size::Inner) {
            input = input.height(Size::fill());
        }

        let expanded_input = (self.expandable && expanded()).then(|| {
            let area = area();
            let (left, top) = clamp_to_window(
                area.max_x() - EXPANDED_WIDTH,
                area.min_y(),
                EXPANDED_WIDTH,
                EXPANDED_HEIGHT,
            );

            OverlayPopup::new()
                .backdrop(false)
                .position(Position::new_global().left(left).top(top))
                .on_close(move |_| expanded.set(false))
                .child(
                    rect()
                        .corner_radius(rounded(8.))
                        .shadow(Shadow::from((
                            0.,
                            8.,
                            32.,
                            0.,
                            Color::from_argb(120, 0, 0, 0),
                        )))
                        .child(
                            self.input
                                .clone()
                                .multiline(true)
                                .on_pre_key_down(line_break_on_enter())
                                .auto_focus(true)
                                .width(Size::px(EXPANDED_WIDTH))
                                .height(Size::px(EXPANDED_HEIGHT)),
                        ),
                )
        });

        if self.expandable {
            input = input.trailing(trailing_button(
                IconType::Maximize01,
                t("oneclient.components.text_input.expand"),
                move |_| expanded.set(true),
            ));
        }

        if self.clearable && !self.value.read().is_empty() {
            let mut value = self.value.clone();
            input = input.trailing(trailing_button(
                IconType::XClose,
                t("oneclient.common.clear"),
                move |_| {
                    value.write().clear();
                    field_id.request_focus();
                },
            ));
        }

        card.maybe_child(sizer).maybe_child(expanded_input).child(
            input
                .map(self.text_style.text_align, |mut el, text_align| {
                    el = el.text_align(text_align);

                    if text_align == TextAlign::Center {
                        el = el.padding(Gaps::new_symmetric(GAP_VERT, 0.));
                    }

                    el
                })
                .width(Size::fill()),
        )
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

#[cfg(test)]
mod tests {
    use freya_testing::prelude::*;

    use super::*;

    fn input(needs_modifier: bool) -> impl IntoElement {
        let mut draft = use_consume::<State<String>>();
        let mut sent = use_consume::<State<Vec<String>>>();
        let field = TextInput::new(draft)
            .bare()
            .width(Size::flex(1.0))
            .auto_grow(114.)
            .auto_focus(true)
            .on_pre_key_down(submit_on_enter(
                draft.into(),
                EventHandler::new(move |text| {
                    sent.write().push(text);
                    draft.set(String::new());
                }),
                needs_modifier,
            ));
        rect()
            .horizontal()
            .width(Size::fill())
            .content(Content::Flex)
            .child(rect().width(Size::px(30.)).height(Size::px(30.)))
            .child(field)
    }

    fn composer() -> Element {
        input(false).into_element()
    }

    fn console() -> Element {
        input(true).into_element()
    }

    fn launch(
        app: fn() -> Element,
        text: &'static str,
    ) -> (TestingRunner, State<String>, State<Vec<String>>) {
        let (mut test, (draft, sent)) = TestingRunner::new(
            app,
            (300., 300.).into(),
            move |runner| {
                (
                    runner.provide_root_context(|| State::create(text.to_string())),
                    runner.provide_root_context(|| State::create(Vec::<String>::new())),
                )
            },
            1.,
        );
        settle(&mut test);
        (test, draft, sent)
    }

    fn settle(test: &mut TestingRunner) {
        for _ in 0..4 {
            test.sync_and_update();
        }
    }

    fn press(test: &mut TestingRunner, key: Key, modifiers: Modifiers) {
        test.send_event(PlatformEvent::Keyboard {
            name: KeyboardEventName::KeyDown,
            key,
            code: Code::Unidentified,
            modifiers,
        });
        settle(test);
    }

    fn enter(test: &mut TestingRunner, modifiers: Modifiers) {
        press(test, Key::Named(NamedKey::Enter), modifiers);
    }

    fn paragraphs(test: &TestingRunner) -> Vec<Area> {
        test.find_many(|node, element| Paragraph::try_downcast(element).map(|_| node.layout().area))
    }

    fn input_height(test: &TestingRunner) -> f32 {
        test.find(|node, element| {
            (element.accessibility().builder.role() == AccessibilityRole::MultilineTextInput)
                .then(|| node.layout().area.height())
        })
        .unwrap()
    }

    #[test]
    fn shift_enter_breaks_the_line_and_enter_submits() {
        let (mut test, _, sent) = launch(composer, "");
        test.write_text("a");
        enter(&mut test, Modifiers::SHIFT);
        test.write_text("b");
        assert!(sent.peek().is_empty());

        enter(&mut test, Modifiers::default());
        assert_eq!(*sent.peek(), vec!["a\nb".to_string()]);
    }

    #[test]
    fn enter_breaks_the_line_and_ctrl_enter_submits_when_a_modifier_is_needed() {
        let (mut test, _, sent) = launch(console, "");
        test.write_text("a");
        enter(&mut test, Modifiers::default());
        test.write_text("b");
        assert!(sent.peek().is_empty());

        enter(&mut test, Modifiers::ctrl_or_meta());
        assert_eq!(*sent.peek(), vec!["a\nb".to_string()]);
    }

    #[test]
    fn a_typed_line_break_replaces_the_selection() {
        let (mut test, draft, _) = launch(composer, "abc");
        press(
            &mut test,
            Key::Character("a".into()),
            Modifiers::ctrl_or_meta(),
        );
        press(&mut test, Key::Character("\n".into()), Modifiers::empty());
        assert_eq!(*draft.peek(), "\n");
    }

    #[test]
    fn auto_grow_measures_wrapped_lines_like_the_input() {
        let (test, ..) = launch(
            composer,
            "a long line that wraps in the narrow field more than once, so it needs the space",
        );
        let areas = paragraphs(&test);
        assert_eq!(areas.len(), 2);
        assert!((areas[0].height() - areas[1].height()).abs() <= 1.);
        assert!((input_height(&test) - areas[1].height()).abs() <= 1.);
        assert!(areas[1].height() > 30.);
    }

    #[test]
    fn auto_grow_stops_at_the_cap_and_follows_the_cursor() {
        let (mut test, draft, _) = launch(composer, "");
        test.write_text("a");
        settle(&mut test);
        let one_line = input_height(&test);
        assert!(one_line > 5.);
        enter(&mut test, Modifiers::SHIFT);
        assert!((input_height(&test) - 2. * one_line).abs() <= 2.);
        assert_eq!(paragraphs(&test)[1].min_y(), 0.);

        for _ in 0..20 {
            enter(&mut test, Modifiers::SHIFT);
        }
        assert_eq!(input_height(&test), 114.);
        assert!((paragraphs(&test)[1].max_y() - 114.).abs() <= 1.);

        for _ in 0..25 {
            press(&mut test, Key::Named(NamedKey::ArrowUp), Modifiers::empty());
        }
        assert_eq!(paragraphs(&test)[1].min_y(), 0.);
        enter(&mut test, Modifiers::SHIFT);
        test.write_text("x");
        settle(&mut test);
        assert!(draft.peek().lines().take(2).any(|line| line.contains('x')));
        assert_eq!(paragraphs(&test)[1].min_y(), 0.);

        enter(&mut test, Modifiers::empty());
        assert!(draft.peek().is_empty());
        assert!(input_height(&test) <= one_line);
    }
    #[test]
    fn clearing_empties_the_field_and_keeps_the_focus() {
        fn field() -> Element {
            TextInput::new(use_consume::<State<String>>())
                .width(Size::fill())
                .clearable()
                .into_element()
        }
        let (mut test, draft, _) = launch(field, "abc");
        let x = test
            .find(|node, element| {
                (element.accessibility().builder.role() == AccessibilityRole::Button)
                    .then(|| node.layout().area.center())
            })
            .unwrap();
        test.click_cursor((x.x as f64, x.y as f64));
        settle(&mut test);
        assert!(draft.peek().is_empty());
        test.write_text("z");
        assert_eq!(*draft.peek(), "z");
    }
}
