//! "Where are you coming from?" and "Find your launcher": picking the
//! first source, and the cards and choices other screens reuse

use freya::prelude::*;
use oneclient_core::{ExternalDetection, ExternalLauncher, detect_external_folder};

use super::frame::{FadedScroll, SCROLL_GUTTER, keyboard_ring};
use super::plan::importable;
use super::plan::{ImportKey, ImportPlan, Screen, SourceId, Stage};
use super::sources::{
    install_folder, instances_text, launcher_logo, newest_of, played_ago, source_id, with_folder,
};
use crate::components::{Icon, IconType};
use crate::hooks::ClusterBundles;
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::onboarding::{onboarding_compact, onboarding_dense};

pub(crate) const GRID_GAP: f32 = 12.;
const SUPPORTED_TILE_H: f32 = 40.;
const SUPPORTED_GAP: f32 = 6.;
const SUPPORTED_PAD: f32 = 10.;

/// Everything a source card needs to start that source's screens
#[derive(Clone)]
pub(crate) struct Starter {
    pub(crate) plan: State<ImportPlan>,
    pub(crate) direction: State<Option<f32>>,
    pub(crate) items: std::sync::Arc<[ClusterBundles]>,
    /// OneClient's versions are known, so defaults can be worked out
    pub(crate) ready: bool,
    /// Why the last folder picked could not be read
    pub(crate) folder_error: State<Option<String>>,
    /// What the instance screens keep while showing one source; a new
    /// source starts without them
    pub(crate) search: State<String>,
    pub(crate) menu: State<Option<ImportKey>>,
    pub(crate) show_unsupported: State<bool>,
}

impl Starter {
    /// Picks `detection` from `on` (and goes on to its instances when the
    /// step is ready)
    pub(crate) fn start(&self, detection: &ExternalDetection, on: Stage) {
        let mut plan = self.plan;
        let mut direction = self.direction;
        let mut folder_error = self.folder_error;
        folder_error.set_if_modified(None);
        self.forget_screen_state();
        let id = source_id(detection);
        let mut plan = plan.write();
        if on != Stage::Another {
            plan.choose_first(Some(id.clone()));
        }
        if !self.ready {
            return;
        }
        plan.open_source(detection, &self.items, now_secs());
        direction.set(Some(1.));
        plan.begin_visit(&id);
    }
}

impl Starter {
    /// Search, an open menu and the "can't be brought over" list belong to
    /// the source they were used on
    pub(crate) fn forget_screen_state(&self) {
        let (mut search, mut menu, mut unsupported) =
            (self.search, self.menu, self.show_unsupported);
        search.set_if_modified(String::new());
        menu.set_if_modified(None);
        unsupported.set_if_modified(false);
    }
}

pub(crate) fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

/// The source the first page's Next goes into: the one picked before, or
/// none, "Start fresh", until the player picks one. The one played last is
/// only marked, never chosen for them
pub(crate) fn highlighted(sources: &[ExternalDetection], plan: &ImportPlan) -> Option<SourceId> {
    plan.first
        .clone()
        .filter(|first| sources.iter().any(|d| source_id(d) == *first))
}

/// The readable install played most recently, featured or not
pub(crate) fn played_last(sources: &[ExternalDetection]) -> Option<&ExternalDetection> {
    sources
        .iter()
        .filter(|d| d.problem.is_none())
        .filter_map(|d| newest_of(d).map(|at| (at, d)))
        .max_by_key(|(at, _)| *at)
        .map(|(_, d)| d)
}

const SLIM_CARD_HEIGHT: f32 = 76.;

// Two rows share the space above Start fresh. At the default window
// height, full-size cards would push the last choice below the fold.
fn card_height(height: f32, dense: bool) -> f32 {
    if dense || height < 800. {
        SLIM_CARD_HEIGHT
    } else {
        (140. + (height - 800.) / 2.).min(152.)
    }
}

fn grid_card_height() -> f32 {
    let height = Platform::get().current_window().root_size.read().height;
    card_height(height, onboarding_dense())
}

/// Cards in rows, the last row's cards from the left like any other
/// `cards` in rows, slim ones when there are many launchers to keep in view
pub(crate) fn card_rows(cards: Vec<PickCard>, compact: bool) -> Vec<Element> {
    let height = if compact {
        SLIM_CARD_HEIGHT
    } else {
        grid_card_height()
    };
    let cards = cards
        .into_iter()
        .map(|card| {
            if compact {
                card.slim().into_element()
            } else {
                card.into_element()
            }
        })
        .collect();
    rows_at_height(cards, height)
}

