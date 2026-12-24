use std::{cell::RefCell, rc::Rc};

use freya::{animation::*, prelude::*, router::*};

use crate::Route;
use crate::components::{Button, Icon, IconType, OverlayPopup};
use crate::i18n::t;
use crate::theme::{NAVBAR_HEIGHT_PX, colors, glass, rounded, rounded_px, text_size};

use super::cluster_shell::{InstanceHeader, route_cluster};
use super::settings_shell::route_tab;
use crate::ui::{border_all_color, divider};

// The navbar controls extend 68 px from the top of the window.
const NAVBAR_CLEARANCE: f32 = 68.;
const ENTER_SHIFT_PX: f32 = 32.;
const FRAME_RADIUS: f32 = 16.;
pub(super) const CONTENT_TOP: f32 = 16.;
pub(super) const PAGE_BACK_HEIGHT: f32 = 30.;
/// Statistics centers its body at this width
const STATISTICS_MAX_WIDTH: f32 = 1060.;

#[derive(Clone, Copy)]
pub(super) struct WorkspaceLayout {
    pub fullscreen: bool,
    /// How far this layout is from the popup (0) towards the full page (1)
    pub presentation: f32,
    pub width: f32,
    pub height: f32,
    pub top: f32,
    pub left: f32,
    pub padding: f32,
    pub header_height: f32,
    pub rail_width: f32,
    pub row_height: f32,
    pub row_gap: f32,
}

impl WorkspaceLayout {
    pub fn current() -> Self {
        let window = *Platform::get().current_window().root_size.read();
        Self::for_size(
            window.width,
            window.height,
            try_consume_context::<WorkspacePresentationMode>()
                .map_or_else(crate::hooks::use_fullscreen_workspaces, |mode| {
                    *mode.0.read()
                }),
        )
    }

    pub fn for_size(width: f32, height: f32, fullscreen: bool) -> Self {
        if fullscreen {
            return Self {
                fullscreen,
                presentation: 1.,
                width,
                height: (height - NAVBAR_HEIGHT_PX - PAGE_BACK_HEIGHT).max(0.),
                top: NAVBAR_HEIGHT_PX + PAGE_BACK_HEIGHT,
                left: 0.,
                padding: page_gutter(width),
                header_height: if width < 1000. { 76. } else { 88. },
                rail_width: (width * 0.20).clamp(176., 225.),
                row_height: if height < 720. { 32. } else { 36. },
                row_gap: 3.,
            };
        }
        let gutter = (16. + (width - 800.) * 0.02).clamp(16., 40.);
        let dialog_width = (width - 2. * gutter).min(1360.);
        // equal space above and below, so the dialog is centered in the window at every size; the top
        // gap still clears the navbar controls
        let dialog_height = (height - 2. * NAVBAR_CLEARANCE).min(960.);
        let padding_t = ((dialog_width - 760.) / 600.).clamp(0., 1.);
        let header_t = ((height - 600.) / 500.).clamp(0., 1.);
        let rail_t = ((height - 700.) / 300.).clamp(0., 1.);
        Self {
            fullscreen,
            presentation: 0.,
            width: dialog_width,
            height: dialog_height,
            top: (height - dialog_height) / 2.,
            left: (width - dialog_width) / 2.,
            padding: ((16. + 8. * padding_t) / 4.).round() * 4.,
            // tall enough for the instance header's 40 px cover and two-line name to breathe
            header_height: 64. + 8. * header_t,
            rail_width: (0.17 * dialog_width).clamp(196., 224.),
            row_height: (32. + 4. * rail_t).round(),
            row_gap: 2. + 2. * rail_t,
        }
    }

    pub(super) fn pane_gap(self) -> f32 {
        super::workspace_rail::rail_gap(self) + super::workspace_rail::pane_slide_space(self)
    }

    /// The page keeps both outer gutters and shares the inner gap with the rail scrollbar.
    pub fn pane_width(self) -> f32 {
        (self.width - 2. * self.padding - self.rail_width - self.pane_gap()).max(0.)
    }

    /// The page area below the header: CONTENT_TOP above, P below
    pub fn pane_height(self) -> f32 {
        (self.height - self.header_height - 1. - CONTENT_TOP - self.padding).max(0.)
    }

