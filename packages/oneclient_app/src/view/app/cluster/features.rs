use freya::prelude::*;
use freya::router::RouterContext;
use oneclient_common::domain::GameLoader;
use oneclient_core::clusters::features::{
    DisablePreview, FeatureSupport, LoaderAfterDisable, UnsupportedReason,
};
use oneclient_db::models::ClusterKind;

use crate::components::{
    Button, Icon, IconType, OverlayPopup, Spinner, TooltipPlacement, switch_a11y,
    toggle_controlled, use_tooltip_anchor,
};
use crate::hooks::{
    ClusterAction, mutation_error, mutation_is_running, settled_or_loading, use_cluster_mutation,
    use_feature_support, use_game_snapshot, use_installs_snapshot, use_launcher,
};
use crate::i18n::{t, tf};
use crate::routes::Route;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::app::settings::settings_row;

#[derive(PartialEq)]
pub(super) struct FeaturesRow {
    pub id: i64,
    pub name: String,
    pub version: String,
    pub loader: GameLoader,
    pub kind: ClusterKind,
    pub on: bool,
}

impl Component for FeaturesRow {
    fn render(&self) -> impl IntoElement {
        let id = self.id;
        let launcher = use_launcher();
        let revision = crate::launcher::state().map_or(0, |state| state.bundles.catalog_revision());
        let query = use_feature_support(id, revision);
        let support = if self.kind == ClusterKind::OneClient {
            FeatureSupport::BuiltIn
        } else {
            settled_or_loading(&query).unwrap_or(FeatureSupport::Unknown)
        };
        // What turning them off would do, read fresh every time the dialog
        // opens: mods can change in between
        let mut preview = use_state(|| Preview::Checking);
        let mut asked = use_state(|| 0u64);
        let check = move || {
            let ask = *asked.peek() + 1;
            asked.set(ask);
            preview.set(Preview::Checking);
            spawn(async move {
                let result = match crate::launcher::state() {
                    Ok(state) => {
                        crate::launcher::off_ui(async move {
                            oneclient_core::clusters::features::disable_preview(&state, id).await
                        })
                        .await
                    }
                    Err(err) => Err(err),
                };
                // Only the latest question's answer counts
                if *asked.peek() == ask {
                    preview.set(match result {
                        Ok(found) => Preview::from(found),
                        Err(err) => {
                            tracing::warn!(%err, "could not preview turning features off");
                            Preview::Failed
                        }
                    });
                }
            });
        };
        let on = self.on;
        let mutation = use_cluster_mutation();
        let pending = mutation_is_running(&mutation);
        // What the last attempt tried to do, so a failure can say which and
        // try that again
        let mut attempted = use_state(|| None::<bool>);
        let error = mutation_error(&mutation);
        let failed = error.is_some().then(|| *attempted.read()).flatten();
        let offline = error.as_deref().is_some_and(looks_like_network);
        let game = use_game_snapshot();
        let installs = use_installs_snapshot();
        let busy = if game.is_active(id) || game.is_launch_pending(id) {
            Some(Busy::Game)
        } else if game.any_update_check()
            || installs.cluster_installing(id)
            || installs.is_modpack_job(id)
            || launcher.syncing_bundles
        {
            Some(Busy::Content)
        } else {
            None
        };
        let mut confirming = use_state(|| false);
        let enable_mutation = mutation;
        let mut check_on_open = check;
        let press = move |()| {
            if on {
                confirming.set(true);
                check_on_open();
            } else {
                attempted.set(Some(true));
                enable_mutation.mutate(ClusterAction::SetFeatures {
                    cluster_id: id,
                    on: true,
                });
            }
        };
        let retry_mutation = mutation;
        let retry = move |()| {
            let target = attempted.peek().unwrap_or(!on);
            retry_mutation.mutate(ClusterAction::SetFeatures {
                cluster_id: id,
                on: target,
            });
        };
        let confirm = move |()| {
            confirming.set(false);
            if busy.is_none() && !pending {
                attempted.set(Some(false));
                mutation.mutate(ClusterAction::SetFeatures {
                    cluster_id: id,
                    on: false,
                });
            }
        };

        FeaturesView {
            name: self.name.clone(),
            version: self.version.clone(),
            loader: loader_name(self.loader),
            support,
            on,
            pending,
            busy,
            failed,
            offline,
            confirming: *confirming.read(),
            preview: preview.read().clone(),
            on_press: press.into(),
            on_retry: retry.into(),
            on_check_again: {
                let mut check = check;
                (move |()| check()).into()
            },
            on_cancel: (move |()| confirming.set(false)).into(),
            on_confirm: confirm.into(),
        }
    }
}