/// Keeps more detected installs visible without shortening their names
pub(crate) fn many_launchers(count: usize) -> bool {
    count > 5
}

fn rows_at_height(cards: Vec<Element>, height: f32) -> Vec<Element> {
    let width = Platform::get().current_window().root_size.read().width;
    // Keep four choices balanced instead of leaving a single card on its own.
    let per_row = if width < 1000. || cards.len() == 4 {
        2
    } else {
        3
    };
    let mut rows: Vec<Element> = Vec::new();
    let mut cards = cards.into_iter().peekable();
    while cards.peek().is_some() {
        let row: Vec<Element> = cards.by_ref().take(per_row).collect();
        let short = per_row - row.len();
        let mut line = rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(height))
            .content(Content::Flex)
            .spacing(GRID_GAP);
        for card in row {
            line = line.child(
                rect()
                    .width(Size::flex(1.))
                    .height(Size::fill())
                    .child(card),
            );
        }
        for _ in 0..short {
            line = line.child(rect().width(Size::flex(1.)));
        }
        rows.push(line.into_element());
    }
    rows
}

/// A launcher found on this PC, as a card to pick; `folder` tells two
/// installs of one launcher apart
fn launcher_card(
    detection: &ExternalDetection,
    folder: Option<String>,
    active: bool,
    latest: bool,
    on_press: impl FnMut(()) + 'static,
) -> PickCard {
    let launcher = detection.launcher;
    let unreadable = detection.problem.is_some();
    let mut meta = if unreadable {
        t("oneclient.onboarding.import.source.unreadable").to_string()
    } else {
        instances_text(detection.instances.len())
    };
    if !unreadable && let Some(played) = played_ago(newest_of(detection)) {
        meta = format!("{meta}  ·  {played}");
    }
    PickCard {
        logo: PickLogo::Launcher(launcher),
        title: launcher.display_name().to_string(),
        meta: with_folder(folder, meta),
        active,
        badge: latest.then(|| t("oneclient.onboarding.import.source.recent").to_string()),
        ghost: false,
        disabled: unreadable,
        on_press: on_press.into(),
    }
}

pub(crate) fn source_grid(
    sources: &[ExternalDetection],
    plan: State<ImportPlan>,
    starter: Starter,
    highlighted: Option<SourceId>,
    scanned: bool,
    forward: EventHandler<bool>,
) -> Element {
    // The one install played last, not every install of its launcher
    let latest = played_last(sources).map(source_id);
    let nothing_found = scanned && sources.is_empty();

    let mut cards: Vec<PickCard> = sources
        .iter()
        .map(|d| {
            let starter = starter.clone();
            let detection = (*d).clone();
            let id = source_id(d);
            launcher_card(
                d,
                install_folder(d, sources),
                highlighted.as_deref() == Some(id.as_str()),
                latest.as_deref() == Some(id.as_str()),
                move |()| starter.start(&detection, Stage::Source),
            )
        })
        .collect();
    let mut more_plan = plan;
    let mut direction = starter.direction;
    let find = PickCard {
        logo: PickLogo::Icon(IconType::SearchMd),
        title: if nothing_found {
            t("oneclient.onboarding.import.more.title").to_string()
        } else {
            t("oneclient.onboarding.import.source.other.title").to_string()
        },
        meta: t("oneclient.onboarding.import.source.other.description").to_string(),
        active: false,
        badge: None,
        ghost: true,
        disabled: false,
        on_press: (move |()| {
            direction.set(Some(1.));
            more_plan.write().go(Screen::new(Stage::More, None));
        })
        .into(),
    };
    // With nothing found, the way to find it is a row of its own, the
    // column's width like Start fresh under it
    let grid: Vec<Element> = if cards.is_empty() {
        vec![
            rect()
                .width(Size::fill())
                .height(Size::px(if onboarding_dense() { 64. } else { 80. }))
                .child(find.slim())
                .into_element(),
        ]
    } else {
        cards.push(find);
        card_rows(cards, many_launchers(sources.len()))
    };

    let mut fresh_plan = plan;
    // Lit whenever it is what Next does ("Skip importing")
    let fresh = scanned && highlighted.is_none();
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(GRID_GAP)
        .children(grid)
        .child(FreshChoice {
            active: fresh,
            on_press: (move |()| {
                fresh_plan.write().start_fresh();
                forward.call(false);
            })
            .into(),
        })
        .into_element()
}

