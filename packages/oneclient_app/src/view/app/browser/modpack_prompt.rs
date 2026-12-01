use std::collections::HashSet;

use freya::prelude::*;
use oneclient_common::domain::GameLoader;
use oneclient_common::version::parse_mc_version;
use oneclient_content::packages::ProviderId;
use oneclient_content::packages::types::{ReleaseType, VersionSummary};
use oneclient_core::clusters::{Cluster, ModpackSource};

use crate::components::{Button, Icon, IconType, ScrollArea};
use crate::hooks::{listed, use_dispatch};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::app::cluster::dialog;

const ROW_H: f32 = 44.;
const ROW_GAP: f32 = 6.;
const VISIBLE_ROWS: usize = 5;

#[derive(Clone, PartialEq)]
pub(crate) struct MinecraftChoice {
    mc: String,
    version_id: String,
    detail: String,
}

pub(crate) fn minecraft_choices(
    versions: &[VersionSummary],
    only: Option<&str>,
) -> Vec<MinecraftChoice> {
    let mut seen = HashSet::new();
    let mut order: Vec<_> = versions
        .iter()
        .flat_map(|v| &v.game_versions)
        .filter(|mc| only.is_none_or(|only| only == mc.as_str()))
        .filter(|mc| seen.insert(mc.as_str()))
        .filter(|mc| mc.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
        .filter_map(|mc| parse_mc_version(mc).map(|p| (mc.clone(), (p.major, p.minor, p.patch))))
        .collect();
    order.sort_by_key(|entry| std::cmp::Reverse(entry.1));

    let mut choices: Vec<MinecraftChoice> = Vec::new();
    for (mc, _) in order {
        let for_mc: Vec<_> = versions
            .iter()
            .filter(|v| v.game_versions.contains(&mc))
            .collect();
        let mut loader_sets: Vec<&Vec<_>> = Vec::new();
        for v in &for_mc {
            if !loader_sets.contains(&&v.loaders) {
                loader_sets.push(&v.loaders);
            }
        }
        for loaders in loader_sets {
            let same = || for_mc.iter().filter(|v| &v.loaders == loaders);
            let Some(pick) = same()
                .find(|v| matches!(v.release_type, ReleaseType::Release))
                .or_else(|| same().next())
            else {
                continue;
            };
            push_choice(&mut choices, &mc, pick);
        }
    }
    choices
}

pub(crate) fn install_pick(choices: &[MinecraftChoice], latest: String) -> String {
    choices
        .first()
        .map_or(latest, |choice| choice.version_id.clone())
}

fn push_choice(choices: &mut Vec<MinecraftChoice>, mc: &str, pick: &VersionSummary) {
    if let Some(existing) = choices.iter_mut().find(|c| c.version_id == pick.version_id) {
        existing.mc.push_str(" / ");
        existing.mc.push_str(mc);
        return;
    }
    let mut detail = vec![pick.version_number.clone()];
    detail.extend(pick.loaders.iter().map(|l| l.real_name()));
    match pick.release_type {
        ReleaseType::Release => {}
        ReleaseType::Beta => {
            detail.push(t("oneclient.browser.modpack_prompt.release.beta").to_string())
        }
        ReleaseType::Alpha => {
            detail.push(t("oneclient.browser.modpack_prompt.release.alpha").to_string())
        }
    }
    detail.push(pick.published.format("%Y-%m-%d").to_string());
    choices.push(MinecraftChoice {
        mc: mc.to_string(),
        version_id: pick.version_id.clone(),
        detail: detail.join("  ·  "),
    });
}

#[derive(Clone, PartialEq)]
pub(crate) struct LoaderOption {
    pub loader: GameLoader,
    pub choices: Vec<MinecraftChoice>,
}

pub(crate) fn loader_versions(
    mut versions: Vec<VersionSummary>,
    loader: Option<GameLoader>,
) -> Vec<VersionSummary> {
    if let Some(loader) = loader {
        versions.retain(|v| v.loaders.is_empty() || v.loaders.contains(&loader));
    }
    versions
}

pub(crate) fn loader_options(versions: &[VersionSummary], only: Option<&str>) -> Vec<LoaderOption> {
    let mut loaders: Vec<GameLoader> = Vec::new();
    for loader in versions.iter().flat_map(|v| &v.loaders) {
        if loader.is_modded() && !loaders.contains(loader) {
            loaders.push(*loader);
        }
    }
    loaders
        .into_iter()
        .map(|loader| {
            let fitting: Vec<VersionSummary> = versions
                .iter()
                .filter(|v| v.loaders.contains(&loader) || v.loaders.iter().all(|l| !l.is_modded()))
                .cloned()
                .collect();
            LoaderOption {
                loader,
                choices: minecraft_choices(&fitting, only),
            }
        })
        .filter(|option| !option.choices.is_empty())
        .collect()
}

fn loader_detail(option: &LoaderOption) -> String {
    format!(
        "Minecraft {}",
        listed(option.choices.iter().map(|choice| choice.mc.clone()))
    )
}

#[derive(PartialEq)]
pub(crate) struct ModpackLoaderPrompt {
    pub options: Vec<LoaderOption>,
    pub open: State<bool>,
    pub chosen: State<Option<GameLoader>>,
    pub version_open: State<bool>,
}

impl Component for ModpackLoaderPrompt {
    fn render(&self) -> impl IntoElement {
        let mut open = self.open;
        let mut chosen = self.chosen;
        let mut version_open = self.version_open;
        let mut selected = use_state(|| 0usize);
        let current = (*selected.read()).min(self.options.len().saturating_sub(1));

        let rows: Vec<Element> = self
            .options
            .iter()
            .enumerate()
            .map(|(i, option)| {
                radio_row(
                    option.loader.to_string(),
                    loader_detail(option),
                    i == current,
                    move || selected.set(i),
                )
                .into_element()
            })
            .collect();
        let shown = self.options.len().min(VISIBLE_ROWS) as f32;
        let list_h = shown * ROW_H + (shown - 1.).max(0.) * ROW_GAP;
        let control = ScrollArea::new()
            .width(Size::fill())
            .height(Size::px(list_h))
            .spacing(ROW_GAP)
            .children(rows)
            .into_element();

        let picked = self.options.get(current).cloned();
        let next = move |_| {
            let Some(option) = picked.clone() else {
                return;
            };
            chosen.set(Some(option.loader));
            open.set(false);
            version_open.set(true);
        };

        dialog(
            t("oneclient.browser.modpack_prompt.loader.title").to_string(),
            t("oneclient.browser.modpack_prompt.loader.description").to_string(),
            Some(control),
            move || open.set(false),
            [
                Button::new()
                    .secondary()
                    .on_press(move |_| open.set(false))
                    .text(t("oneclient.common.cancel"))
                    .into_element(),
                Button::new()
                    .primary()
                    .on_press(next)
                    .child(Icon::new(IconType::ArrowRight).size(14.))
                    .text(t("oneclient.common.continue"))
                    .into_element(),
            ],
        )
    }
}

#[derive(Clone, PartialEq)]
pub(crate) struct InstanceChoice {
    cluster_id: i64,
    name: String,
    detail: String,
    version_id: String,
}

fn fits_cluster(version: &VersionSummary, cluster: &Cluster) -> bool {
    if !version.game_versions.contains(&cluster.mc_version) {
        return false;
    }
    if cluster.mc_loader.is_modded() {
        version.loaders.contains(&cluster.mc_loader)
    } else {
        version.loaders.iter().all(|loader| !loader.is_modded())
    }
}

pub(crate) fn cluster_versions(
    versions: &[VersionSummary],
    cluster: &Cluster,
) -> Vec<VersionSummary> {
    versions
        .iter()
        .filter(|v| fits_cluster(v, cluster))
        .cloned()
        .collect()
}

pub(crate) fn cluster_version<'a>(
    versions: &'a [VersionSummary],
    cluster: &Cluster,
) -> Option<&'a VersionSummary> {
    let fitting = || versions.iter().filter(|v| fits_cluster(v, cluster));
    fitting()
        .find(|v| matches!(v.release_type, ReleaseType::Release))
        .or_else(|| fitting().next())
}

