use super::*;

pub(super) const TARGET_W: f32 = 240.;
/// Toolbar controls, as on the content pages
pub(super) const CONTROL_H: f32 = 34.;
/// Between controls of one toolbar group
pub(super) const CONTROL_GAP: f32 = 8.;
/// Between toolbar groups, and between the toolbar and the results
pub(super) const GROUP_GAP: f32 = 12.;
const SEARCH_MIN_W: f32 = 160.;
const SEARCH_MAX_W: f32 = 340.;
const PICKER_W: f32 = 132.;
const PROVIDER_SEGMENT_W: f32 = 28.;
const PROVIDER_ICON_SIZE: f32 = 14.;
const PROVIDER_LABEL_GAP: f32 = 6.;
const PROVIDER_LABEL_PADDING: f32 = 20.;
const PROVIDER_TRACK_CHROME: f32 = 8.;
/// Breathing room kept on a single toolbar line, so measuring noise never makes it overlap
const ONE_LINE_SLACK: f32 = 8.;
/// How the toolbar lays out at a measured width
#[derive(Clone, Copy, Debug, PartialEq)]
struct ToolbarFit {
    stacked: bool,
    search_w: f32,
    provider_labels: bool,
}

/// Search sits with the providers, and Overrides with the instance or filters it overrides. Reserve
/// a slot for every picker, including Modrinth's side picker when CurseForge is active.
fn toolbar_fit(
    available: f32,
    has_override: bool,
    trailing_width: f32,
    label_width: f32,
) -> ToolbarFit {
    let overrides = if has_override { 108. + CONTROL_GAP } else { 0. };
    let find = CONTROL_GAP + PROVIDER_TRACK_CHROME;
    let one_line = find + overrides + trailing_width + ONE_LINE_SLACK;
    let stacked = available < SEARCH_MIN_W + one_line + 2. * PROVIDER_SEGMENT_W;
    let reserved = if stacked { find } else { one_line };
    let labelled_segment_w = provider_label_segment_width(label_width);
    let provider_labels =
        label_width > 0. && available >= SEARCH_MIN_W + reserved + 2. * labelled_segment_w;
    let segment_w = if provider_labels {
        labelled_segment_w
    } else {
        PROVIDER_SEGMENT_W
    };
    let search_w = available - reserved - 2. * segment_w;
    ToolbarFit {
        stacked,
        search_w: search_w.clamp(0., SEARCH_MAX_W),
        provider_labels,
    }
}

fn provider_label_segment_width(label_width: f32) -> f32 {
    (label_width + PROVIDER_ICON_SIZE + PROVIDER_LABEL_GAP + PROVIDER_LABEL_PADDING).ceil()
}

pub(super) fn track_width(mut state: State<f32>) -> impl FnMut(Event<SizedEventData>) {
    move |event: Event<SizedEventData>| {
        let next = event.data().area.width();
        if (*state.peek() - next).abs() > 0.5 {
            state.set(next);
        }
    }
}

pub(super) struct Toolbar {
    pub(super) placeholder: String,
    pub(super) override_button: Option<OverrideButton>,
    pub(super) provider: State<ProviderId>,
    pub(super) curseforge_blocked: bool,
    pub(super) query: State<String>,
    pub(super) trailing: Trailing,
}

pub(super) enum Trailing {
    Target(Option<Element>),
    Filters {
        sort: State<SearchSort>,
        loader: Option<State<Option<GameLoader>>>,
        side: Option<State<Option<SearchSide>>>,
        side_slot: bool,
    },
}