pub(crate) fn more_page(
    sources: &[ExternalDetection],
    plan: State<ImportPlan>,
    extra: State<Vec<ExternalDetection>>,
    starter: Starter,
) -> Element {
    // Opened from "Any other launchers?", which lists every launcher found
    // itself: here only the ways to the ones that weren't, and what is
    // picked joins the import instead of starting it over
    let from_another = plan.read().screen().source.is_some();
    let on = if from_another {
        Stage::Another
    } else {
        Stage::More
    };
    let error = starter.folder_error.read().clone();
    let pick_folder: EventHandler<Option<ExternalLauncher>> = {
        let listed = sources.to_vec();
        (move |wanted: Option<ExternalLauncher>| {
            pick_launcher_folder(extra, listed.clone(), starter.clone(), on, wanted);
        })
        .into()
    };
    let on_folder = pick_folder.clone();

    // The way to point at a folder, and what went wrong with the last one,
    // stay above the list so neither can be out of sight
    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::fill())
        .content(Content::Flex)
        .spacing(GRID_GAP)
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(GRID_GAP)
                .padding(Gaps::new(2., SCROLL_GUTTER, 0., 0.))
                .child(folder_action(
                    EventHandler::new(move |()| on_folder.call(None)),
                    error,
                )),
        )
        .child(
            rect()
                .width(Size::fill())
                .height(Size::flex(1.))
                .child(FadedScroll {
                    content: rect()
                        .vertical()
                        .width(Size::fill())
                        .spacing(GRID_GAP)
                        .padding(Gaps::new(0., SCROLL_GUTTER, 12., 0.))
                        .maybe_child(supported_section(sources, pick_folder))
                        .into_element(),
                }),
        )
        .into_element()
}

/// "Choose your launcher's folder": a way onward rather than a launcher,
/// so a slim row in the column's width, with what went wrong last time
pub(crate) fn folder_action(on_press: EventHandler<()>, error: Option<String>) -> Element {
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(8.)
        .child(
            rect()
                .width(Size::fill())
                .height(Size::px(if onboarding_dense() { 64. } else { 72. }))
                .child(
                    PickCard {
                        logo: PickLogo::Icon(IconType::Folder),
                        title: t("oneclient.onboarding.import.more.folder.title").to_string(),
                        meta: t("oneclient.onboarding.import.more.folder.description").to_string(),
                        active: false,
                        badge: None,
                        ghost: true,
                        disabled: false,
                        on_press,
                    }
                    .slim(),
                ),
        )
        .maybe_child(error.map(|text| {
            FolderAlert {
                text: text.clone(),
                key: DiffKey::from(&text),
            }
            .into_element()
        }))
        .into_element()
}

/// What went wrong with the folder just picked. It takes keyboard focus as
/// it appears (a new message appears anew), so the player hears it and
/// can go on from it
#[derive(PartialEq)]
struct FolderAlert {
    text: String,
    key: DiffKey,
}

impl KeyExt for FolderAlert {
    fn key_mut(&mut self) -> &mut DiffKey {
        &mut self.key
    }
}

impl Component for FolderAlert {
    fn render(&self) -> impl IntoElement {
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        error_notice(self.text.clone())
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_auto_focus(true)
            .a11y_alt(self.text.clone())
            .maybe(focus() == Focus::Keyboard, |el| {
                el.border(super::frame::focus_ring())
            })
    }

    fn render_key(&self) -> DiffKey {
        self.key.clone().or(self.default_key())
    }
}

/// What went wrong, in a red-edged box so it is seen where it appears
pub(crate) fn error_notice(text: String) -> Rect {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(10.)
        .padding(Gaps::new_symmetric(9., 14.))
        .corner_radius(rounded(10.))
        .background(colors::danger().with_a(22))
        .border(
            border_all_color(1., colors::danger().with_a(110)).alignment(BorderAlignment::Inner),
        )
        .a11y_role(AccessibilityRole::Alert)
        .child(
            Icon::new(IconType::AlertCircle)
                .size(15.)
                .color(colors::danger()),
        )
        .child(
            label()
                .text(text)
                .font_size(text_size(12.5))
                .width(Size::flex(1.))
                .color(colors::fg_primary()),
        )
}

/// The launchers OneClient reads that were not found on this PC, by name,
/// so a player can find theirs at a glance
pub(crate) fn missing_launchers(sources: &[ExternalDetection]) -> Vec<ExternalLauncher> {
    let mut missing: Vec<ExternalLauncher> = ExternalLauncher::ALL
        .iter()
        .copied()
        .filter(|l| !sources.iter().any(|d| d.launcher == *l))
        .collect();
    missing.sort_by_key(|l| l.display_name().to_lowercase());
    missing
}

/// Three across, two on narrow windows so launcher names fit
fn supported_columns() -> usize {
    if onboarding_compact() { 2 } else { 3 }
}

