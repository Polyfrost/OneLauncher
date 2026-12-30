use std::{
    any::Any,
    cell::RefCell,
    collections::{HashMap, HashSet},
    rc::Rc,
};

use freya::{borderless::ResizeBands, prelude::*};
use freya_core::{
    accessibility::tree::ACCESSIBILITY_ROOT_ID, element::EventHandlerType,
    elements::rect::RectElement, events::name::EventName, node_id::NodeId, tree::Tree,
};
use freya_winit::plugins::{FreyaPlugin, PluginEvent, PluginHandle};
use polyfrost_design::freya::controller::ControllerContext;

use crate::components::{MountedDialog, OVERLAY_MAX_LEVEL, mounted_dialogs, open_levels_revision};

#[derive(Default)]
pub struct DialogFocusPlugin {
    tabs: Rc<RefCell<HashMap<u64, Vec<bool>>>>,
    windows: HashMap<u64, WindowFocus>,
}

#[derive(Default)]
struct FocusPath {
    target: Option<AccessibilityId>,
    ancestors: Vec<AccessibilityId>,
}

thread_local! {
    static PATHS: RefCell<HashMap<u64, FocusPath>> = RefCell::new(HashMap::new());
}

/// The last mounted path for the focused control. Keep the walk out of the animation
/// frame handler and refresh it when the focused ID or active dialog changes.
pub(crate) fn focus_is_within(scope: AccessibilityId, focus: AccessibilityId) -> bool {
    let window = Platform::get().current_window().id;
    PATHS.with_borrow(|paths| {
        focus == scope
            || paths
                .get(&window)
                .is_some_and(|path| path.target == Some(focus) && path.ancestors.contains(&scope))
    })
}

struct WindowFocus {
    platform: PlatformWindow,
    active: MountedDialog,
    controller: State<bool>,
    active_node: Option<NodeId>,
    focused_node: Option<NodeId>,
    covered_focus: Option<AccessibilityId>,
    dialogs: Vec<AccessibilityId>,
    /// The open dialogs, looked up again only when one opens or closes
    registered: Vec<(AccessibilityId, AccessibilityId)>,
    revision: Option<u64>,
    origins: HashMap<AccessibilityId, FocusOrigin>,
    observed_focus: Option<AccessibilityId>,
    left_field_in: Option<AccessibilityId>,
    focus_request: FocusRequest,
}

#[derive(Default)]
struct FocusRequest {
    waiting: Option<AccessibilityId>,
}

impl FocusRequest {
    fn observe(&mut self, current: AccessibilityId, accessibility_updated: bool) {
        if accessibility_updated && self.waiting == Some(current) {
            self.waiting = None;
        }
    }

    fn next_request(
        &mut self,
        current: AccessibilityId,
        previous: Option<AccessibilityId>,
        target: AccessibilityId,
    ) -> Option<AccessibilityId> {
        let changed_request = self.waiting != Some(target);
        let supersedes = self.waiting.is_some() && changed_request;
        if current == target && !supersedes {
            return None;
        }
        self.waiting = Some(target);
        (changed_request || previous != Some(current)).then_some(target)
    }
}

#[derive(Clone, Copy)]
struct FocusOrigin {
    control: AccessibilityId,
    dialog: Option<AccessibilityId>,
}

