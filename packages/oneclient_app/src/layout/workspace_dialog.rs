use std::{cell::RefCell, rc::Rc};

use freya::{animation::*, prelude::*, router::*};

use crate::Route;
use crate::components::{Button, Icon, IconType, OverlayPopup};
use crate::i18n::t;
use crate::theme::{NAVBAR_HEIGHT_PX, colors, glass, rounded, rounded_px, text_size};

use super::app_shell::PageBanner;
use super::cluster_shell::{InstanceHeader, route_cluster};
use super::settings_shell::route_tab;
use crate::ui::{border_all_color, divider};

// The navbar controls extend 68 px from the top of the window.
const NAVBAR_CLEARANCE: f32 = 68.;
const ENTER_SHIFT_PX: f32 = 32.;
const FRAME_RADIUS: f32 = 16.;
pub(super) const CONTENT_TOP: f32 = 16.;
pub(super) const PAGE_BACK_HEIGHT: f32 = 30.;
/// Under the Back row on Browse, Versions and the mod pages
pub(crate) const PAGE_TOP_GAP: f32 = 10.;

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

    fn fills_window(self) -> bool {
        self.fullscreen_amount >= 1.
    }

    fn position(self) -> Position {
        Position::new_global().left(self.left).top(self.top)
    }

    pub(super) fn surface(self) -> Rect {
        let popup_amount = 1. - self.fullscreen_amount;
        let radius = FRAME_RADIUS * popup_amount;
        let theme = colors::active_theme();
        // A resize reaches the layout a frame before the window's size, so a full page follows
        // the window itself
        let (width, height) = if self.fills_window() {
            (Size::window_percent(100.), Size::window_percent(100.))
        } else {
            (Size::px(self.width), Size::px(self.height))
        };
        let surface = rect()
            .width(width)
            .height(height)
            .corner_radius(rounded(radius))
            .overflow(Overflow::Clip);
        let surface = if theme.liquid_glass {
            let page = colors::page().with_a(if theme.colors.light { 224 } else { 220 });
            let popup = colors::page_elevated().with_a(if theme.colors.light { 198 } else { 188 });
            let fill = colors::interpolate(popup, page, self.fullscreen_amount);
            glass::workspace_panel(surface, &theme, rounded_px(radius), fill)
        } else {
            surface.background(solid_surface(self.fullscreen_amount))
        };
        // Always in the same slot, so a popup growing into a page never remounts its content
        let banner = (self.fullscreen_amount > 0. && PageBanner::shown()).then_some(PageBanner);
        let surface = surface.child(
            rect()
                .position(Position::new_absolute().left(-self.left).top(-self.top))
                .opacity(self.fullscreen_amount)
                .maybe_child(banner),
        );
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

/// Under the instance header. A full page has the banner there instead, so the line only keeps
/// its slot.
pub(super) fn header_divider(layout: WorkspaceLayout) -> Rect {
    divider().maybe(layout.fullscreen, |divider| divider.opacity(0.))
}

pub(crate) fn page_gutter(width: f32) -> f32 {
    (width * 0.03).clamp(24., 40.)
}

/// The side gutter every full page shares, so Back and the content under it start on one line
pub(crate) fn use_page_gutter() -> f32 {
    page_gutter(Platform::get().current_window().root_size.read().width)
}

/// Back's own slot at the top of a page. The button's padding puts its arrow on the page's left
/// edge
pub(super) fn back_row(gutter: f32) -> Rect {
    rect()
        .width(Size::fill())
        .horizontal()
        .cross_align(Alignment::Center)
        .padding(Gaps::new(0., 0., 0., gutter - 8.))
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
    pub unseen: bool,
}

impl Component for RoutedPage {
    fn render(&self) -> impl IntoElement {
        let mut coverage = use_state(|| self.covered);
        coverage.set_if_modified(self.covered);
        use_provide_context(|| CoveredPage(coverage));
        let mut unseen = use_state(|| self.unseen);
        unseen.set_if_modified(self.unseen);
        use_provide_context(|| UnseenPage(unseen));
        self.route.render(use_outlet_context::<Route>().level())
    }
}

/// The originating page remains visible through the workspace glass but its search
/// field should not receive keyboard shortcuts until the workspace closes.
#[derive(Clone, Copy)]
pub(crate) struct CoveredPage(pub State<bool>);

#[derive(Clone, Copy)]
pub(crate) struct UnseenPage(pub State<bool>);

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

/// Raised while something keeps its own buttons in the window's bottom right corner
#[derive(Clone, Copy)]
struct ToastLift(State<f32>);

pub(super) fn use_provide_toast_lift() {
    let lift = use_state(|| 0f32);
    use_provide_root_context(move || ToastLift(lift));
}

/// Keeps toasts at least `space` above the bottom while the picture viewer calling this is open.
/// `shown` is how far it has faded in: the window buttons turn white with its dark backdrop, not
/// over the light page before it
pub(crate) fn use_lift_toasts(space: f32, shown: f32) {
    let lift = use_hook(try_consume_context::<ToastLift>);
    use_side_effect_with_deps(&(shown >= 0.5), move |&open| {
        if let Some(ToastLift(mut lift)) = lift {
            lift.set_if_modified(if open { space } else { 0. });
        }
    });
    use_drop(move || {
        if let Some(ToastLift(mut lift)) = lift {
            lift.set(0.);
        }
    });
}

/// Whether a dark picture viewer covers the page
pub(crate) fn picture_open() -> bool {
    use_hook(try_consume_context::<ToastLift>).is_some_and(|ToastLift(lift)| *lift.read() > 0.)
}

/// Space under the toasts, so they never cover Close or Launch: on Versions they sit above the
/// panel's Launch button, and over an open picture above its row of buttons.
pub(crate) fn use_toast_bottom() -> f32 {
    const EDGE: f32 = 24.;
    const LAUNCH_ACTIONS: f32 = 112.;
    let stack = crate::components::use_home_stack();
    let lift = use_hook(try_consume_context::<ToastLift>).map_or(0., |lift| *lift.0.read());
    let versions = match use_route::<Route>() {
        Route::Clusters {} => true,
        Route::Home {} => stack.is_some_and(|stack| *stack.on_versions.read()),
        _ => false,
    };
    if versions { LAUNCH_ACTIONS } else { EDGE }.max(lift)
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

fn inner_back_page(route: &Route) -> Option<Route> {
    (instance_depth(route) > 1 && RouterContext::get().can_go_back())
        .then(|| super::BackTrail::get().previous_workspace_page())
        .flatten()
}

pub(super) fn escape_workspace(origin: &Route) {
    let router = RouterContext::get();
    if inner_back_page(&router.current::<Route>()).is_some() {
        router.go_back();
    } else {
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

const PAGE_SLIDE_PX: f32 = 40.;

/// How far into an instance a page is: its tabs, adding content, then one project. 0 elsewhere.
fn instance_depth(route: &Route) -> i8 {
    match route {
        Route::Browser {
            in_instance: true, ..
        } => 2,
        Route::BrowserPackage {
            in_instance: true, ..
        } => 3,
        route if route_cluster(route).is_some() => 1,
        _ => 0,
    }
}

/// The page Back returns to while it stays inside the instance, with its name
fn use_inner_back(route: &Route, fullscreen: bool) -> Option<String> {
    let previous = fullscreen.then(|| inner_back_page(route)).flatten();
    let cluster = crate::hooks::use_cluster(match &previous {
        Some(page) => route_cluster(page).map_or(0, |(id, _)| id),
        None => 0,
    });
    let previous = previous?;
    Some(match cluster {
        Some(cluster) => crate::utils::builtin_oneclient_title(&cluster)
            .unwrap_or_else(|| cluster.display_name()),
        None => previous.title(),
    })
}

impl Component for WorkspacePage {
    fn render(&self) -> impl IntoElement {
        let mut mode = use_state(|| self.fullscreen);
        mode.set_if_modified(self.fullscreen);
        use_provide_context(|| WorkspacePresentationMode(mode));
        let window = *Platform::get().current_window().root_size.read();
        let layout = WorkspaceLayout::for_size(window.width, window.height, self.fullscreen);
        let depth = instance_depth(&self.route);
        let slide = crate::motion::use_menu_slide(&depth, |from, to| {
            if *from == 0 || *to == 0 {
                0.
            } else {
                PAGE_SLIDE_PX * f32::from(to - from).signum()
            }
        });
        let page = crate::ui::entrance_motion_layer(
            slide,
            0.,
            1.,
            RoutedPage {
                route: self.route.clone(),
                covered: false,
                unseen: false,
            },
        );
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
                    show_back: RouterContext::get().can_go_back() && !self.fullscreen,
                })
                .child(header_divider(layout))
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
        let escape = close.clone();
        let inner_back = use_inner_back(&self.route, self.fullscreen);
        // An ordinary popup plays its entrance once. A page returning to popup
        // mode already has a visible surface and must never replay that entrance.
        // After that the scrim simply follows the frame, lifting as it fills the window.
        let mut entered = use_state(|| false);
        if self.fullscreen || self.presentation.is_some() {
            entered.set_if_modified(true);
        }
        let progress = (*entered.peek()).then_some(1. - amount);
        let body = if frame.fills_window() {
            rect()
                .position(Position::new_absolute().top(0.))
                .margin(Gaps::new(NAVBAR_HEIGHT_PX, 0., 0., 0.))
                .width(Size::fill())
                .height(Size::fill())
        } else {
            rect()
                .position(Position::new_absolute().top(frame.top - backing.top))
                .width(Size::px(frame.width))
                .height(Size::px(frame.height))
        };
        let body = body
            // Clear of the banner's own layers
            .layer(Layer::Relative(20))
            .vertical()
            .content(Content::Flex)
            .overflow(Overflow::Clip)
            .child(
                back_row(page_gutter(window.width))
                    .height(Size::px(PAGE_BACK_HEIGHT * amount))
                    .overflow(Overflow::Clip)
                    .opacity(page_chrome_opacity(amount))
                    // Invisible controls would still take Tab focus
                    .maybe_child(
                        (page_chrome_opacity(amount) > 0.).then(|| match &inner_back {
                            Some(title) => super::app_shell::back_button(title, || {
                                RouterContext::get().go_back()
                            }),
                            None => super::app_shell::back_button(&self.back_title, move || {
                                dismiss(&back)
                            }),
                        }),
                    ),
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
            .under_navbar(frame.top.min(NAVBAR_HEIGHT_PX), backing.top)
            .overlay_level(7)
            .position(backing.position())
            .enter_shift(if progress.is_some() {
                0.
            } else {
                ENTER_SHIFT_PX
            })
            .intro_progress(progress)
            .on_close(move |()| dismiss(&close))
            .on_escape(move |()| escape_workspace(&escape))
            .child(
                backing
                    .surface()
                    .a11y_focusable(false)
                    .on_all_press(|event: Event<PressEventData>| event.stop_propagation())
                    .child(body),
            )
    }
}

fn statistics(layout: WorkspaceLayout, page: impl IntoElement) -> Rect {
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
                .padding(Gaps::new(
                    CONTENT_TOP,
                    layout.padding,
                    layout.padding,
                    layout.padding,
                ))
                .child(page),
        )
}
