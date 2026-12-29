use freya::prelude::*;
use oneclient_core::clusters::Cluster;

use crate::components::{FilterMenu, FilterOption, Icon, IconType, TabBar, TabItem, TextInput};
use crate::i18n::t;
use crate::theme::{colors, text_size};
use crate::utils::{ClusterGroups, sort_clusters_for_home, version_sort_key};

const SEARCH_WIDTH_PX: f32 = 220.;
const TOOLBAR_HEIGHT_PX: f32 = 44.;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Filter {
    All,
    OneClient,
    Custom,
    Modpacks,
}

impl Filter {
    pub(crate) const ALL: [Filter; 4] = [
        Filter::All,
        Filter::OneClient,
        Filter::Custom,
        Filter::Modpacks,
    ];

    pub(crate) fn shows(self, section: Filter) -> bool {
        self == Filter::All || self == section
    }

    pub(crate) fn of(cluster: &Cluster) -> Self {
        if !cluster.is_isolated() {
            Filter::OneClient
        } else if cluster.linked_modpack_hash.is_some() {
            Filter::Modpacks
        } else {
            Filter::Custom
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Filter::All => t("oneclient.clusters.page.filter.all"),
            Filter::OneClient => "OneClient",
            Filter::Custom => t("oneclient.clusters.page.filter.custom"),
            Filter::Modpacks => t("oneclient.clusters.page.filter.modpacks"),
        }
    }
}

pub(crate) fn cluster_matches(cluster: &Cluster, loaders: &[String], needle: &str) -> bool {
    (loaders.is_empty() || loaders.contains(&cluster.mc_loader.to_string()))
        && (needle.is_empty()
            || format!(
                "{} {} {}",
                cluster.name, cluster.mc_version, cluster.mc_loader
            )
            .to_lowercase()
            .contains(needle))
}

pub(crate) fn loader_options(clusters: &[Cluster]) -> Vec<String> {
    let mut loaders: Vec<String> = clusters.iter().map(|c| c.mc_loader.to_string()).collect();
    loaders.sort();
    loaders.dedup();
    loaders
}

pub(crate) fn recent_line_heads(groups: &ClusterGroups) -> Vec<Cluster> {
    sort_clusters_for_home(
        groups
            .values()
            .rev()
            .filter_map(|g| sort_clusters_for_home(g.clone()).into_iter().next())
            .collect(),
    )
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Sort {
    RecentFirst,
    OldestFirst,
    NameAsc,
    NameDesc,
    VersionNewest,
    VersionOldest,
}

impl Sort {
    const ALL: [Sort; 6] = [
        Sort::RecentFirst,
        Sort::OldestFirst,
        Sort::NameAsc,
        Sort::NameDesc,
        Sort::VersionNewest,
        Sort::VersionOldest,
    ];

    fn label(self) -> &'static str {
        match self {
            Sort::RecentFirst => t("oneclient.clusters.page.sort.recent"),
            Sort::OldestFirst => t("oneclient.clusters.page.sort.oldest"),
            Sort::NameAsc => t("oneclient.clusters.page.sort.name_asc"),
            Sort::NameDesc => t("oneclient.clusters.page.sort.name_desc"),
            Sort::VersionNewest => t("oneclient.clusters.page.sort.version_newest"),
            Sort::VersionOldest => t("oneclient.clusters.page.sort.version_oldest"),
        }
    }
}

pub(crate) fn shown<'a>(
    list: &[&'a Cluster],
    sort: Sort,
    keep: impl Fn(&Cluster) -> bool,
) -> Vec<&'a Cluster> {
    let mut list: Vec<&Cluster> = list.iter().copied().filter(|c| keep(c)).collect();
    match sort {
        Sort::RecentFirst => {}
        Sort::OldestFirst => list.reverse(),
        Sort::NameAsc => list.sort_by_key(|c| c.name.to_lowercase()),
        Sort::NameDesc => list.sort_by_key(|c| std::cmp::Reverse(c.name.to_lowercase())),
        Sort::VersionNewest => {
            list.sort_by(|a, b| compare_versions(&a.mc_version, &b.mc_version, true))
        }
        Sort::VersionOldest => {
            list.sort_by(|a, b| compare_versions(&a.mc_version, &b.mc_version, false))
        }
    }
    list
}