impl FreyaPlugin for DialogFocusPlugin {
    fn plugin_id(&self) -> &'static str {
        "oneclient-dialog-focus"
    }

    fn root_component(&self, root: Element) -> Element {
        let root = install_tab_handler(root, self.tabs.clone());
        rect()
            .expanded()
            .child(root)
            .maybe(!cfg!(target_os = "macos"), |root| {
                // ResizeBands raises itself by one overlay level. Keep the native
                // window edges above modal backdrops and all of their children.
                root.child(
                    rect()
                        .layer(Layer::OverlayLevel(OVERLAY_MAX_LEVEL - 1))
                        .width(Size::px(0.))
                        .height(Size::px(0.))
                        .child(ResizeBands::new(6.)),
                )
            })
            .into_element()
    }

    fn on_event(&mut self, event: &mut PluginEvent, _handle: PluginHandle) {
        match event {
            PluginEvent::RunnerCreated { runner } => {
                runner.provide_root_context(MountedDialog::new);
            }
            PluginEvent::WindowCreated {
                window,
                runner,
                tree,
                ..
            } => {
                let id = u64::from(window.id());
                let (platform, active, controller) = runner.run_in(|| {
                    (
                        Platform::get().current_window(),
                        consume_root_context::<MountedDialog>(),
                        ControllerContext::get().active,
                    )
                });
                self.windows.insert(
                    id,
                    WindowFocus {
                        platform,
                        active,
                        controller,
                        active_node: None,
                        focused_node: None,
                        covered_focus: None,
                        dialogs: Vec::new(),
                        registered: Vec::new(),
                        revision: None,
                        origins: HashMap::new(),
                        observed_focus: None,
                        left_field_in: None,
                        focus_request: FocusRequest::default(),
                    },
                );
                self.refresh(id, tree, false);
            }
            PluginEvent::FinishedUpdatingTree { window, tree } => {
                self.refresh(u64::from(window.id()), tree, false);
            }
            PluginEvent::AfterAccessibility { window, tree, .. } => {
                let id = u64::from(window.id());
                self.refresh(id, tree, true);
                if let Some(window) = self.windows.get_mut(&id) {
                    window.follow_focused_control(tree);
                }
            }
            PluginEvent::WindowClosed { window, .. } => {
                let id = u64::from(window.id());
                self.windows.remove(&id);
                self.tabs.borrow_mut().remove(&id);
                PATHS.with_borrow_mut(|paths| paths.remove(&id));
            }
            _ => {}
        }
    }
}

fn install_tab_handler(root: Element, tabs: Rc<RefCell<HashMap<u64, Vec<bool>>>>) -> Element {
    let Element::Element {
        key,
        element,
        elements,
    } = root
    else {
        return root;
    };
    let Some(mut integration) = (element.as_ref() as &dyn Any)
        .downcast_ref::<RectElement>()
        .cloned()
    else {
        return Element::Element {
            key,
            element,
            elements,
        };
    };
    let Some(EventHandlerType::Keyboard(default_handler)) = integration
        .event_handlers
        .get(&EventName::GlobalKeyDown)
        .cloned()
    else {
        return Element::Element {
            key,
            element,
            elements,
        };
    };
    integration.event_handlers.insert(
        EventName::GlobalKeyDown,
        EventHandlerType::Keyboard(EventHandler::new(move |event: Event<KeyboardEventData>| {
            if event.key != Key::Named(NamedKey::Tab)
                || !(event.modifiers.is_empty() || event.modifiers == Modifiers::SHIFT)
            {
                default_handler.call(event);
                return;
            }

            let mut window = Platform::get().current_window();
            window
                .navigation_mode
                .set_if_modified(NavigationMode::Keyboard);
            tabs.borrow_mut()
                .entry(window.id)
                .or_default()
                .push(event.modifiers.contains(Modifiers::SHIFT));
        })),
    );
    Element::Element {
        key,
        element: Rc::new(integration),
        elements,
    }
}

impl WindowFocus {
    fn follow_focused_control(&mut self, tree: &Tree) {
        if *self.platform.navigation_mode.peek() != NavigationMode::Keyboard {
            return;
        }
        let focused = *self.platform.focused_accessibility_id.peek();
        let Some(bounds) = control_bounds(tree, focused, &mut self.focused_node) else {
            return;
        };
        let mut node = self.platform.focused_accessibility_node;
        if node.peek().bounds() != Some(bounds) {
            node.write().set_bounds(bounds);
        }
    }
}

