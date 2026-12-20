use super::*;

pub(super) const TARGET_W: f32 = 240.;
/// Toolbar controls, as on the content pages
pub(super) const CONTROL_H: f32 = 34.;
/// Between controls of one toolbar group
pub(super) const CONTROL_GAP: f32 = 8.;
/// Between toolbar groups, and between the toolbar and the results
pub(super) const GROUP_GAP: f32 = 12.;
const SEARCH_MIN_W: f32 = 160.;
const SEARCH_MAX_W: f32 = 280.;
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

/// Reserve a slot for every picker, including Modrinth's side picker when CurseForge is active.
fn toolbar_fit(
    available: f32,
    has_override: bool,
    trailing_width: f32,
    label_width: f32,
) -> ToolbarFit {
    let chips = if has_override { 108. + GROUP_GAP } else { 0. };
    let reserved = chips + trailing_width + PROVIDER_TRACK_CHROME + GROUP_GAP + ONE_LINE_SLACK;
    let labelled_segment_w = provider_label_segment_width(label_width);
    let provider_labels =
        label_width > 0. && available >= SEARCH_MIN_W + reserved + 2. * labelled_segment_w;
    let segment_w = if provider_labels {
        labelled_segment_w
    } else {
        PROVIDER_SEGMENT_W
    };
    let together = reserved + 2. * segment_w;
    let stacked = available < SEARCH_MIN_W + together;
    let search_w = if stacked {
        available - chips
    } else {
        available - together
    };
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
            .child(providers);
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
            .spacing(GROUP_GAP)
            .child(search)
            .maybe_child(self.override_button);
        let inner = if fit.stacked {
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(CONTROL_GAP)
                .child(line().child(find))
                .child(line().child(controls))
        } else {
            rect()
                .width(Size::fill())
                .child(line().spacing(GROUP_GAP).child(find).child(controls))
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

#[cfg(test)]
mod toolbar_tests {
    use super::*;
    use freya_testing::TestingRunner;
    use std::time::Duration;

    #[test]
    fn the_toolbar_stacks_before_search_and_filters_overlap() {
        let compact = toolbar_fit(460., true, 2. * (PICKER_W + CONTROL_GAP), 75.);
        assert!(compact.stacked && !compact.provider_labels);
        assert_eq!(compact.search_w, SEARCH_MAX_W);

        let medium = toolbar_fit(700., true, 2. * (PICKER_W + CONTROL_GAP), 75.);
        assert!(!medium.stacked && !medium.provider_labels);

        let wide = toolbar_fit(1000., true, 2. * (PICKER_W + CONTROL_GAP), 75.);
        assert!(!wide.stacked && wide.provider_labels);
        assert_eq!(wide.search_w, SEARCH_MAX_W);

        // Another picker needs room too, even on the provider that doesn't expose it.
        assert!(!toolbar_fit(900., true, 3. * (PICKER_W + CONTROL_GAP), 75.).provider_labels);
    }

    #[test]
    fn browse_search_leads_the_row_and_long_targets_fit() {
        for width in [720., 900., 1456.] {
            let (mut runner, ()) = TestingRunner::new(
                || {
                    crate::hooks::use_provide_station(crate::state::AppState::default);
                    let name = "A long instance name ".repeat(12);
                    let target = target_pill("Installing to", &name);
                    header(
                        "mod",
                        Toolbar {
                            placeholder: "Search for content".into(),
                            override_button: Some(OverrideButton {
                                content_type: ContentType::Mod,
                                search_override: use_state(|| None),
                                picked_loader: None,
                                cluster: None,
                            }),
                            provider: use_state(|| ProviderId::Modrinth),
                            curseforge_blocked: false,
                            query: use_state(String::new),
                            trailing: Trailing::Target(Some(target.into_element())),
                        },
                    )
                },
                (width, 220.).into(),
                |_| (),
                1.,
            );
            runner.poll_n(Duration::ZERO, 8);
            let search = runner
                .find(|node, element| {
                    crate::ui::is_text_entry(element.accessibility().builder.role())
                        .then(|| node.layout().area)
                })
                .expect("search input");
            let label_area = |text: &str| {
                runner
                    .find(|node, element| {
                        Label::try_downcast(element)
                            .filter(|l| l.text.as_ref() == text)
                            .map(|_| node.layout().area)
                    })
                    .unwrap_or_else(|| panic!("missing {text}"))
            };
            let overrides = label_area(t("oneclient.browser.override.button"));
            let target = label_area("Installing to");
            assert!(
                search.min_x() < 48. && search.max_x() < overrides.min_x(),
                "{search:?} {overrides:?}"
            );
            assert!(
                target.min_x() > overrides.max_x() && target.min_x() + TARGET_W - 10. <= width + 1.
            );
            assert!((target.center().y - overrides.center().y).abs() < 3.);
            assert!((search.center().y - target.center().y).abs() < 4.);
        }
    }

    #[tokio::test]
    async fn measuring_filter_labels_does_not_block_view_switches() {
        let (mut runner, layout) = TestingRunner::new(
            || {
                crate::hooks::use_provide_station(crate::state::AppState::default);
                results_toolbar(
                    10,
                    1,
                    Some(1),
                    false,
                    use_state(|| SearchSort::Relevance),
                    Some(use_state(|| None)),
                    Some(use_state(|| None)),
                    use_consume::<State<ViewLayout>>(),
                    480.,
                    use_state(|| [0.; 3]),
                )
            },
            (480., 240.).into(),
            |runner| runner.provide_root_context(|| State::create(ViewLayout::Grid)),
            1.,
        );
        runner.poll_n(Duration::ZERO, 8);
        for (x, expected) in [(19., ViewLayout::List), (49., ViewLayout::Grid)] {
            runner.click_cursor((x, f64::from(CONTROL_H) / 2.));
            runner.poll_n(Duration::ZERO, 8);
            runner.run_in(|| assert_eq!(*layout.peek(), expected));
        }
    }

    /// The side picker only exists on Modrinth; it must not push the switch that toggles it
    #[test]
    fn switching_provider_leaves_the_switch_and_sort_in_place() {
        fn app() -> impl IntoElement {
            crate::hooks::use_provide_station(|| {
                let mut app = crate::state::AppState::default();
                app.settings.settings.animations_enabled = false;
                app
            });
            let provider = use_consume::<State<ProviderId>>();
            let side = use_state(|| None::<SearchSide>);
            let parts = Toolbar {
                placeholder: "Search mods".into(),
                override_button: None,
                provider,
                curseforge_blocked: false,
                query: use_state(String::new),
                trailing: Trailing::Filters {
                    sort: use_state(|| SearchSort::Relevance),
                    loader: None,
                    side: (provider() == ProviderId::Modrinth).then_some(side),
                    side_slot: true,
                },
            };
            parts.render_row()
        }
        for (width, labelled) in [(1000., true), (580., false), (480., false)] {
            let (mut runner, provider) = TestingRunner::new(
                app,
                (width, 300.).into(),
                |runner| runner.provide_root_context(|| State::create(ProviderId::Modrinth)),
                1.,
            );
            let area = |runner: &TestingRunner, text: &str| {
                runner
                    .find(|node, element| {
                        let label_matches = Label::try_downcast(element)
                            .is_some_and(|label| label.text.as_ref() == text);
                        let mut access = element.accessibility().builder.clone();
                        element.finish_accessibility(&mut access);
                        (access.label() == Some(text)
                            || (label_matches
                                && (text != "CurseForge"
                                    || node.layout().area.min_x() > SEARCH_MIN_W)))
                            .then(|| node.layout().area)
                    })
                    .unwrap_or_else(|| panic!("no {text} at {width}"))
            };
            runner.poll_n(Duration::ZERO, 8);
            let names = ["CurseForge", "Relevance"];
            let before = names.map(|name| area(&runner, name));
            let side = area(&runner, "Any side");
            assert!(side.min_x() >= before[1].max_x());
            assert!(before[1].max_x() <= width);
            let visible_label = |runner: &TestingRunner| {
                runner
                    .find_many(|_, element| {
                        Label::try_downcast(element)
                            .filter(|label| label.text.as_ref() == "CurseForge")
                            .map(|_| ())
                    })
                    .len()
            };
            assert_eq!(visible_label(&runner), if labelled { 2 } else { 1 });
            let target = before[0].center();
            runner.click_cursor((f64::from(target.x), f64::from(target.y)));
            runner.poll_n(Duration::ZERO, 8);
            runner.run_in(|| assert_eq!(*provider.peek(), ProviderId::CurseForge));
            let after = names.map(|name| area(&runner, name));
            for (a, b) in before.iter().zip(&after) {
                // The label's weight changes when selected, so compare centres
                assert!((a.center().x - b.center().x).abs() < 3., "{a:?} {b:?}");
                assert_eq!(a.min_y(), b.min_y());
            }
        }
    }
}