pub(crate) fn instance_choices(
    versions: &[VersionSummary],
    clusters: &[Cluster],
) -> Vec<InstanceChoice> {
    clusters
        .iter()
        .filter_map(|cluster| {
            let pick = cluster_version(versions, cluster)?;
            let loader = if cluster.mc_loader.is_modded() {
                cluster.mc_loader.to_string()
            } else {
                "Vanilla".to_string()
            };
            Some(InstanceChoice {
                cluster_id: cluster.id,
                name: cluster.name.clone(),
                detail: tf(
                    "oneclient.browser.modpack_prompt.instance.detail",
                    &[&cluster.mc_version, &loader, &pick.version_number],
                ),
                version_id: pick.version_id.clone(),
            })
        })
        .collect()
}

#[derive(PartialEq)]
pub(crate) struct ModpackInstancePrompt {
    pub provider: ProviderId,
    pub project_id: String,
    pub choices: Vec<InstanceChoice>,
    pub error: Option<String>,
    pub open: State<bool>,
}

impl Component for ModpackInstancePrompt {
    fn render(&self) -> impl IntoElement {
        let provider = self.provider;
        let project_id = self.project_id.clone();
        let mut open = self.open;
        let dispatch = use_dispatch();
        let mut selected = use_state(|| None::<i64>);
        let current = (*selected.read())
            .and_then(|id| {
                self.choices
                    .iter()
                    .position(|choice| choice.cluster_id == id)
            })
            .unwrap_or(0);

        let rows: Vec<Element> = self
            .choices
            .iter()
            .enumerate()
            .map(|(i, choice)| {
                let cluster_id = choice.cluster_id;
                radio_row(
                    choice.name.clone(),
                    choice.detail.clone(),
                    i == current,
                    move || selected.set(Some(cluster_id)),
                )
                .into_element()
            })
            .collect();
        let control = (!rows.is_empty()).then(|| {
            let shown = self.choices.len().min(VISIBLE_ROWS) as f32;
            let list_h = shown * ROW_H + (shown - 1.).max(0.) * ROW_GAP;
            ScrollArea::new()
                .width(Size::fill())
                .height(Size::px(list_h))
                .spacing(ROW_GAP)
                .children(rows)
                .into_element()
        });

        let picked = self
            .choices
            .get(current)
            .map(|c| (c.cluster_id, c.version_id.clone()));
        let can_add = picked.is_some();
        let add = move |_| {
            let Some((cluster_id, version_id)) = picked.clone() else {
                return;
            };
            dispatch.import_modpack(
                cluster_id,
                ModpackSource::Provider {
                    provider,
                    project_id: project_id.clone(),
                    version_id,
                },
            );
            open.set(false);
        };

        let body = match &self.error {
            _ if can_add => t("oneclient.browser.modpack_prompt.instance.description").to_string(),
            Some(error) => error.clone(),
            None => t("oneclient.browser.modpack_prompt.instance.none").to_string(),
        };

        dialog(
            t("oneclient.browser.modpack_prompt.instance.title").to_string(),
            body,
            control,
            move || open.set(false),
            [
                Button::new()
                    .secondary()
                    .on_press(move |_| open.set(false))
                    .text(t("oneclient.common.cancel"))
                    .into_element(),
                Button::new()
                    .primary()
                    .enabled(can_add)
                    .on_press(add)
                    .child(Icon::new(IconType::Plus).size(14.))
                    .text(t("oneclient.common.add"))
                    .into_element(),
            ],
        )
    }
}

