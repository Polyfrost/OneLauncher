use super::*;

const SEARCH_HEIGHT: f32 = 34.;
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// The search box, plus a live dropdown of store matches while typing on the
/// cosmetics tab. The grid below still filters by the same text.
#[derive(PartialEq)]
pub(super) struct StoreSearch {
    pub(super) data: WardrobeData,
    pub(super) query: State<String>,
    pub(super) shared: Shared,
    pub(super) suggest: bool,
}

impl Component for StoreSearch {
    fn render(&self) -> impl IntoElement {
        let query = self.query;
        let text = query.read().trim().to_string();
        let settled = use_debounced(text.clone(), SEARCH_DEBOUNCE);
        let settled = settled.read().clone();
        let suggestions = use_store_suggestions(if self.suggest { &settled } else { "" });
        let mut open = use_state(|| false);
        let mut input_area = use_state(|| None::<Area>);
        let mut panel_area = use_state(|| None::<Area>);

        use_side_effect_with_deps(&text, move |text: &String| {
            open.set_if_modified(!text.is_empty());
        });
        let showing = self.suggest && *open.read() && !text.is_empty();
        use_overlay_claim_when(showing);

        let on_global_pointer_up = move |e: Event<PointerEventData>| {
            let point = e.global_location();
            let point = (point.x as f32, point.y as f32).into();
            let inside = |area: Option<Area>| area.is_some_and(|area| area.contains(point));
            if !inside(*input_area.peek()) && !inside(*panel_area.peek()) {
                open.set_if_modified(false);
            }
        };

        let panel = showing.then(|| {
            let mut rows = rect().vertical().width(Size::fill()).spacing(2.);
            let searching = text != settled || query_is_loading(&suggestions);
            let results = settled_or_loading(&suggestions).unwrap_or_default();
            if searching && results.is_empty() {
                rows = rows.child(search_note(
                    Some(Spinner::new(14.).into_element()),
                    t("oneclient.wardrobe.search.searching").to_string(),
                ));
            } else if let Some(error) = query_error(&suggestions).filter(|_| results.is_empty()) {
                rows = rows.child(search_note(None, error));
            } else if results.is_empty() {
                rows = rows.child(search_note(
                    None,
                    tf("oneclient.wardrobe.search.no_results", &[&text]),
                ));
            } else {
                let ctx = GridCtx {
                    data: &self.data,
                    shared: self.shared,
                };
                for item in results {
                    let select = ctx.select(suggestion_selection(&self.data, item.id));
                    rows = rows.child(SuggestionRow {
                        item,
                        on_press: EventHandler::new(move |()| {
                            open.set(false);
                            select.call(());
                        }),
                    });
                }
                rows = rows.child(
                    rect()
                        .width(Size::fill())
                        .padding(Gaps::new(8., 10., 6., 10.))
                        .cursor(CursorIcon::Pointer)
                        .a11y_role(AccessibilityRole::Button)
                        .on_press(move |_| open.set(false))
                        .child(
                            label()
                                .text(tf("oneclient.wardrobe.search.see_all", &[&text]))
                                .max_lines(1)
                                .text_overflow(TextOverflow::Ellipsis)
                                .font_size(text_size(12.))
                                .color(colors::fg_secondary()),
                        ),
                );
            }
            rect().width(Size::px(0.)).height(Size::px(0.)).child(
                rect()
                    .layer(Layer::Overlay)
                    .width(Size::px(SEARCH_WIDTH))
                    .margin(Gaps::new(4., 0., 0., 0.))
                    .padding(4.)
                    .corner_radius(rounded(8.))
                    .border(border_all_color(1., colors::component_border()))
                    .background(colors::page_elevated())
                    .on_sized(move |e: Event<SizedEventData>| {
                        panel_area.set_if_modified(Some(e.area));
                    })
                    .child(rows),
            )
        });

        rect()
            .width(Size::px(SEARCH_WIDTH))
            .on_global_pointer_up(on_global_pointer_up)
            .on_global_key_down(move |e: Event<KeyboardEventData>| {
                if e.key == Key::Named(NamedKey::Escape) {
                    open.set_if_modified(false);
                }
            })
            .child(
                rect()
                    .width(Size::fill())
                    .on_sized(move |e: Event<SizedEventData>| {
                        input_area.set_if_modified(Some(e.area));
                    })
                    .on_press(move |_| {
                        if !query.peek().trim().is_empty() {
                            open.set_if_modified(true);
                        }
                    })
                    .child(
                        TextInput::new(query)
                            .search()
                            .clearable()
                            .placeholder(t("oneclient.wardrobe.search"))
                            .width(Size::fill())
                            .height(Size::px(SEARCH_HEIGHT))
                            .on_submit(move |_| open.set(false))
                            .leading(
                                Icon::new(IconType::SearchMd)
                                    .size(14.)
                                    .color(colors::fg_secondary())
                                    .into_element(),
                            ),
                    ),
            )
            .maybe_child(panel)
    }
}