/// The supported launchers that were not found, so a player can see theirs
/// is supported before pointing at its folder. Pressing one opens the
/// folder picker
pub(crate) fn supported_section(
    sources: &[ExternalDetection],
    on_pick: EventHandler<Option<ExternalLauncher>>,
) -> Option<Element> {
    let missing = missing_launchers(sources);
    if missing.is_empty() {
        return None;
    }

    let per_row = supported_columns();
    let rows: Vec<Element> = missing
        .chunks(per_row)
        .map(|chunk| {
            let mut line = rect()
                .horizontal()
                .width(Size::fill())
                .height(Size::px(SUPPORTED_TILE_H))
                .content(Content::Flex)
                .spacing(SUPPORTED_GAP);
            for launcher in chunk {
                line = line.child(rect().width(Size::flex(1.)).height(Size::fill()).child(
                    SupportedTile {
                        launcher: *launcher,
                        on_press: on_pick.clone(),
                    },
                ));
            }
            // A short last row keeps the columns of the rows above
            for _ in chunk.len()..per_row {
                line = line.child(rect().width(Size::flex(1.)));
            }
            line.into_element()
        })
        .collect();

    Some(
        rect()
            .vertical()
            .width(Size::fill())
            .spacing(SUPPORTED_GAP)
            .padding(Gaps::new_all(SUPPORTED_PAD))
            .corner_radius(rounded(16.))
            .background(colors::component_bg())
            .border(
                border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner),
            )
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .spacing(2.)
                    .padding(Gaps::new(4., 8., 6., 8.))
                    .child(
                        label()
                            .text(t("oneclient.onboarding.import.more.supported.title"))
                            .font_size(text_size(14.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        label()
                            .text(t("oneclient.onboarding.import.more.supported.description"))
                            .font_size(text_size(12.5))
                            .max_lines(2)
                            .width(Size::fill())
                            .color(colors::fg_secondary_readable()),
                    ),
            )
            .children(rows)
            .into_element(),
    )
}

/// A supported launcher that was not found: picking it asks for its folder
#[derive(PartialEq)]
struct SupportedTile {
    launcher: ExternalLauncher,
    on_press: EventHandler<Option<ExternalLauncher>>,
}