impl Toolbar {
    pub(super) fn render_row(self) -> Element {
        let width = use_state(|| 0f32);
        let reserved = match &self.trailing {
            Trailing::Target(target) => {
                if target.is_some() {
                    TARGET_W + CONTROL_GAP
                } else {
                    0.
                }
            }
            Trailing::Filters {
                loader,
                side,
                side_slot,
                ..
            } => {
                let count =
                    usize::from(loader.is_some()) + usize::from(side.is_some() || *side_slot) + 1;
                count as f32 * (PICKER_W + CONTROL_GAP)
            }
        };
        let provider_label_width = use_state(|| 0.);
        let label_width = *provider_label_width.read();
        let fit = toolbar_fit(
            *width.read(),
            self.override_button.is_some(),
            reserved,
            label_width,
        );

        let search = TextInput::new(self.query)
            .search()
            .clearable()
            .placeholder(self.placeholder)
            .width(Size::px(fit.search_w))
            .height(Size::px(CONTROL_H))
            .leading(
                Icon::new(IconType::SearchMd)
                    .size(14.)
                    .color(colors::fg_secondary())
                    .into_element(),
            );
        let curseforge_blocked = self.curseforge_blocked;
        let providers = SegmentedControl::new(self.provider)
            .no_tint()
            .static_indicator()
            .height(CONTROL_H)
            .icon_size(PROVIDER_ICON_SIZE)
            .equal_width(if fit.provider_labels {
                provider_label_segment_width(label_width)
            } else {
                PROVIDER_SEGMENT_W
            });
        let providers =
            providers.segments(ProviderId::REMOTE_PROVIDERS.iter().map(move |provider| {
                let mut segment = Segment::new(*provider)
                    .icon(IconType::from(*provider))
                    .tooltip(provider.to_string());
                if curseforge_blocked && *provider == ProviderId::CurseForge {
                    segment = segment
                        .disabled(true)
                        .tooltip(t("oneclient.browser.index.curseforge_blocked"));
                }
                if fit.provider_labels {
                    segment.label(provider.to_string())
                } else {
                    segment
                }
            }));
        let controls = rect()
            .horizontal()
            .height(Size::px(CONTROL_H))
            .cross_align(Alignment::Center)
            .spacing(CONTROL_GAP)
            .maybe_child(self.override_button);
        let controls = match self.trailing {
            Trailing::Target(target) => controls.maybe_child(target),
            // The optional side filter goes last so switching provider never moves the other controls.
            Trailing::Filters {
                loader, sort, side, ..
            } => controls
                .maybe_child(loader.map(|loader| LoaderPicker {
                    loader,
                    width: PICKER_W,
                    height: CONTROL_H,
                }))
                .child(SortPicker {
                    sort,
                    width: PICKER_W,
                    height: CONTROL_H,
                })
                .maybe_child(side.map(|side| SidePicker {
                    side,
                    width: PICKER_W,
                    height: CONTROL_H,
                })),
        };

        let line = || {
            rect()
                .horizontal()
                .width(Size::fill())
                .height(Size::px(CONTROL_H))
                .cross_align(Alignment::Center)
        };
        let find = rect()
            .horizontal()
            .height(Size::px(CONTROL_H))
            .cross_align(Alignment::Center)
            .spacing(CONTROL_GAP)
            .child(search)
            .child(providers);
        let inner = if fit.stacked {
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(CONTROL_GAP)
                .child(line().child(find))
                .child(line().main_align(Alignment::End).child(controls))
        } else {
            rect().width(Size::fill()).child(
                line()
                    .main_align(Alignment::SpaceBetween)
                    .child(find)
                    .child(controls),
            )
        };

        rect()
            .vertical()
            .width(Size::fill())
            .on_sized(track_width(width))
            .child(
                rect()
                    .vertical()
                    .position(Position::new_absolute().left(0.).top(0.))
                    .opacity(0.)
                    .interactive(false)
                    .a11y_builder(|node| node.set_hidden())
                    .on_sized(track_width(provider_label_width))
                    .children(ProviderId::REMOTE_PROVIDERS.iter().map(|provider| {
                        label()
                            .text(provider.to_string())
                            .font_size(text_size(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .max_lines(1)
                    })),
            )
            .child(inner)
            .into_element()
    }
}