#[derive(PartialEq)]
pub(super) struct RedeemGiftCode {
    pub(super) account: Uuid,
    pub(super) shared: Shared,
}

impl Component for RedeemGiftCode {
    fn render(&self) -> impl IntoElement {
        let mut open = use_state(|| false);
        let mut code = use_state(String::new);
        let mut message = use_state(|| None::<String>);
        let mut redeemed = use_state(|| false);
        let account = self.account;
        let shared = self.shared;

        use_side_effect(move || {
            let text = message.read().clone();
            if !open()
                && let Some(text) = text
            {
                let mut status = shared.status;
                status.set(Some(text));
                message.set(None);
                redeemed.set(false);
            }
        });

        let mut submit = move || {
            let entered = code.peek().trim().to_string();
            if entered.is_empty() {
                return;
            }
            let keys = WardrobeAction::RedeemGiftCode {
                account,
                code: entered,
            };
            redeemed.set(false);
            perform_then(shared.action, message, keys, move || {
                code.set(String::new());
                redeemed.set(true);
            });
        };

        let modal = open().then(|| {
            let mut close = move || {
                open.set(false);
                code.set(String::new());
                if !redeemed() {
                    message.set(None);
                }
            };
            let control = rect()
                .vertical()
                .width(Size::fill())
                .spacing(8.)
                .child(
                    TextInput::new(code)
                        .auto_focus(true)
                        .placeholder(t("oneclient.wardrobe.redeem.placeholder"))
                        .font_family(crate::theme::mono_font())
                        .font_size(text_size(22.))
                        .width(Size::fill())
                        .on_submit(move |_| submit()),
                )
                .maybe_child(message.read().clone().map(|text| {
                    let color = if redeemed() {
                        colors::success()
                    } else if text == t("oneclient.wardrobe.pending.redeeming") {
                        colors::fg_secondary()
                    } else {
                        colors::danger()
                    };
                    label().text(text).font_size(text_size(12.)).color(color)
                }));
            dialog(
                t("oneclient.wardrobe.redeem.title").into(),
                t("oneclient.wardrobe.redeem.body").into(),
                Some(control.into_element()),
                close,
                [
                    Button::new()
                        .secondary()
                        .on_press(move |_| close())
                        .text(t("oneclient.common.cancel"))
                        .into_element(),
                    Button::new()
                        .primary()
                        .enabled(!code.read().trim().is_empty())
                        .on_press(move |_| submit())
                        .text(t("oneclient.wardrobe.redeem"))
                        .into_element(),
                ],
            )
        });

        rect()
            .margin(Gaps::new(0., 0., 0., 8.))
            .child(
                Button::new()
                    .primary()
                    .height(Size::px(SEARCH_HEIGHT))
                    .on_press(move |_| open.set(true))
                    .text(t("oneclient.wardrobe.redeem")),
            )
            .maybe_child(modal)
    }
}

/// Owned items open as owned so the preview offers equip instead of buy
fn suggestion_selection(data: &WardrobeData, id: i32) -> Selection {
    if data.emotes().iter().any(|emote| emote.id == id) {
        Selection::Emote(id)
    } else if let Some((group, _)) = data.variant(id) {
        Selection::Owned(group.key())
    } else {
        Selection::Shop(id)
    }
}

fn search_note(leading: Option<Element>, text: String) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .padding(Gaps::new_symmetric(10., 10.))
        .cross_align(Alignment::Center)
        .spacing(8.)
        .maybe_child(leading)
        .child(
            label()
                .text(text)
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .font_size(text_size(13.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}

#[derive(PartialEq)]
struct SuggestionRow {
    item: api::StoreSuggestion,
    on_press: EventHandler<()>,
}

impl Component for SuggestionRow {
    fn render(&self) -> impl IntoElement {
        let mut hovered = use_state(|| false);
        let on_press = self.on_press.clone();
        rect()
            .horizontal()
            .width(Size::fill())
            .padding(6.)
            .spacing(10.)
            .cross_align(Alignment::Center)
            .corner_radius(rounded(6.))
            .background(if *hovered.read() {
                colors::ghost_overlay_hover()
            } else {
                Color::TRANSPARENT
            })
            .cursor(CursorIcon::Pointer)
            .a11y_role(AccessibilityRole::Button)
            .a11y_alt(self.item.name.clone())
            .on_pointer_enter(move |_| hovered.set(true))
            .on_pointer_leave(move |_| hovered.set(false))
            .on_press(move |_| on_press.call(()))
            .child(
                rect()
                    .width(Size::px(36.))
                    .height(Size::px(36.))
                    .corner_radius(rounded(5.))
                    .background(colors::page())
                    .overflow(Overflow::Clip)
                    .child(CoverThumb {
                        url: self.item.cover_asset_id.map(api::asset_url),
                    }),
            )
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(2.)
                    .child(
                        label()
                            .text(self.item.name.clone())
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .font_size(text_size(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        label()
                            .text(type_label(self.item.kind))
                            .max_lines(1)
                            .font_size(text_size(11.))
                            .color(colors::fg_secondary()),
                    ),
            )
    }
}