    pub(super) fn header(self) -> Rect {
        rect()
            .horizontal()
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .width(Size::fill())
            .height(Size::px(self.header_height))
            .padding(Gaps::new_symmetric(0., self.padding))
    }
}

#[derive(Clone, Copy)]
pub(super) struct WorkspaceFrame {
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    fullscreen_amount: f32,
}

impl WorkspaceFrame {
    pub(super) fn at(window_width: f32, window_height: f32, fullscreen_amount: f32) -> Self {
        let popup = WorkspaceLayout::for_size(window_width, window_height, false);
        let interpolate = |popup, page| popup + (page - popup) * fullscreen_amount;
        Self {
            left: interpolate(popup.left, 0.),
            top: interpolate(popup.top, NAVBAR_HEIGHT_PX),
            width: interpolate(popup.width, window_width).max(0.),
            height: interpolate(popup.height, window_height - NAVBAR_HEIGHT_PX).max(0.),
            fullscreen_amount,
        }
    }

    fn with_navbar(self) -> Self {
        // Extend the glass itself to the top of the window. A separate tint above
        // the frame leaves the lens's top contour visible across the navbar seam.
        let extension = self.top * self.fullscreen_amount;
        Self {
            top: self.top - extension,
            height: self.height + extension,
            ..self
        }
    }

    fn position(self) -> Position {
        Position::new_global().left(self.left).top(self.top)
    }

    pub(super) fn surface(self) -> Rect {
        let popup_amount = 1. - self.fullscreen_amount;
        let radius = FRAME_RADIUS * popup_amount;
        let theme = colors::active_theme();
        let surface = rect()
            .width(Size::px(self.width))
            .height(Size::px(self.height))
            .corner_radius(rounded(radius))
            .overflow(Overflow::Clip);
        let surface = if theme.liquid_glass {
            let page = colors::page().with_a(if theme.colors.light { 188 } else { 180 });
            let popup = colors::page_elevated().with_a(if theme.colors.light { 198 } else { 188 });
            let fill = colors::interpolate(popup, page, self.fullscreen_amount);
            glass::workspace_panel(surface, &theme, rounded_px(radius), fill)
        } else {
            surface.background(solid_surface(self.fullscreen_amount))
        };
        surface.maybe(popup_amount > 0., |surface| {
            let border = colors::component_border();
            surface
                .shadow(Shadow::from((
                    0.,
                    10.,
                    32.,
                    0.,
                    Color::from_argb((110. * popup_amount) as u8, 0, 0, 0),
                )))
                .border(
                    border_all_color(
                        1.,
                        border.with_a((f32::from(border.a()) * popup_amount).round() as u8),
                    )
                    .alignment(BorderAlignment::Inner),
                )
        })
    }
}

/// The opaque surface color partway between the popup and the page. Fades drawn
/// over the surface use it too, so they never change color halfway.
pub(super) fn solid_surface(amount: f32) -> Color {
    colors::interpolate(colors::page_elevated(), colors::page(), amount)
}

fn smoothstep(value: f32) -> f32 {
    value * value * (3. - 2. * value)
}

// Everything the two presentations share moves continuously. Chrome that only
// one of them has, such as Close or the page's Back, fades over the half nearest
// to it, so nothing that stays on screen ever fades out and back in.
pub(super) fn popup_chrome_opacity(amount: f32) -> f32 {
    smoothstep((1. - 2. * amount).clamp(0., 1.))
}

pub(super) fn page_chrome_opacity(amount: f32) -> f32 {
    popup_chrome_opacity(1. - amount)
}

#[derive(Clone, Copy)]
pub(super) struct WorkspaceProgress(pub State<f32>);

// The navbar is a sibling of the outlet. Follow the displayed layout, since
// the saved preference changes before the panel reaches the navbar.
#[derive(Clone, Copy)]
pub(crate) struct DisplayedWorkspace(pub State<f32>);

pub(super) fn render_full_page(preferred: bool, presentation: Option<f32>) -> bool {
    presentation.map_or(preferred, |amount| amount >= 0.5)
}

/// Whether the workspace is a page rather than a modal popup. The popup's
/// structure can draw every in-between state, so it stays until the motion ends.
pub(super) fn page_structure(preferred: bool, presentation: Option<f32>) -> bool {
    preferred && presentation.is_none()
}

