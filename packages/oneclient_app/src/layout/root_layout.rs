use freya::prelude::*;
use freya::router::*;

use crate::components::{
    AccountSwitcher, BlockedDownloadsPopup, BundleChoicesPopup, ClusterUpdatePopup, ControlCenter,
    FlaggedInstallPopup, GenericPromptOverlay, IncompatibleInstallPopup, InviteJoinPopup,
    JavaPromptOverlay, MicrosoftJavaPromptOverlay, ModpackConfirmPopup, NotificationCenter,
    OptionalModsPopup, PackageUpdatePopup, ReleaseMigrationPopup, SplashCurtain, StatusBar, Toasts,
    TooltipHost, UnpublishedImportPopup, UpdatePromptOverlay, use_provide_home_stack,
    use_provide_tooltips,
};
use crate::hooks::{
    SplashState, use_provide_overlay_claims, use_provide_search_targets, use_provide_splash,
};
use crate::layout::{
    ControllerPrompts, ControllerSupport, HomeArtPrefetch, PendingLaunchDriver, SharedFocusRing,
    use_ipc_commands, use_provide_back_trail,
};
use crate::motion::AnimationClockDriver;
use crate::routes::Route;
use crate::theme::colors;

#[derive(PartialEq)]
pub struct RootLayout;

impl Component for RootLayout {
    fn render(&self) -> impl IntoElement {
        let active = use_state(|| false);
        let home_ready = use_state(|| false);
        use_provide_splash(SplashState { active, home_ready });
        use_provide_overlay_claims();
        use_provide_search_targets();
        use_provide_tooltips();
        use_provide_home_stack();
        use_ipc_commands();
        use_provide_back_trail();
        super::workspace_dialog::use_provide_toast_lift();
        super::workspace_dialog::use_provide_app_page();

        rect()
            .background(colors::page())
            .width(Size::fill())
            .height(Size::fill())
            .color(colors::fg_primary())
            .overflow(Overflow::Clip)
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::fill())
                    .child(Outlet::<Route>::new()),
            )
            .child(crate::view::chat::SocialOverlay)
            .child(NotificationCenter)
            .child(AccountSwitcher)
            .child(ControlCenter)
            .child(UpdatePromptOverlay)
            .child(JavaPromptOverlay)
            .child(MicrosoftJavaPromptOverlay)
            // Must stay last it renders whatever the overlays above did not claim
            .child(GenericPromptOverlay)
            .child(ClusterUpdatePopup)
            .child(OptionalModsPopup)
            .child(BundleChoicesPopup)
            .child(BlockedDownloadsPopup)
            .child(ModpackConfirmPopup)
            .child(UnpublishedImportPopup)
            .child(PackageUpdatePopup)
            .child(FlaggedInstallPopup)
            .child(IncompatibleInstallPopup)
            .child(ReleaseMigrationPopup)
            .child(InviteJoinPopup)
            .child(StatusBar)
            .child(Toasts)
            .child(TooltipHost)
            .child(SplashCurtain)
            .child(AnimationClockDriver)
            .child(ControllerSupport)
            .child(SharedFocusRing)
            .child(ControllerPrompts)
            .child(HomeArtPrefetch)
            .child(PendingLaunchDriver)
    }
}
