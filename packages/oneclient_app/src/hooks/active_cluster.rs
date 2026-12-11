use std::collections::{HashMap, HashSet};

use freya::prelude::*;
use oneclient_common::domain::GameLoader;
use oneclient_content::packages::ProviderId;
use oneclient_content::packages::types::{SearchSide, SearchSort};
use oneclient_db::models::ClusterId;

use crate::hooks::ClusterAction;

#[derive(Clone)]
pub struct ActiveClusterState(pub State<Option<ClusterId>>);

pub fn use_provide_active_cluster(active: ActiveClusterState) {
    use_hook(move || provide_root_context(active));
}

pub fn use_active_cluster_id() -> State<Option<ClusterId>> {
    consume_root_context::<ActiveClusterState>().0
}

/// Startup curtain stays up past the Startup route until home content settles
/// so the app never reveals a half-populated home
#[derive(Clone, Copy)]
pub struct SplashState {
    pub active: State<bool>,
    pub home_ready: State<bool>,
}

pub fn use_provide_splash(state: SplashState) {
    use_provide_root_context(move || state);
}

pub fn use_splash() -> SplashState {
    consume_root_context::<SplashState>()
}

/// The settings value the window was built from, carried in from startup because
/// the settings channel is still on its defaults during the first frames
#[derive(Clone, Copy)]
pub struct StartMaximizedState(pub bool);

pub fn use_provide_start_maximized(state: StartMaximizedState) {
    use_provide_root_context(move || state);
}

pub fn use_start_maximized() -> bool {
    consume_root_context::<StartMaximizedState>().0
}

pub const BROWSER_COMPAT_DEFAULT: bool = true;

#[derive(Clone)]
pub struct BrowserCompatState(pub State<bool>);

pub fn use_provide_browser_compat(state: BrowserCompatState) {
    use_hook(move || provide_root_context(state));
}

pub fn use_browser_compat() -> State<bool> {
    consume_root_context::<BrowserCompatState>().0
}

#[derive(Clone)]
pub struct BrowserTypeState(pub State<String>);

pub fn use_provide_browser_type(state: BrowserTypeState) {
    use_hook(move || provide_root_context(state));
}

pub fn use_browser_type() -> State<String> {
    consume_root_context::<BrowserTypeState>().0
}

#[derive(Clone)]
pub struct DataPackWorldState(pub State<HashMap<ClusterId, String>>);

pub fn use_provide_datapack_world(state: DataPackWorldState) {
    use_hook(move || provide_root_context(state));
}

pub fn use_datapack_world() -> State<HashMap<ClusterId, String>> {
    consume_root_context::<DataPackWorldState>().0
}

#[derive(Clone, Copy, PartialEq)]
pub struct LinkConfirmState(State<Option<LinkConfirmRequest>>);

#[derive(Clone)]
pub(crate) struct LinkConfirmRequest {
    pub(crate) url: String,
    pub(crate) from_toast: bool,
    pub(crate) generation: u64,
}

impl LinkConfirmState {
    pub fn set(&mut self, url: Option<String>) {
        if let Some(url) = url {
            self.open(url, false);
        } else {
            self.0.set(None);
        }
    }

    pub(crate) fn open(&mut self, url: String, from_toast: bool) {
        let generation = self
            .0
            .peek()
            .as_ref()
            .map_or(0, |request| request.generation.wrapping_add(1));
        self.0.set(Some(LinkConfirmRequest {
            url,
            from_toast,
            generation,
        }));
    }

    pub(crate) fn request(self) -> Option<LinkConfirmRequest> {
        self.0.read().clone()
    }
}

pub fn use_provide_link_confirm() {
    let state = use_state(|| None);
    use_provide_root_context(move || LinkConfirmState(state));
}

pub fn use_link_confirm() -> LinkConfirmState {
    consume_root_context::<LinkConfirmState>()
}

/// The disable the user is being asked about, if any.
///
/// Root-owned like the link confirmation, and for the same reason: the question
/// is raised from a package row that is free to scroll out of the list — or be
/// filtered away by the answer — while it is still on screen.
#[derive(Clone)]
pub struct DisableConfirmState(pub State<Option<crate::disable::PendingDisable>>);

pub fn use_provide_disable_confirm(state: DisableConfirmState) {
    use_provide_root_context(move || state.clone());
}

pub fn use_disable_confirm() -> State<Option<crate::disable::PendingDisable>> {
    consume_root_context::<DisableConfirmState>().0
}

#[derive(Clone, Copy, PartialEq)]
pub enum EssentialGuardKind {
    Disable,
    Remove,
}

#[derive(Clone, PartialEq)]
pub struct PendingEssential {
    pub name: String,
    pub body: String,
    pub kind: EssentialGuardKind,
    pub then: Guarded,
}

#[derive(Clone, PartialEq)]
pub enum Guarded {
    Mutate(ClusterAction),
    Disable(crate::disable::DisableRequest),
}

