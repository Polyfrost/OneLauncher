use std::time::Duration;

use freya::prelude::*;
use freya::router::RouterContext;

use super::terms::terms_nav;
use crate::components::IconType;
use crate::hooks::{has_migration_data, use_dispatch, use_migration, use_settings_snapshot};
use crate::i18n::t;
use crate::routes::Route;
use crate::theme::{colors, text_size};
use crate::view::onboarding::{onboarding_illustration, onboarding_page, step_heading};

const CONSENT_GRACE: Duration = Duration::from_secs(20);

#[derive(PartialEq)]
pub struct OnboardingAds;

impl Component for OnboardingAds {
    fn render(&self) -> impl IntoElement {
        let terms_accepted = use_settings_snapshot().settings.accepted_tos_version > 0;
        let dispatch = use_dispatch();
        let migration_query = use_migration();
        let next = if has_migration_data(&migration_query) {
            Route::OnboardingMigration {}
        } else {
            Route::OnboardingLanguage {}
        };

        let mut waiting = use_state(|| false);
        let waiting_now = *waiting.read();
        crate::ads::use_ads(waiting_now);
        let decided = crate::ads::use_ad_status().decided;

        use_side_effect_with_deps(&(waiting_now && decided, next.clone()), |(done, next)| {
            if *done {
                let _ = RouterContext::get().replace(next.clone());
            }
        });

        use_side_effect_with_deps(&(waiting_now, next.clone()), |(waiting, next)| {
            if !*waiting {
                return;
            }
            let next = next.clone();
            spawn(async move {
                tokio::time::sleep(CONSENT_GRACE).await;
                if !crate::ads::consent_open() {
                    let _ = RouterContext::get().replace(next);
                }
            });
        });

        let content = rect()
            .vertical()
            .width(Size::fill())
            .spacing(16.)
            .child(step_heading(
                t("oneclient.onboarding.ads.title"),
                t("oneclient.onboarding.ads.subtitle"),
            ))
            .child(
                label()
                    .text(t("oneclient.onboarding.ads.description"))
                    .font_size(text_size(16.))
                    .color(colors::fg_secondary()),
            )
            .maybe_child((!terms_accepted || waiting_now).then(|| {
                let note = if waiting_now {
                    t("oneclient.onboarding.ads.choices")
                } else {
                    t("oneclient.onboarding.ads.terms_required")
                };
                label()
                    .text(note)
                    .font_size(text_size(14.))
                    .color(colors::fg_secondary())
                    .into_element()
            }))
            .into_element();

        let accept = {
            let dispatch = dispatch.clone();
            move || {
                dispatch.edit_settings(|settings| settings.accepted_ads = true);
                waiting.set(true);
            }
        };
        let decline = move || {
            dispatch.edit_settings(|settings| settings.accepted_ads = false);
            let _ = RouterContext::get().replace(next.clone());
        };

        onboarding_page(
            onboarding_illustration(IconType::Eye),
            content,
            terms_nav(
                (!waiting_now).then_some(Route::OnboardingTerms {}),
                terms_accepted && !waiting_now,
                accept,
                decline,
            ),
        )
    }
}
