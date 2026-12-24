use freya::prelude::*;
use freya::router::*;
use oneclient_core::settings::AppIcon;

use crate::components::{
    AccountSwitcher, BlockedDownloadsPopup, BundleChoicesPopup, ClusterUpdatePopup, ControlCenter,
    FlaggedInstallPopup, GenericPromptOverlay, IncompatibleInstallPopup, InviteJoinPopup, JavaPromptOverlay,
    MicrosoftJavaPromptOverlay,
    ModpackConfirmPopup, NotificationCenter, OptionalModsPopup, PackageUpdatePopup,
    ReleaseMigrationPopup, SplashCurtain, StatusBar, Toasts, TooltipHost, UnpublishedImportPopup,
    UpdatePromptOverlay, use_provide_tooltips,
};
use crate::hooks::{
    SplashState, use_provide_overlay_claims, use_provide_search_targets, use_provide_splash,
};
use crate::layout::{HomeArtPrefetch, PendingLaunchDriver, use_ipc_commands, use_provide_back_trail};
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
        use_ipc_commands();
        use_provide_back_trail();

        rect()
            .width(Size::fill())
            .height(Size::fill())
            .background(colors::page())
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
            .child(Toasts)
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
            .child(TooltipHost)
            .child(SplashCurtain)
            .child(AnimationClockDriver)
            .child(AppIconDriver)
            .child(HomeArtPrefetch)
            .child(PendingLaunchDriver)
    }
}

#[derive(PartialEq)]
struct AppIconDriver;

impl Component for AppIconDriver {
    fn render(&self) -> impl IntoElement {
        let icon = crate::hooks::use_settings_snapshot().settings.app_icon;
        let mut ready = use_state(|| false);
        use_side_effect_with_deps(&icon, move |&icon| {
            if !*ready.peek() {
                ready.set(true);
                if !cfg!(target_os = "macos") || icon == AppIcon::Light {
                    return;
                }
            }
            crate::platform::apply_app_icon(icon);
        });
        rect()
    }
}
