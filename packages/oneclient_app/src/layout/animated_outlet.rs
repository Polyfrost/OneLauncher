use freya::animation::*;
use freya::prelude::*;
use freya::router::*;

use super::app_shell::{
    appshell_overlay, back_button, hides_overlay, navigate_back, shows_what_is_behind,
};
use super::workspace_dialog::{
    RoutedPage, WorkspaceDialog, WorkspaceProgress, WorkspaceSurface, escape_workspace,
    page_structure, render_full_page, use_workspace_presentation_motion,
};
use crate::Route;
use crate::hooks::{use_fullscreen_workspaces, use_overlay_claims, use_search_targets};
use crate::keyboard_shortcuts::{AppShortcut, app_shortcut};
use crate::theme;
use crate::ui::entrance_motion_layer;

const OUT_OF_SIGHT_PX: f32 = 100_000.;

#[derive(Clone, Copy, PartialEq)]
enum Enter {
    None,
    Up,
    Fade,
    Slide,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EscapeAction {
    /// The root screen has nothing above it so Escape must not walk history
    Ignore,
    HomeStack,
    Back,
    CloseWorkspace,
}

fn escape_action(route: &Route, fullscreen: bool) -> EscapeAction {
    if matches!(route, Route::Home {}) {
        EscapeAction::HomeStack
    } else if WorkspaceDialog::for_route(route).is_some() {
        if fullscreen {
            EscapeAction::CloseWorkspace
        } else {
            EscapeAction::Ignore
        }
    } else {
        EscapeAction::Back
    }
}

/// Whether nothing is open above the page, or above the workspace popup showing it
fn page_is_topmost(
    modal_workspace: bool,
    has_claim: bool,
    workspace_is_topmost: bool,
    mounted_dialog_count: usize,
) -> bool {
    if !modal_workspace {
        return !has_claim;
    }
    workspace_is_topmost && mounted_dialog_count == 1
}

/// Where Ctrl/Cmd+, goes: nowhere while something covers the page or Settings is already showing.
fn settings_shortcut(dialog: Option<WorkspaceDialog>, covered: bool) -> Option<Route> {
    (!covered && dialog != Some(WorkspaceDialog::Settings)).then_some(Route::SettingsLauncher {})
}

#[derive(Clone, Copy)]
pub(crate) struct BackTrail {
    router: RouterContext,
    history: State<RouteHistory>,
}

#[derive(Default)]
struct RouteHistory {
    current: Option<Route>,
    trail: Vec<Route>,
}

impl BackTrail {
    pub(crate) fn get() -> Self {
        consume_context()
    }

    fn new(router: RouterContext) -> Self {
        Self {
            router,
            history: State::create(RouteHistory::default()),
        }
    }

    fn mount(mut self, route: &Route) -> Self {
        self.history.write().current = Some(route.clone());
        self
    }

    pub(crate) fn replace(mut self, route: Route) {
        if self.router.current::<Route>() != route && self.router.replace(route.clone()).is_ok() {
            self.history.write().current = Some(route);
        }
    }

    fn go_forward(self) {
        if self.router.can_go_forward() {
            self.router.go_forward();
            self.observe(&self.router.current::<Route>(), true);
        }
    }

    // The router drives rendering. Peek at the history so recording a destination
    // never schedules a second render or leaves an action pending across remounts.
    fn observe(mut self, route: &Route, went_forward: bool) {
        if self.history.peek().current.as_ref() == Some(route) {
            return;
        }
        let mut history = self.history.write();
        if let Some(from) = history.current.replace(route.clone()) {
            track_back_trail(
                &mut history.trail,
                &from,
                route,
                self.router.can_go_forward(),
                went_forward,
            );
        }
    }

    /// The page Back returns to when that stays inside the workspace instead of closing it
    pub(super) fn previous_workspace_page(self) -> Option<Route> {
        self.history
            .peek()
            .trail
            .last()
            .filter(|route| WorkspaceDialog::for_route(route).is_some())
            .cloned()
    }

