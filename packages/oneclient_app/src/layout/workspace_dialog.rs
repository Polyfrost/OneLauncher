use std::{cell::RefCell, rc::Rc};

use freya::{animation::*, prelude::*, router::*};

use crate::Route;
use crate::components::{Button, Icon, IconType, OverlayPopup};
use crate::i18n::t;
use crate::theme::{NAVBAR_HEIGHT_PX, colors, glass, rounded, rounded_px, text_size};

use super::cluster_shell::InstanceHeader;
use crate::ui::border_all_color;

// The navbar controls extend 68 px from the top of the window.
const NAVBAR_CLEARANCE: f32 = 68.;
const ENTER_SHIFT_PX: f32 = 32.;
const FRAME_RADIUS: f32 = 16.;
pub(super) const CONTENT_TOP: f32 = 16.;
pub(super) const PAGE_BACK_HEIGHT: f32 = 30.;
pub(super) const WORKSPACE_OVERLAY_LEVEL: u8 = 7;
/// Statistics centers its body at this width
const STATISTICS_MAX_WIDTH: f32 = 1060.;

#[derive(Clone, Copy)]
pub(super) struct WorkspaceLayout {
    pub fullscreen: bool,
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
                .map_or_else(crate::hooks::use_fullscreen_workspaces, |mode| mode.0),
        )
    }

    pub fn for_size(width: f32, height: f32, fullscreen: bool) -> Self {
        if fullscreen {
            return Self {
                fullscreen,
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

    /// The page area right of the rail: P left of the rail, the rail, P between, P on the right
    pub fn pane_width(self) -> f32 {
        (self.width - 3. * self.padding - self.rail_width).max(0.)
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
        let share = ((self.fullscreen_amount - 0.5) * 2.).clamp(0., 1.);
        let extension = self.top * smoothstep(share);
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
        let page = if theme.liquid_glass {
            colors::page().with_a(if theme.colors.light { 188 } else { 180 })
        } else {
            colors::page()
        };
        let popup = if theme.liquid_glass {
            colors::page_elevated().with_a(if theme.colors.light { 198 } else { 188 })
        } else {
            colors::page_elevated()
        };
        let blend = |from: u8, to: u8| {
            (f32::from(from) * popup_amount + f32::from(to) * self.fullscreen_amount).round() as u8
        };
        let fill = Color::from_argb(
            blend(popup.a(), page.a()),
            blend(popup.r(), page.r()),
            blend(popup.g(), page.g()),
            blend(popup.b(), page.b()),
        );
        let surface = rect()
            .width(Size::px(self.width))
            .height(Size::px(self.height))
            .corner_radius(rounded(radius))
            .overflow(Overflow::Clip);
        let surface = if theme.liquid_glass {
            glass::workspace_panel(surface, &theme, rounded_px(radius), fill)
        } else {
            surface.background(fill)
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
                    border_all_color(1., border.with_a(blend(border.a(), 0)))
                        .alignment(BorderAlignment::Inner),
                )
        })
    }
}

fn smoothstep(value: f32) -> f32 {
    value * value * (3. - 2. * value)
}

/// Keep each layout at its settled size and center it in the frame when there is
/// spare room. A centered popup should never appear stuck to one side of the crop.
fn fixed_workspace_content(
    frame: WorkspaceFrame,
    width: f32,
    height: f32,
    child: impl IntoElement,
) -> Rect {
    let distance = ((frame.fullscreen_amount - 0.5).abs() / 0.20).min(1.);
    rect()
        .position(
            Position::new_absolute()
                .left((frame.width - width).max(0.) * 0.5)
                .top((frame.height - height).max(0.) * 0.5),
        )
        .width(Size::px(width))
        .height(Size::px(height))
        // The layouts have different chrome. Soften the handoff while leaving the
        // moving glass and the page behind it continuously visible.
        .opacity(0.3 + 0.7 * smoothstep(distance))
        .child(child)
}

pub(super) fn render_full_page(preferred: bool, presentation: Option<f32>) -> bool {
    presentation.map_or(preferred, |amount| amount >= 0.5)
}

pub(super) fn full_page_frame(
    width: f32,
    height: f32,
    fullscreen_amount: f32,
    content: impl IntoElement,
) -> Rect {
    let frame = WorkspaceFrame::at(width, height, fullscreen_amount);
    let backing = frame.with_navbar();
    backing
        .surface()
        .position(backing.position())
        .layer(Layer::OverlayLevel(1))
        .child(
            rect()
                .position(Position::new_absolute().top(frame.top - backing.top))
                .width(Size::px(frame.width))
                .height(Size::px(frame.height))
                .overflow(Overflow::Clip)
                .child(fixed_workspace_content(
                    frame,
                    width,
                    (height - NAVBAR_HEIGHT_PX).max(0.),
                    content,
                )),
        )
}

pub(super) fn use_workspace_presentation_motion(
    route: &Route,
    fullscreen: bool,
    enabled: bool,
) -> Option<f32> {
    let target = if fullscreen { 1. } else { 0. };
    let previous = use_hook(|| Rc::new(RefCell::new((route.clone(), target))));
    let previous_frame = previous.clone();
    let motion = use_animation_with_dependencies(
        &(route.clone(), target, enabled),
        move |conf, (route, target, enabled)| {
            let previous = previous_frame.borrow();
            let interpolate = *enabled && &previous.0 == route && previous.1 != *target;
            conf.on_creation(OnCreation::Finish);
            conf.on_change(if interpolate {
                OnChange::Rerun
            } else {
                OnChange::Finish
            });
            AnimNum::new(if interpolate { previous.1 } else { *target }, *target)
                .time(340)
                .ease(Ease::InOut)
                .function(Function::Cubic)
        },
    );
    let amount = motion.read().value();
    *previous.borrow_mut() = (route.clone(), amount);
    (enabled && amount != target).then_some(amount)
}