/// Orders Minecraft versions numerically, so `1.21.10` comes after `1.21.2`, and versions that
/// don't parse, like snapshots, go last either way
fn compare_versions(a: &str, b: &str, newest_first: bool) -> std::cmp::Ordering {
    let key = |version: &str| Some(version_sort_key(version)).filter(|key| *key != (0, 0, 0));
    match (key(a), key(b)) {
        (Some(a), Some(b)) if newest_first => b.cmp(&a),
        (Some(a), Some(b)) => a.cmp(&b),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

fn bottom_border() -> Border {
    Border::new()
        .fill(colors::component_border())
        .width(BorderWidth {
            top: 0.,
            right: 0.,
            bottom: 1.,
            left: 0.,
        })
}

pub(crate) fn section_header(title: &str, caption: &str) -> Element {
    rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(10.)
        .child(
            label()
                .text(title.to_string())
                .font_size(text_size(14.))
                .font_weight(FontWeight::MEDIUM)
                .color(colors::fg_primary()),
        )
        .child(
            label()
                .text(caption.to_string())
                .font_size(text_size(12.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}

pub(crate) fn toolbar(
    tabs: impl IntoIterator<Item = TabItem>,
    query: State<String>,
    inline_filters: Option<Element>,
) -> impl IntoElement {
    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(TOOLBAR_HEIGHT_PX))
        .cross_align(Alignment::Center)
        .content(Content::Flex)
        .border(bottom_border())
        .child(
            TabBar::new()
                .width(Size::auto())
                .height(Size::fill())
                .spacing(24.)
                .font_size(text_size(14.))
                .tabs(tabs),
        )
        .child(rect().width(Size::flex(1.0)))
        .maybe_child(inline_filters.map(|filters| {
            rect()
                .horizontal()
                .spacing(8.)
                .child(search_input(query, Size::px(SEARCH_WIDTH_PX)))
                .child(filters)
                .into_element()
        }))
}

pub(crate) fn filter_menu(
    available: &[String],
    mut loaders: State<Vec<String>>,
    mut sort: State<Sort>,
) -> Element {
    let picked = loaders.read().clone();
    let sort_by = *sort.read();

    FilterMenu::new(!picked.is_empty() || sort_by != Sort::RecentFirst)
        .section(
            t("oneclient.clusters.page.sort_by"),
            Sort::ALL.map(|option| {
                FilterOption::new(option.label(), sort_by == option, move |()| {
                    sort.set(option)
                })
            }),
        )
        .section(
            t("oneclient.clusters.page.loader"),
            available.iter().map(|loader| {
                let name = loader.clone();
                FilterOption::new(loader.clone(), picked.contains(loader), move |()| {
                    let mut next = loaders.peek().clone();
                    if next.contains(&name) {
                        next.retain(|l| *l != name);
                    } else {
                        next.push(name.clone());
                    }
                    loaders.set(next);
                })
            }),
        )
        .into_element()
}

pub(crate) fn search_input(query: State<String>, width: Size) -> Element {
    TextInput::new(query)
        .search()
        .clearable()
        .width(width)
        .height(Size::px(34.))
        .placeholder(t("oneclient.clusters.page.search"))
        .leading(
            Icon::new(IconType::SearchMd)
                .size(14.)
                .color(colors::fg_secondary())
                .into_element(),
        )
        .into_element()
}

#[cfg(test)]
mod version_sort_tests {
    use super::compare_versions;

    fn sorted(newest_first: bool) -> Vec<&'static str> {
        let mut list = vec![
            "1.21.10", "26.1.2", "1.8.9", "25w14a", "1.21.2", "26.3", "1.21",
        ];
        list.sort_by(|a, b| compare_versions(a, b, newest_first));
        list
    }

    #[test]
    fn versions_sort_by_number_not_by_text() {
        assert_eq!(
            sorted(true),
            [
                "26.3", "26.1.2", "1.21.10", "1.21.2", "1.21", "1.8.9", "25w14a"
            ]
        );
        assert_eq!(
            sorted(false),
            [
                "1.8.9", "1.21", "1.21.2", "1.21.10", "26.1.2", "26.3", "25w14a"
            ]
        );
    }
}