fn control_bounds(
    tree: &Tree,
    id: AccessibilityId,
    known: &mut Option<NodeId>,
) -> Option<accesskit::Rect> {
    let area = tree.layout.get(&known_node(tree, id, known)?)?.area.to_f64();
    Some(accesskit::Rect {
        x0: area.min_x(),
        y0: area.min_y(),
        x1: area.max_x(),
        y1: area.max_y(),
    })
}

fn known_node(tree: &Tree, id: AccessibilityId, known: &mut Option<NodeId>) -> Option<NodeId> {
    *known = known
        .filter(|node| {
            tree.accessibility_state
                .get(node)
                .is_some_and(|state| state.a11y_id == id)
        })
        .or_else(|| node_for(tree, id));
    *known
}

fn focus_after_cover(
    tree: &Tree,
    current: AccessibilityId,
    known: &mut Option<NodeId>,
    covered: &mut Option<AccessibilityId>,
) -> Option<AccessibilityId> {
    let returned = covered.take_if(|id| is_focus_in_scope(tree, *id, None));
    if current == ACCESSIBILITY_ROOT_ID {
        return returned;
    }
    match known_node(tree, current, known) {
        Some(node) if is_visible(tree, node) => None,
        Some(_) => {
            *covered = Some(current);
            returned
                .or_else(|| visible_region(tree))
                .or(Some(ACCESSIBILITY_ROOT_ID))
        }
        None => returned,
    }
}

fn visible_region(tree: &Tree) -> Option<AccessibilityId> {
    let mut region = None;
    visible_tree(tree, |id, scope| {
        if region.is_none()
            && scope.is_none()
            && let Some(state) = tree.accessibility_state.get(&id)
            && state.a11y_focusable == Focusable::Enabled
            && tree.elements.get(&id).is_some_and(|element| {
                element.accessibility().builder.role() == AccessibilityRole::Region
            })
        {
            region = Some(state.a11y_id);
        }
    });
    region
}