#[derive(PartialEq)]
pub(crate) struct ModpackVersionPrompt {
    pub provider: ProviderId,
    pub project_id: String,
    pub choices: Vec<MinecraftChoice>,
    pub open: State<bool>,
}

impl Component for ModpackVersionPrompt {
    fn render(&self) -> impl IntoElement {
        let provider = self.provider;
        let project_id = self.project_id.clone();
        let mut open = self.open;
        let dispatch = use_dispatch();
        let mut selected = use_state(|| 0usize);
        let current = (*selected.read()).min(self.choices.len().saturating_sub(1));

        let rows: Vec<Element> = self
            .choices
            .iter()
            .enumerate()
            .map(|(i, choice)| {
                choice_row(choice, i == current, move || selected.set(i)).into_element()
            })
            .collect();
        let shown = self.choices.len().min(VISIBLE_ROWS) as f32;
        let list_h = shown * ROW_H + (shown - 1.).max(0.) * ROW_GAP;
        let control = ScrollArea::new()
            .width(Size::fill())
            .height(Size::px(list_h))
            .spacing(ROW_GAP)
            .children(rows)
            .into_element();

        let version_id = self.choices.get(current).map(|c| c.version_id.clone());
        let install = move |_| {
            let Some(version_id) = version_id.clone() else {
                return;
            };
            dispatch.install_modpack(ModpackSource::Provider {
                provider,
                project_id: project_id.clone(),
                version_id,
            });
            open.set(false);
        };

        dialog(
            t("oneclient.browser.modpack_prompt.version.title").to_string(),
            t("oneclient.browser.modpack_prompt.version.description").to_string(),
            Some(control),
            move || open.set(false),
            [
                Button::new()
                    .secondary()
                    .on_press(move |_| open.set(false))
                    .text(t("oneclient.common.cancel"))
                    .into_element(),
                Button::new()
                    .primary()
                    .on_press(install)
                    .child(Icon::new(IconType::Download01).size(14.))
                    .text(t("oneclient.common.install"))
                    .into_element(),
            ],
        )
    }
}