/// A failure that more likely than not came from the connection: downloads
/// are what turning the features on mostly does
fn looks_like_network(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    [
        "network",
        "connect",
        "request",
        "download",
        "dns",
        "timed out",
        "timeout",
        "http",
    ]
    .iter()
    .any(|word| error.contains(word))
}

fn loader_name(loader: GameLoader) -> String {
    match loader {
        GameLoader::Vanilla => t("oneclient.onboarding.import.vanilla").to_string(),
        loader => loader.to_string(),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Busy {
    Game,
    Content,
}

/// What turning the features off does to the loader, in words
#[derive(Clone, Debug, PartialEq)]
enum LoaderAfter {
    Back(String),
    Stays(String),
}

/// Whether the features could come back on after turning them off
#[derive(Clone, Copy, Debug, PartialEq)]
enum Again {
    Yes,
    No,
    /// Could not be checked: it will be when they are turned back on
    Unknown,
}

/// The dialog's fresh look at what turning the features off does
#[derive(Clone, Debug, PartialEq)]
enum Preview {
    Checking,
    /// The check itself failed: nothing is promised, and Turn off waits
    /// for a check that works
    Failed,
    /// `loader` is `None` when turning them on switched nothing
    Ready {
        loader: Option<LoaderAfter>,
        again: Again,
    },
}

impl From<DisablePreview> for Preview {
    fn from(found: DisablePreview) -> Self {
        Preview::Ready {
            loader: found.loader.map(|after| match after {
                LoaderAfterDisable::Back(loader) => LoaderAfter::Back(loader_name(loader)),
                LoaderAfterDisable::Stays(loader) => LoaderAfter::Stays(loader_name(loader)),
            }),
            again: match found.support_after {
                FeatureSupport::Unsupported(_) => Again::No,
                FeatureSupport::Unknown => Again::Unknown,
                _ => Again::Yes,
            },
        }
    }
}

/// The dialog's words beyond its first sentence, and what it lets the
/// player do
#[derive(Debug, PartialEq)]
struct DialogCopy {
    /// What happens to the loader, or that it is being (or couldn't be)
    /// worked out
    loader: Option<String>,
    /// Whether they can come back on; only said once it is known
    again: Option<String>,
    can_confirm: bool,
    /// Offer to check again
    retry: bool,
}

fn dialog_copy(name: &str, preview: &Preview, busy: bool) -> DialogCopy {
    match preview {
        Preview::Checking => DialogCopy {
            loader: Some(t("oneclient.cluster.settings.features.confirm.checking").to_owned()),
            again: None,
            can_confirm: false,
            retry: false,
        },
        Preview::Failed => DialogCopy {
            loader: Some(t("oneclient.cluster.settings.features.confirm.check_failed").to_owned()),
            again: None,
            can_confirm: false,
            retry: true,
        },
        Preview::Ready { loader, again } => DialogCopy {
            loader: loader.as_ref().map(|after| match after {
                LoaderAfter::Back(loader) => tf(
                    "oneclient.cluster.settings.features.confirm.loader_back",
                    &[&name, loader],
                ),
                LoaderAfter::Stays(loader) => tf(
                    "oneclient.cluster.settings.features.confirm.loader_stays",
                    &[&name, loader],
                ),
            }),
            // "Any time" only when that is known to be true
            again: Some(
                match again {
                    Again::Yes => t("oneclient.cluster.settings.features.confirm.again"),
                    Again::No => t("oneclient.cluster.settings.features.confirm.again_unavailable"),
                    Again::Unknown => {
                        t("oneclient.cluster.settings.features.confirm.again_unknown")
                    }
                }
                .to_owned(),
            ),
            can_confirm: !busy,
            retry: false,
        },
    }
}

#[derive(PartialEq)]
struct FeaturesView {
    name: String,
    version: String,
    loader: String,
    support: FeatureSupport,
    on: bool,
    pending: bool,
    busy: Option<Busy>,
    /// The last change failed: `true` when it was turning them on
    failed: Option<bool>,
    /// That failure looks like the connection's
    offline: bool,
    confirming: bool,
    /// What turning them off does, checked as the dialog opened
    preview: Preview,
    on_press: EventHandler<()>,
    on_retry: EventHandler<()>,
    /// Checks what turning them off does again, after that failed
    on_check_again: EventHandler<()>,
    on_cancel: EventHandler<()>,
    on_confirm: EventHandler<()>,
}

impl FeaturesView {
    /// The row's second line: what the switch does, or why it can't be
    /// used right now, never only in a tooltip
    fn description(&self) -> String {
        if self.support == FeatureSupport::BuiltIn {
            return t("oneclient.cluster.settings.features.builtin").to_owned();
        }
        if self.pending {
            return if self.on {
                t("oneclient.cluster.settings.features.disabling").to_owned()
            } else {
                t("oneclient.cluster.settings.features.enabling").to_owned()
            };
        }
        // What blocks the switch (and Try again) comes first; the failure's
        // own words return once it clears
        match self.busy {
            Some(Busy::Game) => {
                return tf(
                    "oneclient.cluster.settings.features.close_game",
                    &[&self.name],
                );
            }
            Some(Busy::Content) => {
                return t("oneclient.cluster.settings.features.wait_content").to_owned();
            }
            None => {}
        }
        if let Some(enabling) = self.failed {
            let failed = if enabling {
                t("oneclient.cluster.settings.features.retry")
            } else {
                t("oneclient.cluster.settings.features.retry_disable")
            };
            return if self.offline {
                format!(
                    "{failed} {}",
                    t("oneclient.cluster.settings.features.check_connection")
                )
            } else {
                failed.to_owned()
            };
        }
        if self.on {
            return t("oneclient.cluster.settings.features.description").to_owned();
        }
        match &self.support {
            FeatureSupport::Unknown => t("oneclient.cluster.settings.features.checking").to_owned(),
            FeatureSupport::Unsupported(UnsupportedReason::NoBundlesForVersion) => tf(
                "oneclient.cluster.settings.features.no_bundles",
                &[&self.version],
            ),
            FeatureSupport::Unsupported(UnsupportedReason::WrongLoader { supported }) => tf(
                "oneclient.cluster.settings.features.wrong_loader",
                &[&self.loader, &self.version, supported],
            ),
            // One line, like the rows it turns into while switching
            FeatureSupport::SupportedWithLoaderSwitch(loader) => tf(
                "oneclient.cluster.settings.features.description_switch",
                &[&loader_name(*loader)],
            ),
            _ => t("oneclient.cluster.settings.features.description").to_owned(),
        }
    }
}

impl Component for FeaturesView {
    fn render(&self) -> impl IntoElement {
        let switch_id = use_a11y();
        let cancel_id = use_a11y();
        let built_in = self.support == FeatureSupport::BuiltIn;
        let unavailable = !self.on && matches!(self.support, FeatureSupport::Unsupported(_));
        let available = self.on
            || matches!(
                self.support,
                FeatureSupport::Supported | FeatureSupport::SupportedWithLoaderSwitch(_)
            );
        let disabled = !available || self.busy.is_some() || self.pending;
        let tooltip = if built_in || self.pending {
            None
        } else {
            self.busy.map(|busy| match busy {
                Busy::Game => tf(
                    "oneclient.cluster.settings.features.close_game",
                    &[&self.name],
                )
                .into_boxed_str(),
                Busy::Content => t("oneclient.cluster.settings.features.wait_content").into(),
            })
        };
        let anchor = use_tooltip_anchor(tooltip, TooltipPlacement::Bottom);

        // Every state's control sits in the same box, so the row keeps its
        // height as the switch goes from off to adding to on
        let slot = |control: Element| -> Element {
            rect()
                .height(Size::px(32.))
                .min_width(Size::px(44.))
                .main_align(Alignment::Center)
                .cross_align(Alignment::End)
                .child(control)
                .into_element()
        };
        let name = t("oneclient.cluster.settings.features.title").to_owned();
        let control: Element = if built_in {
            // On, and staying on: the accent, a lock, and the words
            switch_a11y(rect(), true, false, Some(name.clone()))
                .horizontal()
                .cross_align(Alignment::Center)
                .spacing(8.)
                .child(
                    Icon::new(IconType::Lock01)
                        .size(12.)
                        .color(colors::fg_secondary_readable()),
                )
                .child(
                    label()
                        .text(t("oneclient.cluster.settings.features.always_on"))
                        .font_size(text_size(12.))
                        .color(colors::fg_secondary_readable()),
                )
                .child(static_switch(true, 0.5))
                .into_element()
        } else if unavailable {
            switch_a11y(rect(), false, false, Some(name.clone()))
                .child(
                    label()
                        .text(t("oneclient.cluster.settings.features.unavailable"))
                        .font_size(text_size(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .color(colors::fg_secondary_readable()),
                )
                .into_element()
        } else if self.pending {
            // Where it is going, while it gets there
            switch_a11y(rect(), !self.on, false, Some(name.clone()))
                .a11y_builder(|node| node.set_busy())
                .horizontal()
                .cross_align(Alignment::Center)
                .spacing(8.)
                .child(Spinner::new(12.))
                .child(static_switch(!self.on, 0.6))
                .into_element()
        } else {
            let retry = self.on_retry.clone();
            rect()
                .horizontal()
                .cross_align(Alignment::Center)
                .spacing(10.)
                .maybe_child(self.failed.map(|_| {
                    Button::new()
                        .small()
                        .secondary()
                        .enabled(self.busy.is_none())
                        .on_press(move |_| retry.call(()))
                        .text(t("oneclient.common.try_again"))
                        .into_element()
                }))
                .child(
                    anchor.attach(rect()).child(
                        toggle_controlled(self.on, self.on_press.clone())
                            .disabled(disabled)
                            .focus_id(switch_id)
                            .name(name.clone())
                            .description(self.description())
                            .roomy(),
                    ),
                )
                .into_element()
        };

        rect()
            .vertical()
            .width(Size::fill())
            .child(settings_row(
                IconType::IconLogo,
                t("oneclient.cluster.settings.features.title"),
                self.description(),
                slot(control),
            ))
            .maybe_child(
                self.confirming
                    .then(|| self.confirm_dialog(switch_id, cancel_id)),
            )
    }
}

/// A switch drawn in a state it can't be moved out of right now
fn static_switch(on: bool, opacity: f32) -> Element {
    rect()
        .width(Size::px(40.))
        .height(Size::px(22.))
        .corner_radius(rounded(11.))
        .padding(Gaps::new_all(3.))
        .main_align(if on { Alignment::End } else { Alignment::Start })
        .cross_align(Alignment::Center)
        .horizontal()
        .background(if on {
            colors::brand().with_a((255. * opacity) as u8)
        } else {
            colors::control_off()
        })
        .border(border_all_color(
            1.,
            if on {
                Color::TRANSPARENT
            } else {
                colors::control_border()
            },
        ))
        .child(
            rect()
                .width(Size::px(16.))
                .height(Size::px(16.))
                .corner_radius(rounded(8.))
                .background(if on {
                    colors::on_brand_strong()
                } else {
                    colors::fg_secondary()
                }),
        )
        .into_element()
}

impl FeaturesView {
    fn confirm_dialog(&self, switch_id: AccessibilityId, cancel_id: AccessibilityId) -> Element {
        let close = self.on_cancel.clone();
        let cancel = self.on_cancel.clone();
        let confirm = self.on_confirm.clone();
        // The instance's name stands out in the sentence
        let body = t("oneclient.cluster.settings.features.confirm.body");
        let (before, after) = body.split_once("%s").unwrap_or((body, ""));
        let mut text = paragraph()
            .width(Size::fill())
            .font_size(text_size(13.))
            .color(colors::fg_secondary_readable())
            .span(Span::new(before.to_string()))
            .span(
                Span::new(self.name.clone())
                    .font_weight(FontWeight::SEMI_BOLD)
                    .color(colors::fg_primary()),
            )
            .span(Span::new(after.to_string()));
        let copy = dialog_copy(&self.name, &self.preview, self.busy.is_some());
        for sentence in [copy.loader, copy.again].into_iter().flatten() {
            text = text.span(Span::new(format!(" {sentence}")));
        }
        // Turning off waits for a fresh look at what it does
        let can_confirm = copy.can_confirm;
        let check_again = self.on_check_again.clone();
        let checking = self.preview == Preview::Checking;
        OverlayPopup::new()
            .on_close(move |()| {
                close.call(());
                switch_id.request_focus();
            })
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .child(
                        rect()
                            .vertical()
                            .width(Size::px(420.))
                            .max_width(Size::window_percent(92.))
                            .spacing(16.)
                            .padding(Gaps::new_all(20.))
                            .corner_radius(rounded(16.))
                            .background(colors::page_elevated())
                            .border(border_all_color(1., colors::component_border()))
                            .child(
                                label()
                                    .text(t("oneclient.cluster.settings.features.confirm.title"))
                                    .font_size(text_size(18.))
                                    .font_weight(FontWeight::SEMI_BOLD)
                                    .color(colors::fg_primary()),
                            )
                            .child(text)
                            .maybe_child(self.busy.map(|busy| {
                                label()
                                    .text(match busy {
                                        Busy::Game => tf(
                                            "oneclient.cluster.settings.features.close_game",
                                            &[&self.name],
                                        ),
                                        Busy::Content => {
                                            t("oneclient.cluster.settings.features.wait_content")
                                                .to_owned()
                                        }
                                    })
                                    .font_size(text_size(12.5))
                                    .color(colors::code_warn())
                                    .into_element()
                            }))
                            .child(
                                rect()
                                    .horizontal()
                                    .width(Size::fill())
                                    .content(Content::Flex)
                                    .cross_align(Alignment::Center)
                                    .spacing(8.)
                                    // The check's state where the eye ends up,
                                    // beside the button it holds back
                                    .child(
                                        rect()
                                            .horizontal()
                                            .width(Size::flex(1.))
                                            .cross_align(Alignment::Center)
                                            .maybe_child(checking.then(|| {
                                                Spinner::new(14.).into_element()
                                            }))
                                            .maybe_child(copy.retry.then(|| {
                                                Button::new()
                                                    .secondary()
                                                    .min_height(Size::px(36.))
                                                    .on_press(move |_| check_again.call(()))
                                                    .text(t("oneclient.common.try_again"))
                                                    .into_element()
                                            })),
                                    )
                                    .child(FocusOnOpen { id: cancel_id })
                                    .child(
                                        Button::new()
                                            .secondary()
                                            .min_height(Size::px(36.))
                                            .a11y_id(cancel_id)
                                            .on_press(move |_| {
                                                cancel.call(());
                                                switch_id.request_focus();
                                            })
                                            .text(t("oneclient.common.cancel")),
                                    )
                                    .child(
                                        Button::new()
                                            .danger()
                                            .min_height(Size::px(36.))
                                            .enabled(can_confirm)
                                            .on_press(move |_| confirm.call(()))
                                            .text(t(
                                                "oneclient.cluster.settings.features.confirm.button",
                                            )),
                                    ),
                            ),
                    ),
            )
            .into_element()
    }
}

/// Puts focus on `id` once the dialog it sits in has opened: the safe
/// choice, Cancel, rather than the dialog itself
#[derive(PartialEq)]
struct FocusOnOpen {
    id: AccessibilityId,
}

impl Component for FocusOnOpen {
    fn render(&self) -> impl IntoElement {
        let id = self.id;
        use_hook(move || {
            spawn(async move {
                id.request_focus();
            })
        });
        rect()
    }
}

/// "OneClient features" beside an instance's name while they are on: the
/// same mark as everywhere else, and a way to the switch
pub(crate) fn features_chip(cluster_id: i64) -> Element {
    Button::new()
        .small()
        .secondary()
        .tooltip(t("oneclient.cluster.settings.features.chip_tip"))
        .tooltip_placement(TooltipPlacement::Bottom)
        .child(
            Icon::new(IconType::IconLogo)
                .size(13.)
                .color(colors::fg_primary()),
        )
        .text(t("oneclient.cluster.settings.features.title"))
        .on_press(move |_| {
            let _ = RouterContext::get().push(Route::ClusterSettings { cluster_id });
        })
        .into_element()
}

#[cfg(test)]
mod dialog_tests {
    use super::*;

    #[test]
    fn turning_off_waits_for_a_fresh_check_and_promises_only_what_it_knows() {
        let name = "Survival";
        // Still checking: no promise, Turn off waits
        let copy = dialog_copy(name, &Preview::Checking, false);
        assert!(!copy.can_confirm && !copy.retry && copy.again.is_none());

        // The check failed: no loader claim, Try again, Turn off waits
        let copy = dialog_copy(name, &Preview::Failed, false);
        assert!(!copy.can_confirm && copy.retry && copy.again.is_none());
        assert!(copy.loader.is_some());

        // A fresh answer: the loader goes back, they are available again
        let back = Preview::Ready {
            loader: Some(LoaderAfter::Back("Vanilla".into())),
            again: Again::Yes,
        };
        let copy = dialog_copy(name, &back, false);
        assert!(copy.can_confirm && !copy.retry);
        assert_eq!(
            copy.loader.as_deref(),
            Some("Survival goes back to Vanilla.")
        );
        assert_eq!(
            copy.again.as_deref(),
            Some(t("oneclient.cluster.settings.features.confirm.again"))
        );
        // Busy: still not now
        assert!(!dialog_copy(name, &back, true).can_confirm);

        // Nothing switched, and availability afterwards unknown: no "any
        // time", only that it is checked then
        let unknown = Preview::Ready {
            loader: None,
            again: Again::Unknown,
        };
        let copy = dialog_copy(name, &unknown, false);
        assert!(copy.loader.is_none() && copy.can_confirm);
        assert_eq!(
            copy.again.as_deref(),
            Some(t(
                "oneclient.cluster.settings.features.confirm.again_unknown"
            ))
        );
        let gone = Preview::Ready {
            loader: Some(LoaderAfter::Stays("Fabric".into())),
            again: Again::No,
        };
        assert_eq!(
            dialog_copy(name, &gone, false).again.as_deref(),
            Some(t(
                "oneclient.cluster.settings.features.confirm.again_unavailable"
            ))
        );
    }

    #[test]
    fn a_preview_says_whether_the_features_come_back() {
        let preview = Preview::from(DisablePreview {
            loader: Some(LoaderAfterDisable::Back(GameLoader::Vanilla)),
            support_after: FeatureSupport::SupportedWithLoaderSwitch(GameLoader::Fabric),
        });
        assert!(matches!(
            preview,
            Preview::Ready {
                loader: Some(LoaderAfter::Back(_)),
                again: Again::Yes
            }
        ));
        let preview = Preview::from(DisablePreview {
            loader: None,
            support_after: FeatureSupport::Unknown,
        });
        assert_eq!(
            preview,
            Preview::Ready {
                loader: None,
                again: Again::Unknown
            }
        );
    }
}
