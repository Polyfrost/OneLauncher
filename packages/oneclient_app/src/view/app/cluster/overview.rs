use freya::prelude::*;
use oneclient_core::clusters::Cluster;

use crate::components::{Icon, IconType};
use crate::hooks::{query_error, try_cluster_analytics, use_cluster, use_cluster_analytics};
use crate::i18n::{t, tf};
use crate::layout::{ClusterShell, cluster_content};
use crate::theme::{colors, rounded, text_size};
use crate::ui::{border_all_color, last_played_label};

use super::cluster_not_found;

const SECTION_GAP: f32 = 16.;
/// The radius shared by rows, cards and panels across the workspace dialogs
const SURFACE_RADIUS: f32 = 12.;
/// The activity block's share of the pane height, and its limits
const ACTIVITY_SHARE: f32 = 0.28;
const ACTIVITY_MIN: f32 = 160.;
const ACTIVITY_MAX: f32 = 240.;

fn activity_height(pane_height: f32) -> f32 {
    (ACTIVITY_SHARE * pane_height).clamp(ACTIVITY_MIN, ACTIVITY_MAX)
}

#[derive(PartialEq)]
pub struct ClusterOverview {
    pub cluster_id: i64,
}

impl Component for ClusterOverview {
    fn render(&self) -> impl IntoElement {
        let cluster = use_cluster(self.cluster_id);
        let Some(cluster) = cluster else {
            return cluster_content().child(cluster_not_found()).into_element();
        };
        OverviewBody {
            cluster_id: self.cluster_id,
            facts: instance_facts(&cluster),
        }
        .into_element()
    }
}

#[derive(PartialEq)]
struct OverviewBody {
    cluster_id: i64,
    facts: String,
}

impl Component for OverviewBody {
    fn render(&self) -> impl IntoElement {
        let fullscreen = crate::hooks::use_fullscreen_workspaces();
        let query = use_cluster_analytics(self.cluster_id);
        let (_, pane_height) = ClusterShell::workspace_pane_size();
        let padding = ClusterShell::workspace_padding();
        let analytics = try_cluster_analytics(&query);
        let activity = activity_height(pane_height);
        let body = match &analytics {
            None if query_error(&query).is_some() => activity_notice(
                IconType::BarChartSquare02,
                t("oneclient.cluster.overview.facts.unavailable"),
                None,
                activity,
            ),
            None => activity_notice(
                IconType::ClockRewind,
                t("oneclient.cluster.overview.loading"),
                None,
                activity,
            ),
            Some(analytics) if analytics.playtime.session_count == 0 => activity_notice(
                IconType::BarChartSquare02,
                t("oneclient.cluster.overview.no_history"),
                Some(t("oneclient.cluster.overview.start_history")),
                activity,
            ),
            Some(analytics) => crate::view::app::analytics_body(analytics),
        };

        cluster_content()
            .child(
                crate::view::app::settings::settings_pane(fullscreen)
                    .padding(Gaps::new(0., padding, 0., 0.))
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .spacing(SECTION_GAP)
                            .maybe_child((!self.facts.is_empty()).then(|| {
                                label()
                                    .text(self.facts.clone())
                                    .font_size(text_size(13.))
                                    .color(crate::view::app::settings::readable_secondary())
                            }))
                            .child(body),
                    ),
            )
            .into_element()
    }
}

/// The exact loader and the last session, the two things the page's header leaves out
fn instance_facts(cluster: &Cluster) -> String {
    let loader = cluster
        .mc_loader_version
        .as_deref()
        .filter(|_| cluster.mc_loader.is_modded())
        .map(|version| format!("{} {version}", cluster.mc_loader));
    // "Never" would only repeat the empty history below
    let played = cluster.last_played.is_some().then(|| {
        tf(
            "oneclient.cluster.overview.last_played",
            &[&last_played_label(cluster.last_played)],
        )
    });
    loader
        .into_iter()
        .chain(played)
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

/// The message in place of play history, centered in a block sized to a share of the pane
fn activity_notice(icon: IconType, title: &str, hint: Option<&str>, height: f32) -> Element {
    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::px(height))
        .center()
        .spacing(6.)
        .padding(Gaps::new_all(24.))
        .background(colors::card())
        .corner_radius(rounded(SURFACE_RADIUS))
        .border(border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner))
        .child(
            rect()
                .padding(Gaps::new(0., 0., 4., 0.))
                .child(Icon::new(icon).size(28.).color(colors::fg_secondary())),
        )
        .child(
            label()
                .text(title.to_string())
                .width(Size::fill())
                .text_align(TextAlign::Center)
                .font_size(text_size(14.))
                .font_weight(FontWeight::SEMI_BOLD)
                .color(colors::fg_primary()),
        )
        .maybe_child(hint.map(|hint| {
            label()
                .text(hint.to_string())
                .width(Size::fill())
                .text_align(TextAlign::Center)
                .font_size(text_size(12.))
                .color(crate::view::app::settings::readable_secondary())
        }))
        .into_element()
}
