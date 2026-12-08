use std::cell::RefCell;
use std::rc::Rc;

use freya::prelude::*;

use super::{EnclosingOverlays, OverlayClaims, use_enclosing_overlays};

/// The search fields on screen, so Ctrl/Cmd+F and Ctrl/Cmd+L can focus one from
/// anywhere. The newest wins: a page's search mounts after the shell's, a
/// popup's after the page's.
#[derive(Clone, Default)]
pub struct SearchTargets(Rc<RefCell<Targets>>);

#[derive(Default)]
struct Targets {
    next: u64,
    entries: Vec<Target>,
}

struct Target {
    token: u64,
    id: AccessibilityId,
    enclosing: EnclosingOverlays,
    covered: Option<State<bool>>,
    active: bool,
}

impl SearchTargets {
    fn register(
        &self,
        id: AccessibilityId,
        enclosing: EnclosingOverlays,
        covered: Option<State<bool>>,
    ) -> u64 {
        let mut targets = self.0.borrow_mut();
        targets.next += 1;
        let token = targets.next;
        targets.entries.push(Target {
            token,
            id,
            enclosing,
            covered,
            active: true,
        });
        token
    }

    fn set_active(&self, token: u64, active: bool) {
        if let Some(target) = self
            .0
            .borrow_mut()
            .entries
            .iter_mut()
            .find(|target| target.token == token)
        {
            target.active = active;
        }
    }

    fn unregister(&self, token: u64) {
        self.0
            .borrow_mut()
            .entries
            .retain(|target| target.token != token);
    }

    /// Focuses the newest field no overlay covers and returns whether there was one.
    pub fn focus(&self, claims: &OverlayClaims) -> bool {
        let id = self
            .0
            .borrow()
            .entries
            .iter()
            .rfind(|target| {
                target.active
                    && target.covered.is_none_or(|covered| !*covered.peek())
                    && target.enclosing.on_top(claims)
            })
            .map(|target| target.id);
        if let Some(id) = id {
            id.request_focus();
        }
        id.is_some()
    }
}

pub fn use_provide_search_targets() {
    use_provide_root_context(SearchTargets::default);
}

/// Falls back to a detached list outside `RootLayout`, where nothing reads it.
pub fn use_search_targets() -> SearchTargets {
    try_consume_root_context::<SearchTargets>().unwrap_or_default()
}

/// Offers the field `id` to the search shortcut while it is mounted and `active`.
pub fn use_search_target(id: AccessibilityId, active: bool) {
    let targets = use_hook(use_search_targets);
    let enclosing = use_enclosing_overlays();
    let covered = try_consume_context::<crate::layout::CoveredPage>().map(|page| page.0);
    let token = use_hook({
        let targets = targets.clone();
        move || targets.register(id, enclosing, covered)
    });
    targets.set_active(token, active);
    use_drop(move || targets.unregister(token));
}

#[cfg(test)]
mod tests {
    use freya_testing::prelude::*;

    use super::*;
    use crate::components::{OverlayPopup, TextInput};
    use crate::hooks::{use_overlay_claims, use_provide_overlay_claims};
    use crate::keyboard_shortcuts::{AppShortcut, app_shortcut};

    const SHELL: AccessibilityId = AccessibilityId(900_001);
    const PAGE: AccessibilityId = AccessibilityId(900_002);
    const POPUP: AccessibilityId = AccessibilityId(900_003);
    const OTHER: AccessibilityId = AccessibilityId(900_004);

    #[derive(Clone, Copy, PartialEq)]
    enum Popup {
        Closed,
        Plain,
        WithSearch,
    }

    #[derive(Clone, Copy)]
    struct Scene {
        page: State<bool>,
        page_enabled: State<bool>,
        page_covered: State<bool>,
        popup: State<Popup>,
        settings_opened: State<u32>,
    }

    fn field(id: AccessibilityId, search: bool) -> TextInput {
        let input = TextInput::new(use_state(String::new)).a11y_id(id);
        if search { input.search() } else { input }
    }

    #[derive(PartialEq)]
    struct Page;
    impl Component for Page {
        fn render(&self) -> impl IntoElement {
            let scene = use_consume::<Scene>();
            use_provide_context(|| crate::layout::CoveredPage(scene.page_covered));
            rect()
                .child(field(PAGE, true).enabled(*scene.page_enabled.read()))
                .child(field(OTHER, false))
        }
    }

    fn popup_view(with_search: bool) -> Element {
        OverlayPopup::new()
            .maybe_child(with_search.then(|| SearchField(POPUP)))
            .into_element()
    }

    #[derive(PartialEq)]
    struct SearchField(AccessibilityId);
    impl Component for SearchField {
        fn render(&self) -> impl IntoElement {
            field(self.0, true)
        }
    }