impl DialogFocusPlugin {
    fn refresh(&mut self, id: u64, tree: &Tree, accessibility_updated: bool) {
        let Some(window) = self.windows.get_mut(&id) else {
            return;
        };
        let current = *window.platform.focused_accessibility_id.peek();
        // This runs on every redraw. Dialogs only open or close with a tree update, so until
        // the focus moves or a Tab waits there is nothing to do.
        if accessibility_updated
            && window.focus_request.waiting.is_none()
            && window.observed_focus == Some(current)
            && !self.tabs.borrow().contains_key(&id)
        {
            return;
        }
        window.focus_request.observe(current, accessibility_updated);
        let previous = window.observed_focus.replace(current);
        let revision = open_levels_revision();
        if window.revision != Some(revision) {
            window.revision = Some(revision);
            window.registered = mounted_dialogs(id);
        }
        let registered = window.registered.clone();
        let dialogs: Vec<_> = registered.iter().map(|(dialog, _)| *dialog).collect();
        let old_top = *window.active.active.peek();
        let registrations_changed = dialogs != window.dialogs;
        let stable_top = window.active_node.filter(|node| {
            !registrations_changed
                && old_top == dialogs.last().copied()
                && tree
                    .accessibility_state
                    .get(node)
                    .map(|state| state.a11y_id)
                    == old_top
                && visible_dialog(tree, *node)
        });
        let (active, active_node) = if let Some(node) = stable_top {
            (old_top, Some(node))
        } else {
            top_dialog(tree, &registered).map_or((None, None), |(id, node)| (Some(id), Some(node)))
        };
        let changed = registrations_changed || active != old_top;
        window.active_node = active_node;

        // The platform acknowledges focus asynchronously. Keep the latest intent
        // as the cursor so Tabs in adjacent event batches cannot start from stale focus.
        let pending = window
            .focus_request
            .waiting
            .filter(|&id| is_focus_in_scope(tree, id, active));
        window.left_field_in = if changed {
            None
        } else {
            left_field_in(tree, current, previous, active, window.left_field_in)
        };
        let mut target = pending.unwrap_or(current);
        if changed {
            window.active.active.set_if_modified(active);
            target = reconcile_focus(window, tree, target, old_top, active, &registered);
            window.dialogs = dialogs;
        } else if pending.is_none()
            && active.is_some()
            && (previous != Some(current) || window.focus_request.waiting.is_some())
            && !is_focus_in_scope(tree, current, active)
        {
            // Native accessibility can directly focus an older dialog or the
            // retained page. Redirect it as soon as Freya reports the change.
            target = window
                .left_field_in
                .or(previous)
                .filter(|&id| is_focus_in_scope(tree, id, active))
                .or(active)
                .unwrap_or(ACCESSIBILITY_ROOT_ID);
        } else if pending.is_none()
            && active.is_none()
            && let Some(moved) = focus_after_cover(
                tree,
                current,
                &mut window.focused_node,
                &mut window.covered_focus,
            )
        {
            target = moved;
        }

        if let Some(tabs) = self.tabs.borrow_mut().remove(&id) {
            let order = tab_order(tree, active);
            let mut origin = tab_anchor(tree, target, &order);
            for backward in tabs {
                if let Some(next) = next_focus(&order, origin, backward) {
                    target = next;
                    origin = next;
                }
            }
        }

        if *window.controller.peek()
            && window.left_field_in.is_none()
            && let Some(control) = first_control_inside(tree, target, active)
        {
            target = control;
        }

        PATHS.with_borrow_mut(|paths| {
            let path = paths.entry(id).or_default();
            if changed || path.target != Some(current) {
                *path = FocusPath {
                    target: Some(current),
                    ancestors: node_for(tree, current)
                        .into_iter()
                        .flat_map(|node| ancestors(tree, node))
                        .filter_map(|node| tree.accessibility_state.get(&node))
                        .map(|state| state.a11y_id)
                        .collect(),
                };
            }
        });
        if let Some(target) = window.focus_request.next_request(current, previous, target) {
            window.platform.send(UserEvent::FocusAccessibilityNode(
                AccessibilityFocusStrategy::Node(target),
            ));
        }
    }
}

fn reconcile_focus(
    window: &mut WindowFocus,
    tree: &Tree,
    current: AccessibilityId,
    old_top: Option<AccessibilityId>,
    active: Option<AccessibilityId>,
    registered: &[(AccessibilityId, AccessibilityId)],
) -> AccessibilityId {
    let closed_top = old_top.filter(|old| !registered.iter().any(|(id, _)| id == old));
    for &(dialog, captured) in registered {
        window.origins.entry(dialog).or_insert_with(|| {
            let parent = node_for(tree, captured)
                .and_then(|node| containing_dialog(tree, node))
                .or_else(|| {
                    (!is_mounted(tree, captured) && Some(dialog) == active)
                        .then_some(closed_top)
                        .flatten()
                });
            FocusOrigin {
                control: captured,
                dialog: parent,
            }
        });
    }

    let restore = closed_top.and_then(|closed| {
        find_focus_origin(&window.origins, closed, |id| {
            is_focus_in_scope(tree, id, active)
        })
    });
    collapse_closed_origins(&mut window.origins, registered);

    // A mounted workspace can gain or lose modal scope around a focused control.
    // Only restore the opener when focus actually left the new scope.
    if current != ACCESSIBILITY_ROOT_ID && is_focus_in_scope(tree, current, active) {
        current
    } else if let Some(opened) = active.filter(|id| !window.dialogs.contains(id)) {
        auto_focused_inside(tree, opened).unwrap_or(opened)
    } else if let Some(restore) = restore {
        restore
    } else {
        active.unwrap_or(ACCESSIBILITY_ROOT_ID)
    }
}

