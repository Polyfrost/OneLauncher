use freya::animation::*;
use freya::prelude::*;
use freya::router::*;

use super::app_shell::{appshell_overlay, back_button, hides_overlay, navigate_back};
use super::cluster_shell::route_cluster;
use crate::Route;
use crate::hooks::{
    settled_or_loading, use_active_cluster_id, use_clusters, use_dispatch, use_game_snapshot,
    use_overlay_claims, use_search_targets, use_settings_snapshot,
};
use crate::keyboard_shortcuts::{AppShortcut, app_shortcut, apply_keybind_settings};
use crate::theme;
use crate::ui::entrance_motion_layer;

#[derive(Clone, Copy, PartialEq)]
enum Enter {
    None,
    Up,
    Fade,
}

/// This outlet must stay still for these the shell runs its own content-only
/// transition else the sidebar animates along with the page
fn is_sidebar_route(route: &Route) -> bool {
    matches!(
        route,
        Route::SettingsAppearance {}
            | Route::SettingsThemeEditor { .. }
            | Route::SettingsMinecraft {}
            | Route::SettingsAccounts {}
            | Route::SettingsLauncher {}
            | Route::SettingsKeybinds {}
            | Route::SettingsJava {}
            | Route::SettingsStorage {}
            | Route::SettingsApis {}
            | Route::SettingsLanguage {}
            | Route::SettingsDeveloper {}
            | Route::SettingsChangelog {}
    )
}

fn is_cluster_route(route: &Route) -> bool {
    matches!(
        route,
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
    )
}