pub(super) fn use_workspace_presentation_motion(
    route: &Route,
    fullscreen: bool,
    enabled: bool,
) -> Option<f32> {
    let target: f32 = if fullscreen { 1. } else { 0. };
    // Switching pages inside the open workspace must not cut the motion short
    let workspace = WorkspaceDialog::for_route(route);
    let previous = use_hook(|| Rc::new(RefCell::new((workspace, target))));
    let previous_frame = previous.clone();
    let motion = use_animation_with_dependencies(
        &(workspace, target, enabled),
        move |conf, (workspace, target, enabled)| {
            let previous = previous_frame.borrow();
            let interpolate = *enabled && previous.0 == *workspace && previous.1 != *target;
            conf.on_creation(OnCreation::Finish);
            conf.on_change(if interpolate {
                OnChange::Rerun
            } else {
                OnChange::Finish
            });
            let start = if interpolate { previous.1 } else { *target };
            AnimNum::new(start, *target)
                .time((340. * (start - target).abs()).round().max(1.) as u64)
                .function(Function::Linear)
        },
    );
    // Keep time linear so a reversal retraces the same path at the same speed.
    // Ease geometry once, without compressing the layout swap into a single frame.
    let progress = motion.read().value().clamp(0., 1.);
    *previous.borrow_mut() = (workspace, progress);
    (enabled && progress != target).then(|| smoothstep(progress))
}

pub(crate) fn page_gutter(width: f32) -> f32 {
    (width * 0.03).clamp(24., 40.)
}