    /// The instance Settings or Stats was opened over, which closing them returns to
    fn covered_instance(self, current: &Route) -> Option<Route> {
        if WorkspaceDialog::for_route(current) == Some(WorkspaceDialog::Instance) {
            return None;
        }
        self.history
            .peek()
            .trail
            .iter()
            .rev()
            .map_while(|route| WorkspaceDialog::for_route(route).map(|kind| (route, kind)))
            .find(|(_, kind)| *kind == WorkspaceDialog::Instance)
            .map(|(route, _)| route.clone())
    }

    pub(super) fn returned_to(mut self, route: &Route) {
        let mut history = self.history.write();
        while history.trail.pop().is_some_and(|left| left != *route) {}
        history.current = Some(route.clone());
    }

    pub(super) fn dismissed(mut self, origin: &Route) {
        // The navbar can push another route before the outlet renders again.
        let mut history = self.history.write();
        while history
            .trail
            .last()
            .is_some_and(|route| WorkspaceDialog::for_route(route).is_some())
        {
            history.trail.pop();
        }
        if history.trail.last() == Some(origin) {
            history.trail.pop();
        }
        history.current = Some(origin.clone());
    }
}

pub(crate) fn use_provide_back_trail() {
    use_hook(|| provide_context(BackTrail::new(RouterContext::get())));
}

pub(crate) fn replace_route(route: Route) {
    BackTrail::get().replace(route);
}

fn track_back_trail(
    trail: &mut Vec<Route>,
    from: &Route,
    to: &Route,
    can_go_forward: bool,
    went_forward: bool,
) {
    let settings = |route| WorkspaceDialog::for_route(route) == Some(WorkspaceDialog::Settings);
    if from == to || (settings(from) && settings(to)) {
        return;
    }
    if !went_forward && can_go_forward && trail.last() == Some(to) {
        trail.pop();
    } else {
        trail.push(from.clone());
    }
}

fn page_back_target<'a>(trail: &'a [Route], page: &Route, covered: bool) -> &'a Route {
    // Keep the mounted page's own Back label stable under the dialog.
    let mut entries = trail
        .iter()
        .rev()
        .skip_while(|route| covered && WorkspaceDialog::for_route(route).is_some())
        .peekable();
    if covered {
        entries.next_if(|route| *route == page);
    }
    entries.next().unwrap_or(&Route::Home {})
}

fn back_destination(route: &Route, on_versions: bool) -> &Route {
    if on_versions && matches!(route, Route::Home {}) {
        &Route::Clusters {}
    } else {
        route
    }
}

fn enter_kind(from: &Route, to: &Route, fullscreen: bool) -> Enter {
    let workspace = WorkspaceDialog::for_route(to);
    if let Some(workspace) = workspace {
        if !fullscreen || WorkspaceDialog::for_route(from) == Some(workspace) {
            return Enter::None;
        }
    } else if matches!(from, Route::Browser { .. }) && matches!(to, Route::Browser { .. }) {
        return Enter::None;
    } else if matches!(to, Route::Browser { .. }) {
        // Slide once on entry. Keeping the results opaque avoids compositing the whole grid.
        return Enter::Slide;
    }
    if hides_overlay(from) {
        Enter::Up
    } else {
        Enter::Fade
    }
}

#[derive(PartialEq)]
pub struct AnimatedAppOutlet;