/// The opener can be inside a dialog that closes in the same tree update.
fn find_focus_origin(
    origins: &HashMap<AccessibilityId, FocusOrigin>,
    mut dialog: AccessibilityId,
    mut eligible: impl FnMut(AccessibilityId) -> bool,
) -> Option<AccessibilityId> {
    for _ in 0..origins.len() {
        let origin = origins.get(&dialog)?;
        if eligible(origin.control) {
            return Some(origin.control);
        }
        dialog = origin.dialog?;
    }
    None
}

fn collapse_closed_origins(
    origins: &mut HashMap<AccessibilityId, FocusOrigin>,
    registered: &[(AccessibilityId, AccessibilityId)],
) {
    let mounted = |id| registered.iter().any(|&(dialog, _)| dialog == id);
    if origins.keys().all(|&id| mounted(id)) {
        return;
    }
    let previous = origins.clone();
    origins.retain(|&id, origin| {
        if !mounted(id) {
            return false;
        }
        for _ in 0..previous.len() {
            let Some(parent) = origin.dialog.filter(|&parent| !mounted(parent)) else {
                break;
            };
            *origin = previous.get(&parent).copied().unwrap_or(FocusOrigin {
                control: ACCESSIBILITY_ROOT_ID,
                dialog: None,
            });
        }
        true
    });
}
fn node_for(tree: &Tree, id: AccessibilityId) -> Option<NodeId> {
    tree.accessibility_state
        .iter()
        .find_map(|(&node, state)| (state.a11y_id == id).then_some(node))
}

fn ancestors(tree: &Tree, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
    std::iter::successors(Some(node), |node| tree.parents.get(node).copied())
}

fn is_mounted(tree: &Tree, id: AccessibilityId) -> bool {
    id == ACCESSIBILITY_ROOT_ID || node_for(tree, id).is_some()
}

fn is_focus_in_scope(tree: &Tree, id: AccessibilityId, active: Option<AccessibilityId>) -> bool {
    if id == ACCESSIBILITY_ROOT_ID {
        return active.is_none();
    }
    let Some(node) = node_for(tree, id) else {
        return false;
    };
    tree.accessibility_state
        .get(&node)
        .is_some_and(|state| state.a11y_focusable == Focusable::Enabled)
        && tree
            .elements
            .get(&node)
            .is_some_and(|element| !element.accessibility().builder.is_disabled())
        && is_visible(tree, node)
        && containing_dialog(tree, node) == active
}

fn containing_dialog(tree: &Tree, node: NodeId) -> Option<AccessibilityId> {
    ancestors(tree, node).find_map(|node| {
        tree.elements
            .get(&node)
            .filter(|element| element.accessibility().builder.is_modal())?;
        tree.accessibility_state
            .get(&node)
            .map(|state| state.a11y_id)
    })
}

fn is_visible(tree: &Tree, node: NodeId) -> bool {
    ancestors(tree, node).all(|node| {
        tree.elements
            .get(&node)
            .is_some_and(|element| !element.accessibility().builder.is_hidden())
    })
}

fn visible_dialog(tree: &Tree, node: NodeId) -> bool {
    tree.elements
        .get(&node)
        .is_some_and(|element| element.accessibility().builder.is_modal())
        && is_visible(tree, node)
}

fn visible_tree(tree: &Tree, mut visit: impl FnMut(NodeId, Option<AccessibilityId>)) {
    let mut pending = vec![(NodeId::ROOT, None)];
    while let Some((id, parent_dialog)) = pending.pop() {
        let Some(element) = tree.elements.get(&id) else {
            continue;
        };
        let access = element.accessibility();
        if access.builder.is_hidden() {
            continue;
        }
        let modal = access.builder.is_modal();
        let scope = if modal {
            tree.accessibility_state.get(&id).map(|state| state.a11y_id)
        } else {
            parent_dialog
        };
        visit(id, scope);
        if let Some(children) = tree.children.get(&id) {
            pending.extend(children.iter().rev().map(|&id| (id, scope)));
        }
    }
}