/// Checks if it should go back to home or somewhere else
fn escape_exits_section(route: &Route) -> bool {
    is_cluster_route(route) || is_sidebar_route(route)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum EscapeAction {
    /// The root screen has nothing above it so Escape must not walk history
    Ignore,
    ExitSection,
    Back,
}

fn escape_action(route: &Route) -> EscapeAction {
    if matches!(route, Route::Home {}) {
        EscapeAction::Ignore
    } else if escape_exits_section(route) {
        EscapeAction::ExitSection
    } else {
        EscapeAction::Back
    }
}

/// Escape belongs to whatever the user is typing in before it belongs to the
/// router so a search field does not throw the page away mid-word
fn is_text_entry(role: AccessibilityRole) -> bool {
    matches!(
        role,
        AccessibilityRole::TextInput
            | AccessibilityRole::MultilineTextInput
            | AccessibilityRole::SearchInput
            | AccessibilityRole::PasswordInput
    )
}

/// Where Ctrl/Cmd+, goes: nowhere while a popup is open or Settings is already showing.
fn settings_shortcut(route: &Route, overlay_open: bool) -> Option<Route> {
    (!overlay_open && !is_sidebar_route(route)).then_some(Route::SettingsLauncher {})
}

#[derive(Clone, Copy)]
pub(crate) struct BackTrail {
    router: RouterContext,
    trail: State<Vec<Route>>,
    going_forward: State<bool>,
    replacing: State<bool>,
}

impl BackTrail {
    pub(crate) fn get() -> Self {
        consume_context()
    }

    pub(crate) fn replace(mut self, route: Route) {
        if self.router.current::<Route>() != route {
            self.replacing.set(true);
            let _ = self.router.replace(route);
        }
    }

    fn go_forward(mut self) {
        if self.router.can_go_forward() {
            self.going_forward.set(true);
            self.router.go_forward();
        }
    }
}

pub(crate) fn use_provide_back_trail() {
    let trail = use_state(Vec::new);
    let going_forward = use_state(|| false);
    let replacing = use_state(|| false);
    use_hook(|| {
        provide_context(BackTrail {
            router: RouterContext::get(),
            trail,
            going_forward,
            replacing,
        })
    });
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
    if from == to || (is_sidebar_route(from) && is_sidebar_route(to)) {
        return;
    }
    if !went_forward && can_go_forward && trail.last() == Some(to) {
        trail.pop();
    } else {
        trail.push(from.clone());
    }
}

fn enter_kind(from: &Route, to: &Route) -> Enter {
    if (is_sidebar_route(from) && is_sidebar_route(to))
        || (is_cluster_route(from) && is_cluster_route(to))
        || (matches!(from, Route::Browser { .. }) && matches!(to, Route::Browser { .. }))
    {
        Enter::None
    } else if hides_overlay(from) {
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
        let at_home = matches!(&route, Route::Home {});
        let escape = escape_action(&route);
        let search_targets = use_search_targets();
        let dispatch = use_dispatch();
        apply_keybind_settings(&use_settings_snapshot().settings);
        let running: Vec<i64> = use_game_snapshot().running_clusters().collect();
        let clusters = settled_or_loading(&use_clusters()).unwrap_or_default();
        let active_cluster = *use_active_cluster_id().read();
        // The instance on screen, else the one Home would play
        let target_cluster = route_cluster(&route).map(|(id, _)| id).or_else(|| {
            crate::utils::default_cluster(clusters, active_cluster).map(|cluster| cluster.id)
        });

        let back_trail = use_hook(BackTrail::get);
        let mut last_route = use_state(|| route.clone());

        use_side_effect_with_deps(&route, move |current| {
            let BackTrail {
                router,
                mut trail,
                mut going_forward,
                mut replacing,
            } = back_trail;
            let went_forward = *going_forward.peek();
            let replaced = *replacing.peek();
            if went_forward {
                going_forward.set(false);
            }
            if replaced {
                replacing.set(false);
            } else {
                track_back_trail(
                    &mut trail.write(),
                    &last_route.peek(),
                    current,
                    router.can_go_forward(),
                    went_forward,
                );
            }
            last_route.set(current.clone());
        });

        let back_title = back_trail
            .trail
            .read()
            .last()
            .unwrap_or(&Route::Home {})
            .title();

        let window = Platform::get().current_window();
        let focused_node = window.focused_accessibility_node;
        let focused_id = window.focused_accessibility_id;

        let key_claims = use_overlay_claims();
        let pointer_claims = key_claims.clone();

        let on_global_key = move |e: Event<KeyboardEventData>| {
            if e.code == Code::KeyO
                && e.modifiers.contains(Modifiers::ctrl_or_meta() | Modifiers::SHIFT)
            {
                if let Ok(dir) = oneclient_common::paths::logs_dir() {
                    crate::platform::open_path(&dir.to_string_lossy());
                }
                return;
            }

            match app_shortcut(&e.key, e.code, e.modifiers) {
                Some(AppShortcut::OpenSettings) => {
                    if let Some(settings) = settings_shortcut(&route, key_claims.any()) {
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
                Some(_) if key_claims.any() => return,
                Some(AppShortcut::Back) => {
                    navigate_back(at_home);
                    return;
                }
                Some(AppShortcut::Forward) => {
                    let router = RouterContext::get();
                    if router.can_go_forward() {
                        router.go_forward();
                    }
                    return;
                }
                Some(AppShortcut::StartInstance) => {
                    if is_text_entry(focused_node.peek().role()) {
                        return;
                    }
                    if let Some(cluster_id) = target_cluster {
                        dispatch.launch_cluster(cluster_id);
                    }
                    return;
                }
                Some(AppShortcut::StopInstance) => {
                    let stop = target_cluster
                        .filter(|id| running.contains(id))
                        .or_else(|| running.first().copied());
                    if let Some(cluster_id) = stop {
                        dispatch.kill_cluster(cluster_id);
                    }
                    return;
                }
                Some(AppShortcut::EditInstance) => {
                    if let Some(cluster_id) = target_cluster {
                        let _ = RouterContext::get().push(Route::ClusterSettings { cluster_id });
                    }
                    return;
                }
                Some(AppShortcut::Navbar(_)) | None => {}
            }

            if e.key != Key::Named(NamedKey::Escape) || key_claims.any() {
                return;
            }

            if is_text_entry(focused_node.peek().role()) {
                focused_id.peek().request_unfocus();
                return;
            }

            match escape {
                EscapeAction::Ignore => {}
                EscapeAction::ExitSection => {
                    let _ = RouterContext::get().push(Route::Home {});
                }
                EscapeAction::Back => navigate_back(at_home),
            }
        };

        let on_global_pointer = move |e: Event<PointerEventData>| {
            if pointer_claims.any() {
                return;
            }
            match e.button() {
                Some(MouseButton::Back) => navigate_back(at_home),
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

        let (_, to, is_transition) = match &*router.read() {
            AnimatedRouterContext::FromTo(from, to) => (enter_kind(from, to), to.clone(), true),
            AnimatedRouterContext::In(to) => (Enter::None, to.clone(), false),
        };

        if last_to.peek().as_ref() != Some(&to) {
            last_to.set(Some(to.clone()));
            if is_transition {
                anim.run(AnimDirection::Forward);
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
            AnimatedRouterContext::FromTo(from, to) => enter_kind(from, to),
            AnimatedRouterContext::In(_) => Enter::None,
        };

        let is_home = matches!(to, Route::Home {});
        let show_overlay = !hides_overlay(&to);

        let p = if anim_finished {
            1.0
        } else {
            anim.get().value()
        };

        let chrome_opacity = if kind == Enter::Up { p } else { 1.0 };

        let (content_dy, content_opacity) = if anim_finished || matches!(kind, Enter::None) {
            (0., 1.)
        } else {
            match kind {
                Enter::None => (0., 1.),
                Enter::Up => ((1. - p) * 48., p),
                Enter::Fade => ((1. - p) * 22., p),
            }
        };

        // Home's scroll stack fades the regular page backdrop in as the versions page rises
        let overlay = if is_home {
            let stacked = home_stack.map_or(0., |stack| *stack.progress.read());
            (stacked > 0.001).then(|| appshell_overlay(stacked))
        } else {
            show_overlay.then(|| appshell_overlay(chrome_opacity))
        };

        let back = (!is_home).then(|| {
            rect()
                .opacity(chrome_opacity)
                .child(back_button(&back_title))
        });

        let column = rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .margin(Gaps::new(theme::NAVBAR_HEIGHT_PX, 0., 0., 0.))
            .overflow(Overflow::Clip)
            .layer(Layer::Relative(3))
            .maybe_child(back)
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .overflow(Overflow::Clip)
                    .child(entrance_motion_layer(
                        0.,
                        content_dy,
                        content_opacity,
                        Outlet::<Route>::new(),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_action_per_route() {
        assert_eq!(escape_action(&Route::Home {}), EscapeAction::Ignore);
        assert_eq!(
            escape_action(&Route::ClusterSettings { cluster_id: 1 }),
            EscapeAction::ExitSection
        );
        assert_eq!(
            escape_action(&Route::SettingsJava {}),
            EscapeAction::ExitSection
        );
        assert_eq!(escape_action(&Route::Clusters {}), EscapeAction::Back);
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