impl Component for AnimatedAppOutlet {
    fn render(&self) -> impl IntoElement {
        let mut router = use_animated_router::<Route>();
        let home_stack = crate::components::use_home_stack();

        let route = use_route::<Route>();
        crate::view::app::settings::retain_pending_setting_focus_for(&route);
        let page = super::use_app_page();
        let workspace = WorkspaceDialog::for_route(&route);
        let prefer_fullscreen = use_fullscreen_workspaces();
        let preferred = prefer_fullscreen && workspace.is_some();
        let animations = crate::motion::use_animations_enabled();
        let presentation = use_workspace_presentation_motion(&route, preferred, animations);
        let fullscreen = render_full_page(preferred, presentation);
        // Modal input, Escape and the popup structure change only at rest
        let page_mode = page_structure(preferred, presentation);
        let amount = presentation.unwrap_or(if fullscreen { 1. } else { 0. });
        let super::DisplayedWorkspace(mut displayed) = consume_context();
        displayed.set_if_modified(amount);
        use_provide_context(|| WorkspaceProgress(displayed));
        let modal_workspace = workspace.is_some() && !page_mode;
        let at_home = matches!(&route, Route::Home {});
        let escape = escape_action(&route, page_mode);
        let search_targets = use_search_targets();

        let back_trail = use_hook(|| BackTrail::get().mount(&route));
        back_trail.observe(&route, false);

        // The mounted page stays put while routes change inside a workspace.
        let mut last_page = use_state(|| page.clone());
        use_side_effect_with_deps(&page, move |current| {
            last_page.set_if_modified(current.clone());
        });

        let on_versions = home_stack.is_some_and(|stack| *stack.open.read());
        let back_title = {
            let history = back_trail.history.peek();
            let target = page_back_target(&history.trail, &page, workspace.is_some());
            back_destination(target, on_versions).title()
        };

        let window = Platform::get().current_window();
        let focused_node = window.focused_accessibility_node;
        let focused_id = window.focused_accessibility_id;

        let key_claims = use_overlay_claims();
        let top_claims = key_claims.clone();
        let is_topmost = move || {
            page_is_topmost(
                modal_workspace,
                top_claims.any(),
                modal_workspace && crate::components::overlay_is_topmost(7),
                if modal_workspace {
                    crate::components::mounted_dialogs(window.id).len()
                } else {
                    0
                },
            )
        };
        let settings_allowed = is_topmost.clone();
        let workspace_origin = page.clone();

        let on_global_key = move |e: Event<KeyboardEventData>| {
            if e.code == Code::KeyO
                && e.modifiers
                    .contains(Modifiers::ctrl_or_meta() | Modifiers::SHIFT)
            {
                if let Ok(dir) = oneclient_common::paths::logs_dir() {
                    crate::platform::open_path(&dir.to_string_lossy());
                }
                return;
            }

            match app_shortcut(&e.key, e.code, e.modifiers, Modifiers::ctrl_or_meta()) {
                Some(AppShortcut::OpenSettings) => {
                    if let Some(settings) = settings_shortcut(workspace, !settings_allowed()) {
                        // A full page hides the field, which would still swallow the next Escape
                        if prefer_fullscreen && crate::ui::is_text_entry(focused_node.peek().role())
                        {
                            focused_id.peek().request_unfocus();
                        }
                        let _ = RouterContext::get().push(settings);
                    }
                    return;
                }
                Some(AppShortcut::FocusSearch) => {
                    if search_targets.focus(&key_claims) {
                        e.prevent_default();
                    }
                    return;
                }
                None => {}
            }

            if e.key != Key::Named(NamedKey::Escape) || key_claims.any() {
                return;
            }

            if crate::ui::is_text_entry(focused_node.peek().role()) {
                focused_id.peek().request_unfocus();
                return;
            }

            match escape {
                EscapeAction::Ignore => {}
                EscapeAction::HomeStack => {
                    if let Some(stack) = home_stack {
                        stack.back_to_home();
                    }
                }
                EscapeAction::Back => navigate_back(at_home),
                EscapeAction::CloseWorkspace => escape_workspace(&workspace_origin),
            }
        };

        let on_global_pointer = move |e: Event<PointerEventData>| {
            if !matches!(e.button(), Some(MouseButton::Back | MouseButton::Forward)) {
                return;
            }
            if !is_topmost() {
                return;
            }
            match e.button() {
                Some(MouseButton::Back) => {
                    if at_home && home_stack.is_some_and(|stack| stack.back_to_home()) {
                        e.stop_propagation();
                    } else {
                        navigate_back(at_home);
                    }
                }
                Some(MouseButton::Forward) => back_trail.go_forward(),
                _ => {}
            }
        };

        let anim = use_animation(|_conf| {
            AnimNum::new(0., 1.)
                .time(430)
                .ease(Ease::Out)
                .function(Function::Cubic)
        });
        let mut last_to = use_state(|| None::<Route>);

        let transition_kind = |from: &Route, to: &Route| {
            if !animations
                || (!prefer_fullscreen
                    && WorkspaceDialog::for_route(from).is_some()
                    && last_page.peek().eq(to))
            {
                Enter::None
            } else {
                enter_kind(from, to, fullscreen)
            }
        };
        let (entrance, to, is_transition) = match &*router.read() {
            AnimatedRouterContext::FromTo(from, to) => {
                (transition_kind(from, to), to.clone(), true)
            }
            AnimatedRouterContext::In(to) => (Enter::None, to.clone(), false),
        };

        if last_to.peek().as_ref() != Some(&to) {
            last_to.set(Some(to.clone()));
            if is_transition {
                if entrance == Enter::None {
                    router.write().settle();
                } else {
                    anim.run(AnimDirection::Forward);
                }
            }
        }

        let anim_finished = *anim.has_run_yet().read() && !*anim.is_running().read();

        use_side_effect_with_deps(&anim_finished, move |&finished| {
            if finished {
                Platform::get().current_window().request_redraw();
            }
        });

        if anim_finished && matches!(&*router.peek(), AnimatedRouterContext::FromTo(_, _)) {
            router.write().settle();
        }

        let kind = match &*router.read() {
            AnimatedRouterContext::FromTo(from, to) => transition_kind(from, to),
            AnimatedRouterContext::In(_) => Enter::None,
        };

        let is_home = matches!(&page, Route::Home {});
        let show_overlay = !hides_overlay(&page);

        let p = if anim_finished {
            1.0
        } else {
            anim.get().value()
        };

        let chrome_opacity = if kind == Enter::Up { p } else { 1.0 };
        let liquid_glass = theme::colors::active_theme().liquid_glass;

        let (content_dy, content_opacity) = if anim_finished || matches!(kind, Enter::None) {
            (0., 1.)
        } else {
            let alpha = if liquid_glass { 1. } else { p };
            match kind {
                Enter::None => (0., 1.),
                Enter::Up => ((1. - p) * 48., alpha),
                Enter::Fade => ((1. - p) * 22., alpha),
                Enter::Slide => ((1. - p) * 32., 1.),
            }
        };

        // Home's scroll stack fades the regular page backdrop in as the versions page rises
        let overlay = if is_home {
            let stacked = home_stack.map_or(0., |stack| *stack.progress.read());
            (stacked > 0.001).then(|| appshell_overlay(stacked, true))
        } else {
            show_overlay.then(|| {
                appshell_overlay(
                    if fullscreen { 1. } else { chrome_opacity },
                    matches!(page, Route::Clusters {}),
                )
            })
        };

        let gutter = super::use_page_gutter();
        let back = (!is_home).then(|| {
            super::workspace_dialog::back_row(gutter)
                .height(Size::px(super::workspace_dialog::PAGE_BACK_HEIGHT))
                .maybe(!fullscreen && !liquid_glass, |el| {
                    el.opacity(chrome_opacity)
                })
                .child(back_button(&back_title, || navigate_back(false)))
        });

        // Freya still draws nodes under a solid page. Out of its clip this one is skipped, but
        // keeps its size and scroll position for when it's back.
        let unseen = workspace.is_some()
            && fullscreen
            && amount >= 1.
            && !shows_what_is_behind(&theme::colors::active_theme());

        let column = rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .margin(Gaps::new(theme::NAVBAR_HEIGHT_PX, 0., 0., 0.))
            .overflow(Overflow::Clip)
            .layer(Layer::Relative(3))
            .maybe(workspace.is_some(), |el| {
                el.interactive(false).a11y_builder(|node| node.set_hidden())
            })
            .maybe_child(back)
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .overflow(Overflow::Clip)
                    .child(entrance_motion_layer(
                        if unseen { -OUT_OF_SIGHT_PX } else { 0. },
                        if fullscreen { 0. } else { content_dy },
                        if fullscreen { 1. } else { content_opacity },
                        RoutedPage {
                            route: page.clone(),
                            covered: workspace.is_some(),
                            unseen,
                        },
                    )),
            );