fn top_dialog(
    tree: &Tree,
    registered: &[(AccessibilityId, AccessibilityId)],
) -> Option<(AccessibilityId, NodeId)> {
    // Registration order is the same order used to paint each dialog band.
    registered.iter().rev().find_map(|&(id, _)| {
        let node = node_for(tree, id)?;
        visible_dialog(tree, node).then_some((id, node))
    })
}

fn tab_order(tree: &Tree, active: Option<AccessibilityId>) -> Vec<AccessibilityId> {
    let mut controls = Vec::new();
    visible_tree(tree, |id, scope| {
        if scope == active
            && let Some(state) = tree.accessibility_state.get(&id)
            && state.a11y_focusable == Focusable::Enabled
            && tree
                .elements
                .get(&id)
                .is_some_and(|element| !element.accessibility().builder.is_disabled())
        {
            controls.push((state.a11y_id, state.a11y_member_of));
        }
    });
    let enabled: HashSet<_> = controls.iter().map(|&(id, _)| id).collect();
    let mut visited = HashSet::new();
    controls
        .into_iter()
        .filter_map(|(id, group)| {
            let anchor = group.filter(|group| enabled.contains(group)).unwrap_or(id);
            visited.insert(anchor).then_some(anchor)
        })
        .collect()
}

fn first_control_inside(
    tree: &Tree,
    container: AccessibilityId,
    active: Option<AccessibilityId>,
) -> Option<AccessibilityId> {
    let node = node_for(tree, container)?;
    let role = tree.elements.get(&node)?.accessibility().builder.role();
    if !matches!(role, AccessibilityRole::Dialog | AccessibilityRole::Region) {
        return None;
    }
    tab_order(tree, active).into_iter().find(|&id| {
        id != container
            && node_for(tree, id)
                .is_some_and(|control| ancestors(tree, control).any(|parent| parent == node))
    })
}

fn left_field_in(
    tree: &Tree,
    current: AccessibilityId,
    previous: Option<AccessibilityId>,
    active: Option<AccessibilityId>,
    left: Option<AccessibilityId>,
) -> Option<AccessibilityId> {
    if current != ACCESSIBILITY_ROOT_ID && Some(current) != active {
        return None;
    }
    let left_field = previous.is_some_and(|id| {
        is_focus_in_scope(tree, id, active)
            && node_for(tree, id)
                .and_then(|node| tree.elements.get(&node))
                .is_some_and(|element| {
                    crate::ui::is_text_entry(element.accessibility().builder.role())
                })
    });
    if left_field { active } else { left }
}

fn auto_focused_inside(tree: &Tree, dialog: AccessibilityId) -> Option<AccessibilityId> {
    let mut found = None;
    visible_tree(tree, |node, scope| {
        if found.is_none()
            && scope == Some(dialog)
            && tree
                .elements
                .get(&node)
                .is_some_and(|element| element.accessibility().a11y_auto_focus)
            && let Some(state) = tree.accessibility_state.get(&node)
            && state.a11y_id != dialog
            && is_focus_in_scope(tree, state.a11y_id, scope)
        {
            found = Some(state.a11y_id);
        }
    });
    found
}

fn tab_anchor(tree: &Tree, current: AccessibilityId, order: &[AccessibilityId]) -> AccessibilityId {
    node_for(tree, current)
        .and_then(|node| tree.accessibility_state.get(&node))
        .and_then(|state| state.a11y_member_of)
        .filter(|group| order.contains(group))
        .unwrap_or(current)
}