impl Component for SupportedTile {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let on_press = self.on_press.clone();
        let launcher = self.launcher;
        let hovered = *hovering.read();

        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(10.)
            .padding(Gaps::new_symmetric(0., 8.))
            .corner_radius(rounded(10.))
            .background(if hovered {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .border(
                border_all_color(
                    1.,
                    if hovered {
                        colors::component_border_hover()
                    } else {
                        Color::TRANSPARENT
                    },
                )
                .alignment(BorderAlignment::Inner),
            )
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |_| on_press.call(Some(launcher)))
            .child(logo_tile(launcher_logo(self.launcher, 18.), 28.))
            .child(
                label()
                    .text(self.launcher.display_name())
                    .font_size(text_size(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .width(Size::flex(1.))
                    .color(colors::fg_primary()),
            )
            .child(Icon::new(IconType::Folder).size(15.).color(if hovered {
                colors::fg_primary()
            } else {
                colors::fg_secondary()
            }))
    }
}

#[derive(PartialEq, Clone, Copy)]
pub(crate) enum PickLogo {
    Launcher(ExternalLauncher),
    Icon(IconType),
}

/// One choice on the "where are you coming from" pages. Pressing it goes
/// on at once; the one Next would go into is highlighted
#[derive(PartialEq)]
pub(crate) struct PickCard {
    pub(crate) logo: PickLogo,
    pub(crate) title: String,
    pub(crate) meta: String,
    pub(crate) active: bool,
    pub(crate) badge: Option<String>,
    /// A way onward rather than a launcher: drawn quieter
    pub(crate) ghost: bool,
    /// Found but unreadable: shown, not pickable
    pub(crate) disabled: bool,
    pub(crate) on_press: EventHandler<()>,
}

impl PickCard {
    /// Always one line, whatever the window: for actions that sit under a
    /// grid rather than in it
    pub(crate) fn slim(self) -> SlimPickCard {
        SlimPickCard(self)
    }
}

#[derive(PartialEq)]
pub(crate) struct SlimPickCard(PickCard);

impl Component for SlimPickCard {
    fn render(&self) -> impl IntoElement {
        let hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        pick_card(&self.0, hovering, true, a11y_id, focus())
    }
}

impl Component for PickCard {
    fn render(&self) -> impl IntoElement {
        let hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        pick_card(
            self,
            hovering,
            grid_card_height() == SLIM_CARD_HEIGHT,
            a11y_id,
            focus(),
        )
    }
}

fn pick_card(
    card_data: &PickCard,
    mut hovering: State<bool>,
    one_line: bool,
    a11y_id: AccessibilityId,
    focus: Focus,
) -> Rect {
    let on_press = card_data.on_press.clone();
    let hovered = *hovering.read() && !card_data.disabled;
    let (bg, border) = if card_data.active {
        (colors::brand().with_a(36), colors::brand())
    } else if hovered {
        (
            colors::component_bg_hover(),
            colors::component_border_hover(),
        )
    } else if card_data.ghost {
        (Color::TRANSPARENT, colors::component_border())
    } else {
        (colors::component_bg(), colors::component_border())
    };
    let logo = match card_data.logo {
        PickLogo::Launcher(launcher) => launcher_logo(launcher, if one_line { 26. } else { 34. }),
        PickLogo::Icon(icon) => Icon::new(icon)
            .size(if one_line { 18. } else { 22. })
            .color(colors::fg_primary())
            .into_element(),
    };
    let badge = |badge: String| {
        rect()
            .padding(Gaps::new_symmetric(3., 9.))
            .corner_radius(rounded(999.))
            .background(colors::brand().with_a(56))
            .child(
                label()
                    .text(badge)
                    .font_size(text_size(11.))
                    .font_weight(FontWeight::MEDIUM)
                    .max_lines(1)
                    .color(colors::fg_primary()),
            )
            .into_element()
    };

    let mut card = rect()
        .width(Size::fill())
        .height(Size::fill())
        .content(Content::Flex)
        .corner_radius(rounded(if one_line { 14. } else { 16. }))
        .background(bg)
        .border(border_all_color(1.5, border).alignment(BorderAlignment::Inner))
        .border(keyboard_ring(focus))
        .a11y_id(a11y_id)
        .a11y_focusable(!card_data.disabled)
        .a11y_role(AccessibilityRole::Button);
    if card_data.disabled {
        card = card.opacity(0.55).cursor(CursorIcon::NotAllowed);
    } else {
        card = card
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |_| on_press.call(()));
    }

    if one_line {
        return card
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_symmetric(0., 14.))
            .child(logo_tile(logo, 42.))
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.))
                    .spacing(2.)
                    .child(
                        rect()
                            .horizontal()
                            .width(Size::fill())
                            .content(Content::Flex)
                            .cross_align(Alignment::Center)
                            .spacing(8.)
                            .child(
                                label()
                                    .text(card_data.title.clone())
                                    .font_size(text_size(14.))
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .max_lines(1)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .color(colors::fg_primary()),
                            )
                            .maybe_child(card_data.badge.clone().map(badge)),
                    )
                    .child(
                        label()
                            .text(card_data.meta.clone())
                            .font_size(text_size(12.))
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::fill())
                            .color(colors::fg_secondary_readable()),
                    ),
            )
            .child(chevron(hovered || card_data.active));
    }

    card.vertical()
        .padding(Gaps::new_all(18.))
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .content(Content::Flex)
                .cross_align(Alignment::Start)
                .spacing(8.)
                .child(rect().width(Size::flex(1.)).child(logo_tile(logo, 52.)))
                .maybe_child(card_data.badge.clone().map(badge))
                .child(chevron(hovered || card_data.active)),
        )
        .child(rect().height(Size::flex(1.)))
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .spacing(3.)
                .child(
                    label()
                        .text(card_data.title.clone())
                        .font_size(text_size(17.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis)
                        .width(Size::fill())
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(card_data.meta.clone())
                        .font_size(text_size(12.))
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis)
                        .width(Size::fill())
                        .color(colors::fg_secondary_readable()),
                ),
        )
}

/// Every choice here goes on at once, so each ends in a chevron
fn chevron(strong: bool) -> Element {
    rect()
        .center()
        .width(Size::px(20.))
        .height(Size::px(20.))
        .child(
            Icon::new(IconType::ChevronRight)
                .size(18.)
                .color(if strong {
                    colors::fg_primary()
                } else {
                    colors::fg_secondary()
                }),
        )
        .into_element()
}

/// Not importing anything: under an "or" rule, a card in the same style as
/// the launchers, so it is a real answer and clearly a separate one
#[derive(PartialEq)]
pub(crate) struct FreshChoice {
    /// It was the answer last time
    pub(crate) active: bool,
    pub(crate) on_press: EventHandler<()>,
}

impl Component for FreshChoice {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let on_press = self.on_press.clone();
        let hovered = *hovering.read();
        let compact = onboarding_dense();
        let (bg, border) = if self.active {
            (colors::brand().with_a(36), colors::brand())
        } else if hovered {
            (
                colors::component_bg_hover(),
                colors::component_border_hover(),
            )
        } else {
            (colors::component_bg(), colors::component_border())
        };
        let rule = || {
            rect()
                .width(Size::flex(1.))
                .height(Size::px(1.))
                .background(colors::component_border())
                .into_element()
        };