pub(super) fn close_button() -> Button {
    let origin = use_app_page();
    Button::new()
        .ghost()
        .icon()
        .width(Size::px(32.))
        .height(Size::px(32.))
        .alt(t("oneclient.layout.workspace.close"))
        .tooltip(t("oneclient.common.close"))
        .on_press(move |_| dismiss(&origin))
        .child(Icon::new(IconType::XClose).size(16.))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkspaceDialog {
    Instance,
    Settings,
    Statistics,
}

impl WorkspaceDialog {
    pub(super) fn for_route(route: &Route) -> Option<Self> {
        Some(match route {
            Route::Browser {
                in_instance: true, ..
            }
            | Route::BrowserPackage {
                in_instance: true, ..
            } => Self::Instance,
            Route::Stats {} => Self::Statistics,
            route if route_cluster(route).is_some() => Self::Instance,
            route if route_tab(route).is_some() => Self::Settings,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy)]
struct AppPage(State<Option<Route>>);

// Review Terms temporarily unmounts AppShell. Keep the opener alongside
// BackTrail so returning to Settings still dismisses to the same page.
pub(super) fn use_provide_app_page() {
    use_provide_context(|| AppPage(State::create(None)));
}

fn page_for_route(route: &Route, previous: Option<&Route>) -> Route {
    match WorkspaceDialog::for_route(route) {
        None => route.clone(),
        Some(workspace) => previous.cloned().unwrap_or(match workspace {
            WorkspaceDialog::Instance => Route::Clusters {},
            _ => Route::Home {},
        }),
    }
}

pub(super) fn use_page_for_route(route: &Route) -> Route {
    let AppPage(mut page) = consume_context();
    let origin = page_for_route(route, page.peek().as_ref());
    page.set_if_modified(Some(origin.clone()));
    origin
}

pub(crate) fn use_app_page() -> Route {
    consume_context::<AppPage>()
        .0
        .read()
        .clone()
        .unwrap_or(Route::Home {})
}

/// Render a specific route at this outlet level so a dialog can leave its originating page mounted.
#[derive(PartialEq)]
pub(super) struct RoutedPage {
    pub route: Route,
    pub covered: bool,
}

impl Component for RoutedPage {
    fn render(&self) -> impl IntoElement {
        let mut coverage = use_state(|| self.covered);
        coverage.set_if_modified(self.covered);
        use_provide_context(|| CoveredPage(coverage));
        self.route.render(use_outlet_context::<Route>().level())
    }
}

/// The originating page remains visible through the workspace glass but its search
/// field should not receive keyboard shortcuts until the workspace closes.
#[derive(Clone, Copy)]
pub(crate) struct CoveredPage(pub State<bool>);

#[derive(PartialEq)]
pub(super) struct WorkspaceSurface {
    pub(super) route: Route,
    pub(super) origin: Route,
    pub(super) presentation: Option<f32>,
    pub(super) fullscreen: bool,
    /// The resting page structure, see [`page_structure`]
    pub(super) page_mode: bool,
    pub(super) back_title: String,
    pub(super) content_dy: f32,
    pub(super) content_opacity: f32,
}

/// Where toasts start: below the open workspace's header, so they never cover Close or Launch
pub(crate) fn use_toast_top() -> f32 {
    const GAP: f32 = 12.;
    let fullscreen = crate::hooks::use_fullscreen_workspaces();
    if WorkspaceDialog::for_route(&use_route::<Route>()).is_none() {
        return NAVBAR_HEIGHT_PX + GAP;
    }
    let window = *Platform::get().current_window().root_size.read();
    let layout = WorkspaceLayout::for_size(window.width, window.height, fullscreen);
    layout.top + layout.header_height + GAP
}

pub(crate) fn dismiss(origin: &Route) {
    let router = RouterContext::get();
    let kind = || WorkspaceDialog::for_route(&router.current::<Route>());
    let over_instance = kind() != Some(WorkspaceDialog::Instance);
    let mut steps = 0;
    while kind().is_some() && router.can_go_back() {
        router.go_back();
        steps += 1;
        // Settings or Stats opened over an instance closes back onto that instance
        if over_instance && kind() == Some(WorkspaceDialog::Instance) {
            super::BackTrail::get().returned_to(&router.current::<Route>());
            return;
        }
    }
    if router.current::<Route>() != *origin {
        // A shortcut replaced the origin. Replace the oldest workspace entry
        // so Back cannot reopen a nested Browse or package page.
        if steps > 0 && WorkspaceDialog::for_route(&router.current::<Route>()).is_none() {
            router.go_forward();
        }
        super::replace_route(origin.clone());
    }
    super::BackTrail::get().dismissed(origin);
}

/// [`dismiss`] for leaving to another page, which also closes an instance underneath
pub(crate) fn dismiss_all(origin: &Route) {
    dismiss(origin);
    if WorkspaceDialog::for_route(&RouterContext::get().current::<Route>()).is_some() {
        dismiss(origin);
    }
}

#[derive(PartialEq)]
pub(super) struct WorkspacePage {
    pub route: Route,
    pub fullscreen: bool,
}

#[derive(Clone, Copy)]
struct WorkspacePresentationMode(State<bool>);

impl Component for WorkspacePage {
    fn render(&self) -> impl IntoElement {
        let mut mode = use_state(|| self.fullscreen);
        mode.set_if_modified(self.fullscreen);
        use_provide_context(|| WorkspacePresentationMode(mode));
        let window = *Platform::get().current_window().root_size.read();
        let layout = WorkspaceLayout::for_size(window.width, window.height, self.fullscreen);
        let page = RoutedPage {
            route: self.route.clone(),
            covered: false,
        };
        match &self.route {
            Route::Browser {
                cluster_id,
                in_instance: true,
                ..
            }
            | Route::BrowserPackage {
                cluster_id,
                in_instance: true,
                ..
            } => rect()
                .vertical()
                .content(Content::Flex)
                .width(Size::fill())
                .height(Size::fill())
                .child(InstanceHeader {
                    cluster_id: *cluster_id,
                    // A full page already has a labelled Back that closes it
                    show_back: RouterContext::get().can_go_back()
                        && (!self.fullscreen || super::BackTrail::get().previous_is_workspace()),
                })
                .child(divider().maybe(layout.fullscreen, |divider| {
                    divider.margin(Gaps::new_symmetric(0., layout.padding))
                }))
                .child(
                    rect()
                        .width(Size::fill())
                        .height(Size::flex(1.))
                        .child(page),
                )
                .into_element(),
            Route::Stats {} if !layout.fullscreen => statistics(layout, page).into_element(),
            _ => page.into_element(),
        }
    }
}

impl Component for WorkspaceSurface {
    fn render(&self) -> impl IntoElement {
        let window = *Platform::get().current_window().root_size.read();
        let amount = self
            .presentation
            .unwrap_or(if self.fullscreen { 1. } else { 0. });
        let frame = WorkspaceFrame::at(window.width, window.height, amount);
        let backing = frame.with_navbar();
        let close = self.origin.clone();
        let back = close.clone();
        // An ordinary popup plays its entrance once. A page returning to popup
        // mode already has a visible surface and must never replay that entrance.
        // After that the scrim simply follows the frame, lifting as it fills the window.
        let mut entered = use_state(|| false);
        if self.fullscreen || self.presentation.is_some() {
            entered.set_if_modified(true);
        }
        let progress = (*entered.peek()).then_some(1. - amount);
        let body = rect()
            .position(Position::new_absolute().top(frame.top - backing.top))
            .width(Size::px(frame.width))
            .height(Size::px(frame.height))
            .vertical()
            .content(Content::Flex)
            .overflow(Overflow::Clip)
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::px(PAGE_BACK_HEIGHT * amount))
                    .overflow(Overflow::Clip)
                    .opacity(page_chrome_opacity(amount))
                    .horizontal()
                    .cross_align(Alignment::Center)
                    // The button's own padding puts its arrow on the page's left edge
                    .padding(Gaps::new(0., 0., 0., page_gutter(window.width) - 8.))
                    // Invisible controls would still take Tab focus
                    .maybe_child((page_chrome_opacity(amount) > 0.).then(|| {
                        super::app_shell::back_button(&self.back_title, move || dismiss(&back))
                    })),
            )
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.))
                    .overflow(Overflow::Clip)
                    .child(crate::ui::entrance_motion_layer(
                        0.,
                        if self.fullscreen { self.content_dy } else { 0. },
                        if self.fullscreen {
                            self.content_opacity
                        } else {
                            1.
                        },
                        WorkspacePage {
                            route: self.route.clone(),
                            fullscreen: self.fullscreen,
                        },
                    )),
            );
        OverlayPopup::new()
            .page_mode(self.page_mode)
            .under_navbar(frame.top.min(NAVBAR_HEIGHT_PX))
            .overlay_level(7)
            .position(backing.position())
            .enter_shift(if progress.is_some() {
                0.
            } else {
                ENTER_SHIFT_PX
            })
            .intro_progress(progress)
            .on_close(move |()| dismiss(&close))
            .child(
                backing
                    .surface()
                    .on_all_press(|event: Event<PressEventData>| event.stop_propagation())
                    .child(body),
            )
    }
}

