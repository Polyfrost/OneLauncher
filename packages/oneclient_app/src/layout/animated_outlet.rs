use freya::animation::*;
use freya::prelude::*;
use freya::router::*;

use super::app_shell::{appshell_overlay, back_button, hides_overlay, navigate_back};
use super::workspace_dialog::{
    PAGE_BACK_HEIGHT, RoutedPage, WORKSPACE_OVERLAY_LEVEL, WorkspaceDialog, WorkspacePage,
    WorkspacePopup, dismiss, full_page_frame, page_gutter, render_full_page,
    use_workspace_presentation_motion,
};
use crate::Route;
use crate::hooks::{use_fullscreen_workspaces, use_overlay_claims, use_search_targets};
use crate::keyboard_shortcuts::{AppShortcut, app_shortcut};
use crate::theme;
use crate::ui::entrance_motion_layer;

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

fn mouse_history_allowed(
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

/// Where Ctrl/Cmd+, goes: nowhere while a popup is open or Settings is already showing.
fn settings_shortcut(dialog: Option<WorkspaceDialog>, overlay_open: bool) -> Option<Route> {
    (!overlay_open && dialog != Some(WorkspaceDialog::Settings))
        .then_some(Route::SettingsLauncher {})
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
        let mut rendered = use_state(|| (route.clone(), fullscreen));
        let layout_changed = {
            let previous = rendered.peek();
            previous.0 == route && previous.1 != fullscreen
        };
        if layout_changed && matches!(route, Route::SettingsAppearance {}) {
            crate::view::app::settings::preserve_settings_scroll_for_presentation();
        }
        rendered.set_if_modified((route.clone(), fullscreen));
        let modal_workspace = workspace.is_some() && !fullscreen;
        let at_home = matches!(&route, Route::Home {});
        let escape = escape_action(&route, fullscreen);
        let search_targets = use_search_targets();

        let back_trail = use_hook(BackTrail::get);
        let mut last_route = use_state(|| page.clone());

        use_side_effect_with_deps(&(route.clone(), page.clone()), move |(_, current)| {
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
            }
            if *last_route.peek() == *current {
                return;
            }
            if !replaced {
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
                    if let Some(settings) = settings_shortcut(workspace, key_claims.any()) {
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
                EscapeAction::CloseWorkspace => dismiss(&workspace_origin),
            }
        };

        let on_global_pointer = move |e: Event<PointerEventData>| {
            if !matches!(e.button(), Some(MouseButton::Back | MouseButton::Forward)) {
                return;
            }
            if !mouse_history_allowed(
                modal_workspace,
                pointer_claims.any(),
                modal_workspace && crate::components::overlay_is_topmost(WORKSPACE_OVERLAY_LEVEL),
                if modal_workspace {
                    crate::components::mounted_dialogs(window.id).len()
                } else {
                    0
                },
            ) {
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
                    && last_route.peek().eq(to))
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

        let back = (!is_home).then(|| {
            rect()
                .maybe(!fullscreen && !liquid_glass, |el| {
                    el.opacity(chrome_opacity)
                })
                .child(
                    back_button(&back_title, || navigate_back(false))
                        .margin(Gaps::new(0., 0., 0., 32.)),
                )
        });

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
                        0.,
                        if fullscreen { 0. } else { content_dy },
                        if fullscreen { 1. } else { content_opacity },
                        RoutedPage {
                            route: page.clone(),
                            covered: workspace.is_some(),
                        },
                    )),
            );

        let full_page = fullscreen.then(|| {
            let size = *window.root_size.read();
            let origin = page.clone();
            let body = rect()
                .vertical()
                .content(Content::Flex)
                .width(Size::fill())
                .height(Size::fill())
                .child(
                    rect()
                        .width(Size::fill())
                        .height(Size::px(PAGE_BACK_HEIGHT))
                        .horizontal()
                        .cross_align(Alignment::Center)
                        .padding(Gaps::new_symmetric(0., page_gutter(size.width)))
                        .child(back_button(&page.title(), move || dismiss(&origin))),
                )
                .child(
                    rect()
                        .width(Size::fill())
                        .height(Size::flex(1.))
                        .overflow(Overflow::Clip)
                        .child(entrance_motion_layer(
                            0.,
                            content_dy,
                            content_opacity,
                            WorkspacePage {
                                route: route.clone(),
                                fullscreen: true,
                            },
                        )),
                );
            full_page_frame(size.width, size.height, presentation.unwrap_or(1.), body)
        });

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
            .maybe_child(full_page)
            .maybe_child(modal_workspace.then_some(WorkspacePopup {
                route,
                origin: page,
                presentation,
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_animates_on_entry_and_stays_still_for_in_place_changes() {
        let browse = |cluster_id, package_type: &str| Route::Browser {
            cluster_id,
            package_type: package_type.into(),
            pick_cluster: true,
            in_instance: false,
        };
        let mods = browse(1, "mod");
        for from in [
            Route::Home {},
            Route::SettingsAppearance {},
            Route::Clusters {},
        ] {
            assert!(enter_kind(&from, &mods, false) == Enter::Slide);
        }
        for to in [mods.clone(), browse(2, "mod"), browse(1, "shader")] {
            assert!(enter_kind(&mods, &to, false) == Enter::None);
        }
    }

    #[test]
    fn workspace_navigation_uses_page_motion_only_on_full_page_entry() {
        let home = Route::Home {};
        let settings = Route::SettingsAppearance {};
        let instance = Route::ClusterOverview { cluster_id: 7 };
        assert!(enter_kind(&home, &settings, false) == Enter::None);
        assert!(enter_kind(&home, &settings, true) == Enter::Up);
        assert!(enter_kind(&settings, &home, false) == Enter::Fade);
        assert!(enter_kind(&Route::Clusters {}, &instance, true) == Enter::Fade);
        assert!(enter_kind(&settings, &Route::SettingsStorage {}, true) == Enter::None);
        assert!(enter_kind(&instance, &Route::ClusterMods { cluster_id: 7 }, true) == Enter::None);
    }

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
    fn mouse_history_is_limited_to_the_uncovered_workspace() {
        assert!(mouse_history_allowed(true, true, true, 1));
        assert!(!mouse_history_allowed(true, true, false, 1));
        assert!(!mouse_history_allowed(true, true, true, 2));
        assert!(!mouse_history_allowed(false, true, true, 0));
        assert!(mouse_history_allowed(false, false, true, 0));
        assert!(mouse_history_allowed(false, false, false, 0));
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