        rect()
            .vertical()
            .width(Size::fill())
            .spacing(if compact { 12. } else { 18. })
            .padding(Gaps::new(if compact { 4. } else { 12. }, 0., 0., 0.))
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .content(Content::Flex)
                    .cross_align(Alignment::Center)
                    .spacing(16.)
                    .child(rule())
                    .child(
                        label()
                            .text(t("oneclient.onboarding.import.source.or"))
                            .font_size(text_size(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(colors::fg_secondary_readable()),
                    )
                    .child(rule()),
            )
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .main_align(Alignment::Center)
                    .child(
                        rect()
                            .horizontal()
                            .width(if onboarding_compact() {
                                Size::fill()
                            } else {
                                Size::percent(50.)
                            })
                            .height(Size::px(if compact { 64. } else { 80. }))
                            .content(Content::Flex)
                            .cross_align(Alignment::Center)
                            // The launcher cards' own insets, so the logos and names line up
                            .spacing(if compact { 12. } else { 14. })
                            .padding(Gaps::new_symmetric(0., if compact { 14. } else { 18. }))
                            .corner_radius(rounded(16.))
                            .background(bg)
                            .border(
                                border_all_color(1.5, border).alignment(BorderAlignment::Inner),
                            )
                            .border(keyboard_ring(focus()))
                            .a11y_id(a11y_id)
                            .a11y_focusable(true)
                            .a11y_role(AccessibilityRole::Button)
                            .cursor(CursorIcon::Pointer)
                            .on_pointer_enter(move |_| hovering.set(true))
                            .on_pointer_leave(move |_| hovering.set(false))
                            .on_press(move |_| on_press.call(()))
                            .child(logo_tile(
                                Icon::new(IconType::IconLogo)
                                    .size(if compact { 18. } else { 22. })
                                    .color(colors::fg_primary())
                                    .into_element(),
                                if compact { 42. } else { 48. },
                            ))
                            .child(
                                rect()
                                    .vertical()
                                    .width(Size::flex(1.))
                                    .spacing(3.)
                                    .child(
                                        label()
                                            .text(t("oneclient.onboarding.import.source.fresh.title"))
                                            .font_size(text_size(if compact { 14. } else { 17. }))
                                            .font_weight(FontWeight::SEMI_BOLD)
                                            .max_lines(1)
                                            .color(colors::fg_primary()),
                                    )
                                    .child(
                                        label()
                                            .text(t(
                                                "oneclient.onboarding.import.source.fresh.description",
                                            ))
                                            .font_size(text_size(12.))
                                            .max_lines(1)
                                            .text_overflow(TextOverflow::Ellipsis)
                                            .width(Size::fill())
                                            .color(colors::fg_secondary_readable()),
                                    ),
                            )
                            .child(chevron(hovered || self.active)),
                    ),
            )
    }
}

/// What a folder the player picked turned out to be
#[derive(Debug)]
pub(crate) enum FolderPick {
    /// A launcher install with something that can come over
    Usable(ExternalDetection),
    /// Not a launcher OneClient reads
    NotLauncher,
    /// Another launcher's install than the one the player named
    OtherLauncher(ExternalLauncher),
    /// It could not be read
    Unreadable,
    /// The launcher's, with no instances in it
    Empty(ExternalLauncher),
    /// The launcher's, but none of its instances can come over
    UnsupportedOnly(ExternalLauncher),
}

/// Sorts out a picked folder before anything changes: it must be the
/// launcher named (when one was), readable, and hold something that can
/// come over
pub(crate) fn check_folder<E>(
    found: Result<Option<ExternalDetection>, E>,
    wanted: Option<ExternalLauncher>,
) -> FolderPick {
    let detection = match found {
        Ok(Some(detection)) => detection,
        Ok(None) => return FolderPick::NotLauncher,
        Err(_) => return FolderPick::Unreadable,
    };
    if wanted.is_some_and(|wanted| wanted != detection.launcher) {
        return FolderPick::OtherLauncher(detection.launcher);
    }
    if detection.problem.is_some() {
        return FolderPick::Unreadable;
    }
    if detection.instances.is_empty() {
        return FolderPick::Empty(detection.launcher);
    }
    if !detection.instances.iter().any(importable) {
        return FolderPick::UnsupportedOnly(detection.launcher);
    }
    FolderPick::Usable(detection)
}