fn statistics(layout: WorkspaceLayout, page: RoutedPage) -> Rect {
    rect()
        .vertical()
        .content(Content::Flex)
        .width(Size::fill())
        .height(Size::fill())
        .child(
            layout
                .header()
                .spacing(12.)
                .child(
                    label()
                        .text(t("oneclient.stats.title"))
                        .font_size(text_size(18.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(t("oneclient.stats.description"))
                        .width(Size::flex(1.))
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis)
                        .font_size(text_size(12.))
                        .color(crate::view::app::settings::readable_secondary()),
                )
                .child(close_button()),
        )
        .child(divider())
        .child(
            rect()
                .vertical()
                .width(Size::fill())
                .height(Size::flex(1.))
                .cross_align(Alignment::Center)
                .padding(Gaps::new(
                    CONTENT_TOP,
                    layout.padding,
                    layout.padding,
                    layout.padding,
                ))
                .child(
                    rect()
                        .width(Size::fill())
                        .max_width(Size::px(STATISTICS_MAX_WIDTH))
                        .height(Size::fill())
                        .child(page),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn returning_to_settings_keeps_the_opener_and_direct_entries_have_a_fallback() {
        let origin = Route::Wardrobe {};
        let settings = Route::SettingsLauncher {};
        assert_eq!(page_for_route(&settings, Some(&origin)), origin);
        assert_eq!(page_for_route(&settings, None), Route::Home {});
        assert_eq!(
            page_for_route(&Route::ClusterMods { cluster_id: 1 }, None),
            Route::Clusters {}
        );
        assert_eq!(
            page_for_route(&Route::Home {}, Some(&origin)),
            Route::Home {}
        );
    }

    #[test]
    fn single_presentation_chrome_fades_once_and_never_overlaps() {
        assert_eq!(
            (popup_chrome_opacity(0.), page_chrome_opacity(0.)),
            (1., 0.)
        );
        assert_eq!(
            (popup_chrome_opacity(1.), page_chrome_opacity(1.)),
            (0., 1.)
        );
        let (mut close, mut back) = (1., 0.);
        for tick in 0..=100 {
            let amount = smoothstep(tick as f32 / 100.);
            let (popup, page) = (popup_chrome_opacity(amount), page_chrome_opacity(amount));
            // Monotonic in one direction means a reversal retraces the same fades
            assert!(popup <= close && page >= back);
            assert_eq!(popup * page, 0.);
            assert!((popup - page_chrome_opacity(1. - amount)).abs() < 0.00001);
            (close, back) = (popup, page);
        }
    }

    #[test]
    fn switching_settings_tabs_does_not_cut_the_motion_short() {
        use freya_testing::TestingRunner;
        use std::time::Duration;

        let shown = Rc::new(RefCell::new(None));
        let sample = shown.clone();
        let (mut runner, (mut route, mut fullscreen)) = TestingRunner::new(
            move || {
                let route = consume_context::<State<Route>>().read().clone();
                let fullscreen = *consume_context::<State<bool>>().read();
                *sample.borrow_mut() = use_workspace_presentation_motion(&route, fullscreen, true);
                rect()
            },
            (100., 100.).into(),
            |runner| {
                (
                    runner.provide_root_context(|| State::create(Route::SettingsAppearance {})),
                    runner.provide_root_context(|| State::create(false)),
                )
            },
            1.,
        );
        runner.poll_n(Duration::ZERO, 3);
        assert_eq!(*shown.borrow(), None);

        runner.run_in(|| fullscreen.set(true));
        runner.poll(Duration::from_millis(5), Duration::from_millis(60));
        let before = shown.borrow().expect("the menu should be moving");
        runner.run_in(|| route.set(Route::SettingsJava {}));
        runner.poll_n(Duration::ZERO, 2);
        assert!(shown.borrow().is_some_and(|amount| amount >= before));

        runner.run_in(|| route.set(Route::Home {}));
        runner.run_in(|| fullscreen.set(false));
        runner.poll_n(Duration::ZERO, 2);
        assert_eq!(*shown.borrow(), None);
    }

    #[test]
    fn the_popup_structure_stays_until_the_page_is_at_rest() {
        for amount in [0., 0.25, 0.5, 0.75, 0.999] {
            assert!(!page_structure(true, Some(amount)));
            assert!(!page_structure(false, Some(amount)));
        }
        assert!(page_structure(true, None));
        assert!(!page_structure(false, None));
    }

    #[test]
    fn the_layout_only_changes_once_the_crop_is_halfway_there() {
        assert!(!render_full_page(true, Some(0.)));
        assert!(!render_full_page(true, Some(0.49)));
        assert!(render_full_page(true, Some(0.51)));
        assert!(render_full_page(false, Some(1.)));
        assert!(render_full_page(false, Some(0.51)));
        assert!(!render_full_page(false, Some(0.49)));
        assert!(render_full_page(true, None));
        assert!(!render_full_page(false, None));
    }

    #[test]
    fn full_page_glass_covers_the_navbar_without_moving_the_content_viewport() {
        let halfway = WorkspaceFrame::at(1600., 900., 0.5);
        let backing = halfway.with_navbar();
        assert_eq!(backing.top, halfway.top * 0.5);
        assert_eq!(backing.top + backing.height, halfway.top + halfway.height);
        let full = WorkspaceFrame::at(1600., 900., 1.);
        assert_eq!(full.top, NAVBAR_HEIGHT_PX);
        assert_eq!(full.with_navbar().top, 0.);
        assert_eq!(full.with_navbar().height, 900.);
    }

    #[test]
    fn presentation_frame_interpolates_all_edges_at_compact_and_large_sizes() {
        for (width, height) in [(800., 600.), (2048., 1104.)] {
            let popup = WorkspaceFrame::at(width, height, 0.);
            let halfway = WorkspaceFrame::at(width, height, 0.5);
            let full = WorkspaceFrame::at(width, height, 1.);
            assert_eq!(
                (full.left, full.top, full.width, full.height),
                (0., NAVBAR_HEIGHT_PX, width, height - NAVBAR_HEIGHT_PX)
            );
            for (start, middle, end) in [
                (popup.left, halfway.left, full.left),
                (popup.top, halfway.top, full.top),
                (
                    popup.left + popup.width,
                    halfway.left + halfway.width,
                    full.left + full.width,
                ),
                (
                    popup.top + popup.height,
                    halfway.top + halfway.height,
                    full.top + full.height,
                ),
            ] {
                assert!((middle - (start + end) / 2.).abs() < 0.001);
            }
        }
    }

    #[test]
    fn workspace_frame_follows_window_size_and_is_always_centered() {
        let cases = [
            (800., 600., 768., 464., 68.),
            (1024., 700., 983.04, 564., 68.),
            (1280., 800., 1228.8, 664., 68.),
            (1600., 960., 1360., 824., 68.),
            (2048., 1104., 1360., 960., 72.),
        ];
        for (width, height, expected_width, expected_height, expected_top) in cases {
            let layout = WorkspaceLayout::for_size(width, height, false);
            assert!((layout.width - expected_width).abs() < 0.01);
            assert!((layout.height - expected_height).abs() < 0.01);
            assert!((layout.top - expected_top).abs() < 0.01);
            assert!((width - layout.width - 2. * layout.left).abs() < 0.01);
            // the same gap below as above, and never under the navbar controls
            assert!((height - layout.top - layout.height - layout.top).abs() < 0.01);
            assert!(layout.top >= NAVBAR_CLEARANCE);
        }
        assert!(
            WorkspaceLayout::for_size(1000., 760., false).width
                > WorkspaceLayout::for_size(999., 759., false).width
        );
    }

    #[test]
    fn workspace_padding_header_and_rail_follow_their_size_formulas() {
        let small = WorkspaceLayout::for_size(800., 600., false);
        let middle = WorkspaceLayout::for_size(1280., 850., false);
        let large = WorkspaceLayout::for_size(2048., 1104., false);

        assert_eq!((small.padding, small.rail_width), (16., 196.));
        assert_eq!(middle.padding, 24.);
        assert!((middle.rail_width - 208.896).abs() < 0.01);
        assert_eq!((large.padding, large.rail_width), (24., 224.));
        assert_eq!(WorkspaceLayout::for_size(1024., 700., false).padding, 20.);
        assert_eq!(
            (small.header_height, small.row_height, small.row_gap),
            (64., 32., 2.)
        );
        assert_eq!(
            (middle.header_height, middle.row_height, middle.row_gap),
            (68., 34., 3.)
        );
        assert_eq!(
            (large.header_height, large.row_height, large.row_gap),
            (72., 36., 4.)
        );
    }

    #[test]
    fn pane_follows_the_frame() {
        let small = WorkspaceLayout::for_size(800., 600., false);
        // 768 wide with two 16 px gutters, a 196 px rail and a 10 + 3 px gap.
        // 464 tall with a 64 px header, a divider and 16 px above and below the page.
        assert_eq!(small.pane_width(), 527.);
        assert_eq!(small.pane_height(), 367.);
        let full = WorkspaceLayout::for_size(2048., 1104., false);
        assert_eq!(full.pane_width(), 1071.);
    }

    #[test]
    fn full_page_workspace_uses_available_space_below_the_navbar() {
        for (width, height) in [(800., 600.), (2048., 1104.)] {
            let page = WorkspaceLayout::for_size(width, height, true);
            assert_eq!(page.left, 0.);
            assert_eq!(page.top, NAVBAR_HEIGHT_PX + PAGE_BACK_HEIGHT);
            assert_eq!(page.width, width);
            assert_eq!(page.height, height - page.top);
            let popup = WorkspaceLayout::for_size(width, height, false);
            assert!(page.pane_width() >= popup.pane_width());
            assert!(page.header_height > popup.header_height);
        }
    }

    #[test]
    fn instance_browse_and_package_remain_in_the_workspace() {
        let browse = Route::Browser {
            cluster_id: 42,
            package_type: "mod".into(),
            pick_cluster: false,
            in_instance: true,
        };
        let package = Route::BrowserPackage {
            cluster_id: 42,
            package_type: "mod".into(),
            package_id: "modrinth-example".into(),
            add_to_cluster: false,
            in_instance: true,
        };

        for route in [browse, package] {
            let decoded = route.to_string().parse::<Route>().unwrap();
            assert_eq!(decoded, route);
            assert_eq!(
                WorkspaceDialog::for_route(&decoded),
                Some(WorkspaceDialog::Instance)
            );
        }

        let old_browse = "/app/browser/42/mod?pick_cluster=true"
            .parse::<Route>()
            .unwrap();
        let old_package = "/app/browser/42/mod/package/example?add_to_cluster=false"
            .parse::<Route>()
            .unwrap();
        assert_eq!(WorkspaceDialog::for_route(&old_browse), None);
        assert_eq!(WorkspaceDialog::for_route(&old_package), None);
    }
}