        rect()
            .width(Size::fill())
            .height(Size::fill())
            .overflow(Overflow::Clip)
            .on_global_key_down(on_global_key)
            .on_global_pointer_up(on_global_pointer)
            // Always occupy the slot: inserting the overlay ahead of `column` shifts its
            // index and remounts the page, which resets Home's scroll stack mid-scroll
            .child(overlay.map_or_else(|| rect().into_element(), IntoElement::into_element))
            .child(column)
            .maybe_child(workspace.map(|_| {
                WorkspaceSurface {
                    back_title: back_trail
                        .covered_instance(&route)
                        .as_ref()
                        .unwrap_or_else(|| back_destination(&page, on_versions))
                        .title(),
                    route,
                    origin: page,
                    fullscreen,
                    page_mode,
                    presentation,
                    content_dy,
                    content_opacity,
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_action_per_route() {
        assert_eq!(
            escape_action(&Route::Home {}, false),
            EscapeAction::HomeStack
        );
        assert_eq!(
            escape_action(&Route::ClusterSettings { cluster_id: 1 }, false),
            EscapeAction::Ignore
        );
        assert_eq!(
            escape_action(&Route::SettingsJava {}, false),
            EscapeAction::Ignore
        );
        assert_eq!(
            escape_action(&Route::SettingsJava {}, true),
            EscapeAction::CloseWorkspace
        );
        assert_eq!(
            escape_action(&Route::Clusters {}, false),
            EscapeAction::Back
        );
    }

    #[test]
    fn escape_on_a_page_added_over_an_instance_goes_back_one_step() {
        let (test, trail) = freya_testing::TestingRunner::new(
            rect,
            (600., 400.).into(),
            |runner| {
                runner.provide_root_context(|| {
                    RouterContext::create_global(
                        RouterConfig::<Route>::default().with_initial_path(Route::Clusters {}),
                    )
                });
                runner.provide_root_context(|| BackTrail::new(RouterContext::get()))
            },
            1.,
        );
        test.run_in(|| {
            let trail = trail.mount(&Route::Clusters {});
            let router = RouterContext::get();
            let mods = Route::ClusterMods { cluster_id: 1 };
            let browse = Route::Browser {
                cluster_id: 1,
                package_type: "mod".into(),
                pick_cluster: false,
                in_instance: true,
            };
            for route in [&mods, &browse] {
                let _ = router.push(route.clone());
                trail.observe(route, false);
            }

            escape_workspace(&Route::Clusters {});
            assert_eq!(router.current::<Route>(), mods);
            trail.observe(&mods, false);

            escape_workspace(&Route::Clusters {});
            assert_eq!(router.current::<Route>(), Route::Clusters {});
        });
    }

    #[test]
    fn going_back_names_the_page_before_not_the_one_just_left() {
        let home = Route::Home {};
        let overview = Route::ClusterOverview { cluster_id: 1 };
        let mods = Route::ClusterMods { cluster_id: 1 };
        let mut trail = Vec::new();

        track_back_trail(&mut trail, &home, &overview, false, false);
        track_back_trail(&mut trail, &overview, &mods, false, false);
        assert_eq!(trail.last(), Some(&overview));

        track_back_trail(&mut trail, &mods, &overview, true, false);
        assert_eq!(trail.last(), Some(&home));

        track_back_trail(&mut trail, &overview, &mods, false, true);
        assert_eq!(trail.last(), Some(&overview));
    }

    #[test]
    fn going_forward_onto_the_page_before_is_not_going_back() {
        let overview = Route::ClusterOverview { cluster_id: 1 };
        let mods = Route::ClusterMods { cluster_id: 1 };
        let mut trail = vec![overview.clone()];

        track_back_trail(&mut trail, &mods, &overview, true, true);
        assert_eq!(trail, [overview, mods]);
    }

    #[test]
    fn opening_the_previous_tab_is_not_going_back() {
        let overview = Route::ClusterOverview { cluster_id: 1 };
        let mods = Route::ClusterMods { cluster_id: 1 };
        let mut trail = vec![overview.clone()];

        track_back_trail(&mut trail, &mods, &overview, false, false);
        assert_eq!(trail.last(), Some(&mods));
    }

    #[test]
    fn settings_tabs_keep_the_page_settings_was_opened_from() {
        let mut trail = vec![Route::Wardrobe {}];

        track_back_trail(
            &mut trail,
            &Route::SettingsJava {},
            &Route::SettingsLauncher {},
            false,
            false,
        );
        assert_eq!(trail, [Route::Wardrobe {}]);
    }
}