fn choice_row(
    choice: &MinecraftChoice,
    active: bool,
    on_select: impl FnMut() + 'static,
) -> impl IntoElement {
    radio_row(
        format!("Minecraft {}", choice.mc),
        choice.detail.clone(),
        active,
        on_select,
    )
}

fn radio_row(
    title: String,
    detail: String,
    active: bool,
    mut on_select: impl FnMut() + 'static,
) -> impl IntoElement {
    let ring = if active {
        colors::brand()
    } else {
        colors::component_border()
    };
    let radio = rect()
        .width(Size::px(16.))
        .height(Size::px(16.))
        .center()
        .corner_radius(rounded(8.))
        .border(border_all_color(1.5, ring))
        .maybe_child(active.then(|| {
            rect()
                .width(Size::px(8.))
                .height(Size::px(8.))
                .corner_radius(rounded(4.))
                .background(colors::brand())
        }));

    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(ROW_H))
        .cross_align(Alignment::Center)
        .content(Content::Flex)
        .spacing(10.)
        .padding(Gaps::new_symmetric(0., 12.))
        .corner_radius(rounded(8.))
        .background(colors::component_bg())
        .border(border_all_color(1., ring))
        .on_press(move |_| on_select())
        .child(radio)
        .child(
            rect()
                .vertical()
                .width(Size::flex(1.))
                .spacing(2.)
                .child(
                    label()
                        .text(title)
                        .font_size(text_size(13.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .max_lines(1)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(detail)
                        .font_size(text_size(11.))
                        .max_lines(1)
                        .color(colors::fg_secondary()),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(id: &str, mc: &[&str], release_type: ReleaseType) -> VersionSummary {
        VersionSummary {
            version_id: id.to_string(),
            game_versions: mc.iter().map(|s| s.to_string()).collect(),
            project_id: String::new(),
            name: String::new(),
            version_number: String::new(),
            published: Default::default(),
            release_type,
            loaders: Vec::new(),
            downloads: 0,
            file_size: 0,
            dependencies: Vec::new(),
            blocked: false,
        }
    }

    #[test]
    fn one_choice_per_minecraft_version_preferring_releases() {
        let versions = [
            version("b3", &["26.3"], ReleaseType::Beta),
            version("r3", &["26.3"], ReleaseType::Release),
            version("b2", &["26.2"], ReleaseType::Beta),
            version(
                "r1",
                &["1.21.11", "Fabric", "26.1", "1.21.5-rc1", "Client"],
                ReleaseType::Release,
            ),
        ];
        let picks: Vec<(String, String)> = minecraft_choices(&versions, None)
            .into_iter()
            .map(|c| (c.mc, c.version_id))
            .collect();
        let expect = [("26.3", "r3"), ("26.2", "b2"), ("26.1 / 1.21.11", "r1")];
        assert_eq!(
            picks,
            expect.map(|(a, b)| (a.to_string(), b.to_string())).to_vec()
        );
    }

    #[test]
    fn an_override_offers_only_its_minecraft_version() {
        let versions = [
            version("new", &["1.21.1"], ReleaseType::Release),
            version("old", &["1.21", "1.21.1"], ReleaseType::Release),
            version("other", &["1.20.1"], ReleaseType::Release),
        ];
        let picks: Vec<(String, String)> = minecraft_choices(&versions, Some("1.21.1"))
            .into_iter()
            .map(|c| (c.mc, c.version_id))
            .collect();
        assert_eq!(picks, [("1.21.1".to_string(), "new".to_string())]);
    }

    #[test]
    fn a_loader_override_keeps_matching_and_untagged_versions() {
        let with = |id, loaders: Vec<GameLoader>| VersionSummary {
            loaders,
            ..version(id, &["1.21.1"], ReleaseType::Release)
        };
        let versions = [
            with("fabric", vec![GameLoader::Fabric]),
            with("forge", vec![GameLoader::Forge]),
            with("vanilla", vec![GameLoader::Vanilla]),
            with("untagged", Vec::new()),
        ];
        let ids: Vec<String> = loader_versions(versions.to_vec(), Some(GameLoader::Fabric))
            .into_iter()
            .map(|v| v.version_id)
            .collect();
        assert_eq!(ids, ["fabric", "untagged"]);
    }

    #[test]
    fn a_single_choice_installs_the_release_over_a_newer_beta() {
        let versions = [
            version("beta", &["1.21.1"], ReleaseType::Beta),
            version("release", &["1.21.1"], ReleaseType::Release),
        ];
        let choices = minecraft_choices(&versions, Some("1.21.1"));
        assert_eq!(choices.len(), 1);
        assert_eq!(install_pick(&choices, "beta".to_string()), "release");
        assert_eq!(install_pick(&[], "beta".to_string()), "beta");
    }

    #[test]
    fn loader_options_split_versions_by_loader() {
        let with = |id, mc: &[&str], loaders: Vec<GameLoader>| VersionSummary {
            loaders,
            ..version(id, mc, ReleaseType::Release)
        };
        let versions = [
            with("fabric-26", &["26.3"], vec![GameLoader::Fabric]),
            with("neo-26", &["26.3"], vec![GameLoader::NeoForge]),
            with("fabric-21", &["1.21.1"], vec![GameLoader::Fabric]),
        ];
        let options = loader_options(&versions, None);
        let summary: Vec<(GameLoader, Vec<String>)> = options
            .iter()
            .map(|o| {
                (
                    o.loader,
                    o.choices.iter().map(|c| c.version_id.clone()).collect(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                (
                    GameLoader::Fabric,
                    vec!["fabric-26".to_string(), "fabric-21".to_string()]
                ),
                (GameLoader::NeoForge, vec!["neo-26".to_string()]),
            ]
        );
    }

    #[test]
    fn the_loader_prompt_still_offers_vanilla_versions() {
        let with = |id, mc: &[&str], loader| VersionSummary {
            loaders: vec![loader],
            ..version(id, mc, ReleaseType::Release)
        };
        let versions = [
            with("fabric", &["1.21.1"], GameLoader::Fabric),
            with("forge", &["1.21.1"], GameLoader::Forge),
            with("vanilla", &["1.20.1"], GameLoader::Vanilla),
        ];
        let options = loader_options(&versions, None);
        assert_eq!(options.len(), 2);
        assert!(
            options
                .iter()
                .all(|o| o.choices.iter().any(|c| c.version_id == "vanilla"))
        );
    }

    #[test]
    fn one_choice_per_loader_on_the_same_minecraft_version() {
        use oneclient_common::domain::GameLoader;
        let with = |id, loader, release_type| VersionSummary {
            loaders: vec![loader],
            ..version(id, &["1.21.1"], release_type)
        };
        let versions = [
            with("fabric-new", GameLoader::Fabric, ReleaseType::Release),
            with("forge-beta", GameLoader::Forge, ReleaseType::Beta),
            with("fabric-old", GameLoader::Fabric, ReleaseType::Release),
            with("forge-rel", GameLoader::Forge, ReleaseType::Release),
        ];
        let ids: Vec<String> = minecraft_choices(&versions, None)
            .into_iter()
            .map(|c| c.version_id)
            .collect();
        assert_eq!(ids, ["fabric-new", "forge-rel"]);
    }

    fn cluster(loader: GameLoader) -> Cluster {
        Cluster {
            id: 1,
            name: "Cluster".to_string(),
            folder_name: "cluster-1".to_string(),
            setting_profile_name: None,
            mc_version: "1.21.1".to_string(),
            mc_loader: loader,
            mc_loader_version: None,
            stage: oneclient_cluster::ClusterStage::default(),
            created_at: None,
            last_played: None,
            overall_played: std::time::Duration::ZERO,
            linked_modpack_hash: None,
            kind: oneclient_cluster::ClusterKind::Modded,
            user_created: true,
            description: None,
            tags: Vec::new(),
            cover_path: None,
            dir_target: Default::default(),
            takes_bundles: false,
        }
    }

    #[test]
    fn the_pack_version_added_to_a_cluster_matches_its_loader() {
        let with = |id, mc: &[&str], loaders: Vec<GameLoader>, release_type| VersionSummary {
            loaders,
            ..version(id, mc, release_type)
        };
        let versions = [
            with(
                "fabric-beta",
                &["1.21.1"],
                vec![GameLoader::Fabric],
                ReleaseType::Beta,
            ),
            with(
                "forge",
                &["1.21.1"],
                vec![GameLoader::Forge],
                ReleaseType::Release,
            ),
            with(
                "fabric-other-mc",
                &["1.20.1"],
                vec![GameLoader::Fabric],
                ReleaseType::Release,
            ),
            with(
                "fabric",
                &["1.21.1"],
                vec![GameLoader::Fabric],
                ReleaseType::Release,
            ),
            with("vanilla", &["1.21.1"], Vec::new(), ReleaseType::Release),
        ];

        let fabric = cluster(GameLoader::Fabric);
        assert_eq!(
            cluster_version(&versions, &fabric).map(|v| v.version_id.as_str()),
            Some("fabric")
        );
        let fitting = cluster_versions(&versions, &fabric);
        let ids: Vec<&str> = fitting.iter().map(|v| v.version_id.as_str()).collect();
        assert_eq!(ids, ["fabric-beta", "fabric"]);

        let vanilla = cluster(GameLoader::Vanilla);
        assert_eq!(
            cluster_version(&versions, &vanilla).map(|v| v.version_id.as_str()),
            Some("vanilla")
        );

        let beta_only = [with(
            "beta",
            &["1.21.1"],
            vec![GameLoader::Fabric],
            ReleaseType::Beta,
        )];
        assert_eq!(
            cluster_version(&beta_only, &fabric).map(|v| v.version_id.as_str()),
            Some("beta")
        );
    }
}