fn next_focus(
    order: &[AccessibilityId],
    current: AccessibilityId,
    backward: bool,
) -> Option<AccessibilityId> {
    let index = order.iter().position(|&id| id == current);
    if backward {
        index
            .and_then(|index| index.checked_sub(1))
            .and_then(|index| order.get(index))
            .or_else(|| order.last())
            .copied()
    } else {
        index
            .and_then(|index| order.get(index + 1))
            .or_else(|| order.first())
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use freya_core::integration::Runner;

    use super::*;

    const DIALOG: AccessibilityId = AccessibilityId(900_601);
    const PAGE: AccessibilityId = AccessibilityId(900_602);
    const OUTSIDE: AccessibilityId = AccessibilityId(900_603);
    const IN_PAGE: AccessibilityId = AccessibilityId(900_604);
    const IN_DIALOG: AccessibilityId = AccessibilityId(900_605);

    fn control(id: AccessibilityId) -> Rect {
        rect()
            .a11y_id(id)
            .a11y_role(AccessibilityRole::Button)
            .a11y_focusable(true)
    }

    fn app() -> Element {
        rect()
            .child(control(OUTSIDE))
            .child(
                rect()
                    .a11y_id(PAGE)
                    .a11y_role(AccessibilityRole::Region)
                    .a11y_focusable(true)
                    .child(rect().child(control(IN_PAGE))),
            )
            .child(
                rect()
                    .a11y_id(DIALOG)
                    .a11y_role(AccessibilityRole::Dialog)
                    .a11y_builder(|node| node.set_modal())
                    .a11y_focusable(true)
                    .child(rect().child(control(IN_DIALOG))),
            )
            .into_element()
    }

    #[test]
    fn a_controller_enters_the_focused_page_or_dialog() {
        let mut runner = Runner::new(app);
        let mut tree = Tree::default();
        runner.provide_root_context(|| tree.accessibility_generator.clone());
        let mutations = runner.sync_and_update();
        runner.run_in(|| tree.apply_mutations(mutations, 1.));

        assert_eq!(first_control_inside(&tree, PAGE, None), Some(IN_PAGE));
        assert_eq!(
            first_control_inside(&tree, DIALOG, Some(DIALOG)),
            Some(IN_DIALOG)
        );
        assert_eq!(first_control_inside(&tree, IN_PAGE, None), None);
        assert_eq!(first_control_inside(&tree, OUTSIDE, None), None);
    }

    #[test]
    fn leaving_a_text_field_rests_on_its_dialog() {
        fn field_app() -> Element {
            rect()
                .child(
                    rect()
                        .a11y_id(DIALOG)
                        .a11y_role(AccessibilityRole::Dialog)
                        .a11y_builder(|node| node.set_modal())
                        .a11y_focusable(true)
                        .child(control(IN_DIALOG).a11y_role(AccessibilityRole::TextInput))
                        .child(control(IN_PAGE)),
                )
                .into_element()
        }

        let mut runner = Runner::new(field_app);
        let mut tree = Tree::default();
        runner.provide_root_context(|| tree.accessibility_generator.clone());
        let mutations = runner.sync_and_update();
        runner.run_in(|| tree.apply_mutations(mutations, 1.));

        let root = ACCESSIBILITY_ROOT_ID;
        let next = |current, previous, left| {
            left_field_in(&tree, current, Some(previous), Some(DIALOG), left)
        };
        assert_eq!(next(root, IN_DIALOG, None), Some(DIALOG));
        assert_eq!(next(root, root, Some(DIALOG)), Some(DIALOG));
        assert_eq!(next(DIALOG, root, Some(DIALOG)), Some(DIALOG));
        assert_eq!(next(DIALOG, IN_DIALOG, None), Some(DIALOG));
        assert_eq!(next(IN_PAGE, DIALOG, Some(DIALOG)), None);
        assert_eq!(next(root, IN_PAGE, None), None);
    }

    #[test]
    fn a_new_dialog_hands_focus_to_its_auto_focused_control() {
        fn dialog_app() -> Element {
            let auto_focus = use_consume::<State<bool>>();
            rect()
                .child(control(OUTSIDE).a11y_auto_focus(true))
                .child(
                    rect()
                        .a11y_id(DIALOG)
                        .a11y_role(AccessibilityRole::Dialog)
                        .a11y_builder(|node| node.set_modal())
                        .a11y_focusable(true)
                        .a11y_auto_focus(true)
                        .child(control(IN_PAGE))
                        .child(control(IN_DIALOG).a11y_auto_focus(auto_focus())),
                )
                .into_element()
        }

        for (auto_focus, expected) in [(true, Some(IN_DIALOG)), (false, None)] {
            let mut runner = Runner::new(dialog_app);
            let mut tree = Tree::default();
            runner.provide_root_context(|| tree.accessibility_generator.clone());
            runner.provide_root_context(|| State::create(auto_focus));
            let mutations = runner.sync_and_update();
            runner.run_in(|| tree.apply_mutations(mutations, 1.));
            assert_eq!(auto_focused_inside(&tree, DIALOG), expected);
        }
    }

    #[test]
    fn focus_leaves_a_covered_page_and_returns_when_it_is_uncovered() {
        fn covered_app() -> Element {
            let covered = use_consume::<State<bool>>();
            rect()
                .child(
                    rect()
                        .maybe(covered(), |el| el.a11y_builder(|node| node.set_hidden()))
                        .child(control(OUTSIDE)),
                )
                .maybe_child(covered().then(|| {
                    rect()
                        .a11y_id(PAGE)
                        .a11y_role(AccessibilityRole::Region)
                        .a11y_focusable(true)
                        .child(control(IN_PAGE))
                }))
                .into_element()
        }

        let mut runner = Runner::new(covered_app);
        let mut tree = Tree::default();
        runner.provide_root_context(|| tree.accessibility_generator.clone());
        let mut covered = runner.provide_root_context(|| State::create(false));
        let mut update = |tree: &mut Tree, value| {
            runner.run_in(|| covered.set_if_modified(value));
            runner.handle_events_immediately();
            let mutations = runner.sync_and_update();
            runner.run_in(|| tree.apply_mutations(mutations, 1.));
        };
        let (mut known, mut saved) = (None, None);

        update(&mut tree, false);
        let moved = focus_after_cover(&tree, OUTSIDE, &mut known, &mut saved);
        assert_eq!((moved, saved), (None, None));

        update(&mut tree, true);
        let moved = focus_after_cover(&tree, OUTSIDE, &mut known, &mut saved);
        assert_eq!((moved, saved), (Some(PAGE), Some(OUTSIDE)));
        assert_eq!(first_control_inside(&tree, PAGE, None), Some(IN_PAGE));
        let moved = focus_after_cover(&tree, IN_PAGE, &mut known, &mut saved);
        assert_eq!((moved, saved), (None, Some(OUTSIDE)));

        update(&mut tree, false);
        let moved = focus_after_cover(&tree, IN_PAGE, &mut known, &mut saved);
        assert_eq!((moved, saved), (Some(OUTSIDE), None));
    }

    #[test]
    fn control_bounds_follow_a_control_while_its_popup_moves() {
        let mut runner = Runner::new(app);
        let mut tree = Tree::default();
        runner.provide_root_context(|| tree.accessibility_generator.clone());
        let mutations = runner.sync_and_update();
        runner.run_in(|| tree.apply_mutations(mutations, 1.));

        let node = node_for(&tree, IN_DIALOG).unwrap();
        let mut known = None;
        for top in [8., 0.] {
            tree.layout.results.entry(node).or_default().area.origin.y = top;
            let bounds = control_bounds(&tree, IN_DIALOG, &mut known).unwrap();
            assert_eq!(bounds.y0, f64::from(top));
        }

        let other = node_for(&tree, OUTSIDE).unwrap();
        tree.layout.results.entry(other).or_default().area.origin.y = 40.;
        let bounds = control_bounds(&tree, OUTSIDE, &mut known).unwrap();
        assert_eq!(bounds.y0, 40.);
    }
}