/// What the alert under the folder button says about `pick`; nothing for a
/// usable one
pub(crate) fn folder_message(
    pick: &FolderPick,
    wanted: Option<ExternalLauncher>,
) -> Option<String> {
    Some(match pick {
        FolderPick::Usable(_) => return None,
        FolderPick::NotLauncher => match wanted {
            Some(launcher) => tf(
                "oneclient.onboarding.import.more.folder.not_it",
                &[&launcher.display_name()],
            ),
            None => t("oneclient.onboarding.import.more.folder.unknown").to_string(),
        },
        FolderPick::OtherLauncher(found) => {
            let wanted = wanted.map(|l| l.display_name()).unwrap_or_default();
            tf(
                "oneclient.onboarding.import.more.folder.other_launcher",
                &[&found.display_name(), &wanted, &wanted],
            )
        }
        FolderPick::Unreadable => {
            t("oneclient.onboarding.import.more.folder.unreadable").to_string()
        }
        FolderPick::Empty(launcher) => tf(
            "oneclient.onboarding.import.more.folder.empty",
            &[&launcher.display_name()],
        ),
        FolderPick::UnsupportedOnly(launcher) => tf(
            "oneclient.onboarding.import.more.folder.unsupported_only",
            &[&launcher.display_name()],
        ),
    })
}

/// Reads a launcher install the player picked. A usable one joins the list
/// and starts its screens; anything else is said in the alert under the
/// button, and nothing about the plan changes
pub(crate) fn pick_launcher_folder(
    mut extra: State<Vec<ExternalDetection>>,
    listed: Vec<ExternalDetection>,
    starter: Starter,
    on: Stage,
    wanted: Option<ExternalLauncher>,
) {
    let mut error = starter.folder_error;
    // A new pick starts without the last one's message
    error.set_if_modified(None);
    let title = match wanted {
        Some(launcher) => tf(
            "oneclient.onboarding.import.more.folder.dialog",
            &[&launcher.display_name()],
        ),
        None => t("oneclient.clusters.instance.import.dialog.title").to_string(),
    };
    spawn(async move {
        let Some(handle) = rfd::AsyncFileDialog::new()
            .set_title(title)
            .pick_folder()
            .await
        else {
            return;
        };
        let root = handle.path().to_path_buf();
        let found = crate::launcher::off_ui(detect_external_folder(root)).await;
        let pick = check_folder(found, wanted);
        if let Some(message) = folder_message(&pick, wanted) {
            error.set(Some(message));
            return;
        }
        let FolderPick::Usable(detection) = pick else {
            return;
        };
        // The same install picked by hand is the one already listed
        let known = listed.iter().find(|d| d.covers(&detection)).cloned();
        let detection = match known {
            Some(known) => known,
            None => {
                extra.write().push(detection.clone());
                detection
            }
        };
        starter.start(&detection, on);
    });
}