#[derive(Clone)]
pub struct EssentialGuardState(pub State<Option<PendingEssential>>);

pub fn use_provide_essential_guard(state: EssentialGuardState) {
    use_provide_root_context(move || state.clone());
}

pub fn use_essential_guard() -> State<Option<PendingEssential>> {
    consume_root_context::<EssentialGuardState>().0
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SearchOverride {
    pub loader: Option<GameLoader>,
    pub version: Option<String>,
}

#[derive(Clone)]
pub struct BrowserUiState {
    pub query: String,
    pub provider: ProviderId,
    pub categories: Vec<String>,
    pub parked_categories: HashMap<ProviderId, Vec<String>>,
    pub sort: SearchSort,
    pub loader: Option<GameLoader>,
    pub side: Option<SearchSide>,
    pub search_override: Option<SearchOverride>,
    pub page: usize,
}

impl Default for BrowserUiState {
    fn default() -> Self {
        Self {
            query: String::new(),
            provider: ProviderId::Modrinth,
            categories: Vec::new(),
            parked_categories: HashMap::new(),
            sort: SearchSort::Relevance,
            loader: None,
            side: None,
            search_override: None,
            page: 0,
        }
    }
}

#[derive(Clone)]
pub struct BrowserStateStore(pub State<HashMap<String, BrowserUiState>>);

pub fn use_provide_browser_state(store: BrowserStateStore) {
    use_hook(move || provide_root_context(store));
}

pub fn use_browser_state_store() -> State<HashMap<String, BrowserUiState>> {
    consume_root_context::<BrowserStateStore>().0
}

#[derive(Clone)]
pub struct OnboardingSelectionState {
    pub selected: State<HashSet<String>>,
    /// Until set the shell keeps re-deriving `selected` from the catalog so a
    /// late-settling bundle list still gets the right defaults
    pub user_touched: State<bool>,
    /// `None` means "no migration decision yet"
    pub importing_client: State<bool>,
    pub migrated_categories: State<Option<Vec<String>>>,
    pub language: State<String>,
    pub reduce_motion: State<bool>,
    /// `None` = don't import
    pub import_folder: State<Option<String>>,
    pub import_dedicated: State<bool>,
    /// Which instances come over from which launchers, and how; starting
    /// fresh until the player picks a source
    pub import_plan: State<crate::view::onboarding::ImportPlan>,
    /// Installs the player pointed at by hand, on top of the ones found
    pub import_extra: State<Vec<oneclient_core::ExternalDetection>>,
    pub picks_location: State<bool>,
    pub chrome_opacity: State<f32>,
}

pub fn use_provide_onboarding_selection(state: OnboardingSelectionState) {
    use_hook(move || provide_root_context(state));
}

pub fn use_onboarding_selection() -> OnboardingSelectionState {
    consume_root_context::<OnboardingSelectionState>()
}

#[cfg(test)]
mod tests {
    use freya_testing::TestingRunner;

    use super::*;

    #[test]
    fn toast_link_elevation_does_not_carry_over_to_the_next_request() {
        let mut runner = freya_testing::launch_test(|| {
            use_provide_link_confirm();
            rect()
        });
        runner.sync_and_update();
        runner.run_in(|| {
            let mut link = use_link_confirm();
            link.open("https://polyfrost.org".into(), true);
            let elevated = link.request().unwrap();
            assert!(elevated.from_toast);

            link.set(Some(elevated.url));
            let ordinary = link.request().unwrap();
            assert!(!ordinary.from_toast);
            assert_ne!(ordinary.generation, elevated.generation);

            link.set(None);
            assert!(link.request().is_none());
        });
    }

    /// Stands in for a route layout: it owns the state and publishes it as a root
    /// context, so unmounting it drops the value the context still points at
    #[derive(PartialEq)]
    struct Shell;

    impl Component for Shell {
        fn render(&self) -> impl IntoElement {
            let active = use_state(|| None::<ClusterId>);
            use_provide_active_cluster(ActiveClusterState(active));
            rect().child(Reader)
        }
    }

    #[derive(PartialEq)]
    struct Reader;

    impl Component for Reader {
        fn render(&self) -> impl IntoElement {
            let active = *use_active_cluster_id().read();
            label().text(format!("{active:?}"))
        }
    }

    fn app() -> impl IntoElement {
        let mounted = use_consume::<State<bool>>();
        rect().maybe_child(mounted().then(|| Shell.into_element()))
    }

    #[test]
    fn a_remounted_shell_replaces_the_dropped_root_state() {
        let (mut test, mut mounted) = TestingRunner::new(
            app,
            Size2D::new(300., 300.),
            |runner| runner.provide_root_context(|| State::create(true)),
            1.,
        );
        test.sync_and_update();

        // Leaving the shell drops the state the root context holds
        test.run_in(|| mounted.set(false));
        test.sync_and_update();

        // Coming back must not hand the reader that dropped state
        test.run_in(|| mounted.set(true));
        test.sync_and_update();
    }
}