    fn app() -> impl IntoElement {
        use_provide_overlay_claims();
        use_provide_search_targets();
        let scene = use_consume::<Scene>();
        let targets = use_search_targets();
        let claims = use_overlay_claims();
        let popup = *scene.popup.read();
        let mut settings_opened = scene.settings_opened;
        rect()
            .on_global_key_down(move |e: Event<KeyboardEventData>| {
                match app_shortcut(&e.key, e.code, e.modifiers, Modifiers::ctrl_or_meta()) {
                    Some(AppShortcut::FocusSearch) => {
                        if targets.focus(&claims) {
                            e.prevent_default();
                        }
                    }
                    Some(AppShortcut::OpenSettings) => *settings_opened.write() += 1,
                    None => {}
                }
            })
            .child(field(SHELL, true))
            .maybe_child(scene.page.read().then(|| Page.into_element()))
            .maybe_child(match popup {
                Popup::Closed => None,
                Popup::Plain => Some(popup_view(false)),
                Popup::WithSearch => Some(popup_view(true)),
            })
    }

    fn launch() -> (TestingRunner, Scene) {
        let (mut test, scene) = TestingRunner::new(
            app,
            Size2D::new(400., 400.),
            |runner| {
                runner.provide_root_context(|| Scene {
                    page: State::create(true),
                    page_enabled: State::create(true),
                    page_covered: State::create(false),
                    popup: State::create(Popup::Closed),
                    settings_opened: State::create(0),
                })
            },
            1.,
        );
        test.sync_and_update();
        (test, scene)
    }

    fn chord(test: &mut TestingRunner, key: &str, code: Code) {
        test.send_event(PlatformEvent::Keyboard {
            name: KeyboardEventName::KeyDown,
            key: Key::Character(key.into()),
            code,
            modifiers: Modifiers::ctrl_or_meta(),
        });
        settle(test);
    }

    /// A focus request lands on the sync after the one that ran the handler.
    fn settle(test: &mut TestingRunner) {
        test.sync_and_update();
        test.sync_and_update();
    }

    fn focused(test: &TestingRunner) -> AccessibilityId {
        test.run_in(|| {
            *Platform::get()
                .current_window()
                .focused_accessibility_id
                .peek()
        })
    }

    fn set<T: 'static>(test: &mut TestingRunner, mut state: State<T>, value: T) {
        test.run_in(move || state.set(value));
        settle(test);
    }

    #[test]
    fn the_newest_enabled_search_takes_the_focus_while_typing() {
        let (mut test, scene) = launch();
        test.run_in(|| OTHER.request_focus());
        settle(&mut test);
        chord(&mut test, "f", Code::KeyF);
        assert_eq!(focused(&test), PAGE);
        set(&mut test, scene.page_enabled, false);
        chord(&mut test, "l", Code::KeyL);
        assert_eq!(focused(&test), SHELL);
        set(&mut test, scene.page, false);
        chord(&mut test, ",", Code::Comma);
        assert_eq!(test.run_in(|| *scene.settings_opened.peek()), 1);
    }

    #[test]
    fn the_search_shortcut_skips_a_covered_page_without_unmounting_it() {
        let (mut test, scene) = launch();
        chord(&mut test, "f", Code::KeyF);
        assert_eq!(focused(&test), PAGE);
        set(&mut test, scene.page_covered, true);
        chord(&mut test, "f", Code::KeyF);
        assert_eq!(focused(&test), SHELL);
        set(&mut test, scene.page_covered, false);
        chord(&mut test, "f", Code::KeyF);
        assert_eq!(focused(&test), PAGE);
    }

    #[test]
    fn ctrl_k_focuses_the_search_too() {
        let (mut test, _scene) = launch();
        test.run_in(|| OTHER.request_focus());
        settle(&mut test);
        chord(&mut test, "k", Code::KeyK);
        assert_eq!(focused(&test), PAGE);
    }

    #[test]
    fn a_popup_search_wins_then_hands_back_when_it_closes() {
        let (mut test, scene) = launch();
        set(&mut test, scene.popup, Popup::WithSearch);
        chord(&mut test, "f", Code::KeyF);
        assert_eq!(focused(&test), POPUP);
        set(&mut test, scene.popup, Popup::Closed);
        chord(&mut test, "f", Code::KeyF);
        assert_eq!(focused(&test), PAGE);
    }

    #[test]
    fn a_page_mounted_behind_a_popup_stays_covered_until_it_closes() {
        let (mut test, scene) = launch();
        set(&mut test, scene.page, false);
        set(&mut test, scene.popup, Popup::Plain);
        set(&mut test, scene.page, true);
        let before = focused(&test);
        chord(&mut test, "f", Code::KeyF);
        assert_eq!(focused(&test), before);
        set(&mut test, scene.popup, Popup::Closed);
        chord(&mut test, "f", Code::KeyF);
        assert_eq!(focused(&test), PAGE);
    }
}