pub(crate) fn logo_tile(logo: Element, size: f32) -> Element {
    rect()
        .center()
        .width(Size::px(size))
        .height(Size::px(size))
        .corner_radius(rounded(size * 0.26))
        .background(colors::page_elevated())
        .border(border_all_color(1., colors::component_border()))
        .child(logo)
        .into_element()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use oneclient_common::domain::GameLoader;
    use oneclient_core::ExternalInstance;

    use super::*;

    #[test]
    fn source_card_uses_the_current_action_even_when_its_label_is_unchanged() {
        use std::{cell::Cell, rc::Rc, time::Duration};
        fn app() -> impl IntoElement {
            let action = use_consume::<Rc<Cell<usize>>>();
            let mut phase = use_state(|| 0usize);
            let i = *phase.read();
            let card = PickCard {
                logo: PickLogo::Launcher(ExternalLauncher::Prism),
                title: "Prism Launcher".into(),
                meta: "1 instance".into(),
                active: i == 3,
                badge: None,
                ghost: false,
                disabled: i == 2,
                on_press: (move |()| action.set(i)).into(),
            };
            rect()
                .width(Size::fill())
                .height(Size::fill())
                .vertical()
                .child(
                    rect()
                        .width(Size::fill())
                        .height(Size::px(36.))
                        .on_press(move |_| phase.set(i + 1)),
                )
                .child(FadedScroll {
                    content: rect()
                        .width(Size::fill())
                        .height(Size::px(76.))
                        .child(card.slim())
                        .into_element(),
                })
        }
        let (mut runner, result) = freya_testing::TestingRunner::new(
            app,
            Size2D::new(480., 240.),
            |runner| runner.provide_root_context(|| Rc::new(Cell::new(99usize))),
            1.,
        );
        runner.poll_n(Duration::ZERO, 5);
        // Same label with a new action, then disabled, then selected.
        for (i, expected) in [0, 1, 1, 3].into_iter().enumerate() {
            if i > 0 {
                runner.click_cursor((32., 12.));
                runner.poll_n(Duration::ZERO, 5);
            }
            runner.click_cursor((60., 67.));
            runner.poll_n(Duration::ZERO, 5);
            assert_eq!(result.get(), expected, "phase {i}");
        }
    }

    #[test]
    fn two_launcher_rows_fit_above_start_fresh_at_default_size() {
        let available = 451.;
        let fresh_and_spacing = 2. + GRID_GAP * 2. + 12. + 19. + 18. + 80. + 12.;
        assert!(2. * card_height(800., false) + fresh_and_spacing <= available);
        assert_eq!(card_height(600., true), 76.);
        assert_eq!(card_height(720., false), 76.);
        assert_eq!(card_height(980., false), 152.);
    }

    fn instance(launcher: ExternalLauncher, unsupported: bool) -> ExternalInstance {
        ExternalInstance {
            launcher,
            id: "a".into(),
            name: "a".into(),
            game_dir: PathBuf::from("x/a"),
            mc_version: "1.21.4".into(),
            loader: GameLoader::Fabric,
            loader_version: None,
            icon: None,
            notes: None,
            groups: Vec::new(),
            played_secs: 0,
            settings: Default::default(),
            linked_pack: None,
            unsupported_loader: unsupported.then(|| "LiteLoader".to_string()),
            skipped_parts: Vec::new(),
            layout: Default::default(),
            hints: Default::default(),
        }
    }

    fn found(launcher: ExternalLauncher, instances: Vec<ExternalInstance>) -> ExternalDetection {
        ExternalDetection {
            launcher,
            root: PathBuf::from("x"),
            instances,
            problem: None,
        }
    }

    type Found = Result<Option<ExternalDetection>, ()>;

    #[test]
    fn a_named_folder_pick_only_opens_that_launcher_with_something_to_bring() {
        use ExternalLauncher::{CurseForge, Prism};
        let prism = found(Prism, vec![instance(Prism, false)]);

        // Prism's folder from CurseForge's row: said, not opened
        let pick = check_folder::<()>(Ok(Some(prism.clone())), Some(CurseForge));
        assert!(matches!(pick, FolderPick::OtherLauncher(Prism)));
        let said = folder_message(&pick, Some(CurseForge)).unwrap();
        assert!(said.contains("Prism Launcher") && said.contains("CurseForge"));
        // The generic picker takes any launcher it reads
        assert!(matches!(
            check_folder::<()>(Ok(Some(prism.clone())), None),
            FolderPick::Usable(_)
        ));
        assert!(matches!(
            check_folder::<()>(Ok(Some(prism)), Some(Prism)),
            FolderPick::Usable(_)
        ));

        // Only instances that can't come over: nothing to open
        let odd = found(CurseForge, vec![instance(CurseForge, true)]);
        let pick = check_folder::<()>(Ok(Some(odd)), Some(CurseForge));
        assert!(matches!(pick, FolderPick::UnsupportedOnly(CurseForge)));
        assert!(folder_message(&pick, Some(CurseForge)).is_some());

        // Empty, unreadable, unknown
        let pick = check_folder::<()>(Ok(Some(found(CurseForge, Vec::new()))), None);
        assert!(matches!(pick, FolderPick::Empty(CurseForge)));
        let mut broken = found(CurseForge, vec![instance(CurseForge, false)]);
        broken.problem = Some("denied".into());
        assert!(matches!(
            check_folder::<()>(Ok(Some(broken)), None),
            FolderPick::Unreadable
        ));
        let failed: Found = Err(());
        assert!(matches!(check_folder(failed, None), FolderPick::Unreadable));
        let pick = check_folder::<()>(Ok(None), None);
        assert!(matches!(pick, FolderPick::NotLauncher));
        assert!(folder_message(&pick, None).is_some());
    }

    #[test]
    fn played_last_is_one_install_not_a_whole_launcher() {
        use ExternalLauncher::Prism;
        let mut old = instance(Prism, false);
        old.hints.last_played = Some(100);
        let mut new = instance(Prism, false);
        new.hints.last_played = Some(200);
        let a = found(Prism, vec![old]);
        let mut b = found(Prism, vec![new]);
        b.root = PathBuf::from("y");
        let sources = vec![a.clone(), b.clone()];
        let latest = played_last(&sources).map(source_id);
        assert_eq!(latest, Some(source_id(&b)));
        assert_ne!(latest, Some(source_id(&a)), "its twin is not badged");
    }
}