pub(crate) fn page_gutter(width: f32) -> f32 {
    (width * 0.03).clamp(24., 40.)
}

pub(super) fn header_divider() -> Rect {
    rect()
        .width(Size::fill())
        .height(Size::px(1.))
        .background(colors::component_border())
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
            Route::ClusterOverview { .. }
            | Route::ClusterLogs { .. }
            | Route::ProcessLogs { .. }
            | Route::ClusterScreenshots { .. }
            | Route::ClusterMods { .. }
            | Route::ClusterShaders { .. }
            | Route::ClusterTextures { .. }
            | Route::ClusterWorlds { .. }
            | Route::ClusterDataPacks { .. }
            | Route::ClusterLitematica { .. }
            | Route::ClusterSettings { .. }
            | Route::Browser {
                in_instance: true, ..
            }
            | Route::BrowserPackage {
                in_instance: true, ..
            } => Self::Instance,
            Route::SettingsAppearance {}
            | Route::SettingsThemeEditor { .. }
            | Route::SettingsMinecraft {}
            | Route::SettingsAccounts {}
            | Route::SettingsLauncher {}
            | Route::SettingsJava {}
            | Route::SettingsStorage {}
            | Route::SettingsApis {}
            | Route::SettingsLanguage {}
            | Route::SettingsDeveloper {}
            | Route::SettingsChangelog {} => Self::Settings,
            Route::Stats {} => Self::Statistics,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy)]
struct AppPage(State<Route>);

pub(super) fn provide_app_page(route: &Route) -> Route {
    let mut page = use_state(|| match WorkspaceDialog::for_route(route) {
        Some(WorkspaceDialog::Instance) => Route::Clusters {},
        Some(_) => Route::Home {},
        None => route.clone(),
    });
    use_hook(move || provide_context(AppPage(page)));
    if WorkspaceDialog::for_route(route).is_none() && &*page.peek() != route {
        page.set(route.clone());
    }
    page.read().clone()
}

pub(crate) fn use_app_page() -> Route {
    consume_context::<AppPage>().0.read().clone()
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
pub(super) struct WorkspacePopup {
    pub(super) route: Route,
    pub(super) origin: Route,
    pub(super) presentation: Option<f32>,
}

pub(crate) fn dismiss(origin: &Route) {
    let router = RouterContext::get();
    let mut steps = 0;
    while WorkspaceDialog::for_route(&router.current::<Route>()).is_some() && router.can_go_back() {
        router.go_back();
        steps += 1;
    }
    if router.current::<Route>() != *origin {
        // Some entry points replace a route (for example a system shortcut).
        // Keep their existing history and restore the visible page.
        for _ in 0..steps {
            router.go_forward();
        }
        let _ = router.replace(origin.clone());
    }
}

#[derive(PartialEq)]
pub(super) struct WorkspacePage {
    pub route: Route,
    pub fullscreen: bool,
}

#[derive(Clone, Copy)]
struct WorkspacePresentationMode(bool);

impl Component for WorkspacePage {
    fn render(&self) -> impl IntoElement {
        use_provide_context(|| WorkspacePresentationMode(self.fullscreen));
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
                    show_back: RouterContext::get().can_go_back(),
                })
                .child(header_divider())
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

impl Component for WorkspacePopup {
    fn render(&self) -> impl IntoElement {
        let window = *Platform::get().current_window().root_size.read();
        let layout = WorkspaceLayout::for_size(window.width, window.height, false);
        let frame =
            WorkspaceFrame::at(window.width, window.height, self.presentation.unwrap_or(0.));
        let close = self.origin.clone();
        // A popup created halfway through a crop has already entered. Keep the
        // regular intro from briefly taking over when the crop reaches its end.
        let arrived_by_crop = use_hook(|| self.presentation.is_some());
        let progress = self
            .presentation
            .map(|amount| 1. - amount)
            .or(arrived_by_crop.then_some(1.));

        // Menus and confirmation dialogs opened inside the workspace use the regular popup level.
        OverlayPopup::new()
            .overlay_level(WORKSPACE_OVERLAY_LEVEL)
            .position(frame.position())
            .enter_shift(if progress.is_some() {
                0.
            } else {
                ENTER_SHIFT_PX
            })
            .intro_progress(progress)
            .on_close(move |()| dismiss(&close))
            .child(
                frame
                    .surface()
                    .on_all_press(|event: Event<PressEventData>| event.stop_propagation())
                    .child(fixed_workspace_content(
                        frame,
                        layout.width,
                        layout.height,
                        WorkspacePage {
                            route: self.route.clone(),
                            fullscreen: false,
                        },
                    )),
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
        .child(header_divider())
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
        assert_eq!(halfway.with_navbar().top, halfway.top);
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
        // 768 wide: P 16 three times and a 196 rail; 464 tall: a 64 header, its divider,
        // 16 above the page and P below
        assert_eq!(small.pane_width(), 524.);
        assert_eq!(small.pane_height(), 367.);
        let full = WorkspaceLayout::for_size(2048., 1104., false);
        assert_eq!(full.pane_width(), 1064.);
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
