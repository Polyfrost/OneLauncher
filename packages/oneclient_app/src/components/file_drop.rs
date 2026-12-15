//! Freya emits one `FileDrop` event per file within a single batch so the shell
//! handler accumulates them before the prompt first renders

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use freya::animation::{AnimNum, Ease, Function, OnCreation, use_animation};
use freya::prelude::*;
use freya::router::use_route;
use oneclient_common::domain::GameLoader;
use oneclient_common::version::parse_mc_version;
use oneclient_content::modpacks::detect_format;
use oneclient_content::packages::ContentType;
use oneclient_core::clusters::Cluster;
use oneclient_db::models::ClusterId;

use crate::Route;
use crate::components::{Button, Dropdown, Icon, IconType, OverlayPopup, ScrollArea};
use crate::hooks::{
    add_world_datapacks, settled_or_loading, spawn_world_task, try_cluster_worlds,
    use_active_cluster_id, use_cluster_worlds, use_clusters, use_datapack_world, use_debounced,
    use_dispatch,
};
use crate::i18n::{t, tf};
use crate::launcher::off_ui;
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::app::ClusterPickerButton;

const DIALOG_W: f32 = 480.;
const FILE_ROW_H: f32 = 34.;
const FILE_LIST_MAX_ROWS: usize = 5;
const TYPE_DROPDOWN_W: f32 = 108.;

/// Worlds are directories and modpacks have no view so both are excluded
const IMPORTABLE: [ContentType; 4] = [
    ContentType::Mod,
    ContentType::ResourcePack,
    ContentType::Shader,
    ContentType::DataPack,
];

const SHADER_HINTS: [&str; 5] = ["shader", "bsl", "seus", "complementary", "sildur"];
const DATAPACK_HINTS: [&str; 4] = ["datapack", "data pack", "data_pack", "data-pack"];

fn importable(mod_loader: bool) -> Vec<ContentType> {
    IMPORTABLE
        .into_iter()
        .filter(|ct| mod_loader || !ct.needs_mod_loader())
        .collect()
}

fn content_label(content_type: ContentType) -> &'static str {
    match content_type {
        ContentType::ResourcePack => t("oneclient.components.file_drop.content.textures"),
        ContentType::Shader => t("oneclient.components.file_drop.content.shaders"),
        ContentType::DataPack => t("oneclient.components.file_drop.content.data_packs"),
        _ => t("oneclient.components.file_drop.content.mods"),
    }
}

fn extension(path: &Path) -> Option<String> {
    Some(path.extension()?.to_str()?.to_ascii_lowercase())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn folder_content_type(dir: &Path) -> Option<ContentType> {
    ContentType::from_folder_name(dir.file_name()?.to_str()?)
        .filter(|content_type| IMPORTABLE.contains(content_type))
}

/// A dropped game folder (a Lunar Client profile, a `.minecraft`) stands for
/// the archives in its content folders; a content folder for its own. Mods
/// are also read from the newest version folder one level down, where Lunar
/// keeps them (`mods/fabric-1.21`)
async fn expand_dropped_folder(dir: &Path) -> Vec<PathBuf> {
    let folders: Vec<(PathBuf, ContentType)> = match folder_content_type(dir) {
        Some(content_type) => vec![(dir.to_path_buf(), content_type)],
        None if versioned_mods_dir(dir).is_some() => vec![(dir.to_path_buf(), ContentType::Mod)],
        None => {
            let mut folders = Vec::new();
            if let Ok(mut entries) = polyio::read_dir(dir).await {
                while let Ok(Some(entry)) = entries.next_entry().await {
                    let path = entry.path();
                    if let Some(content_type) = folder_content_type(&path) {
                        folders.push((path, content_type));
                    }
                }
            }
            folders
        }
    };
    let mut files = Vec::new();
    for (folder, content_type) in folders {
        let mut sources = vec![folder.clone()];
        if content_type == ContentType::Mod {
            sources.extend(versioned_subfolders(&folder).await);
        }
        for source in sources {
            files.extend(
                oneclient_core::list_content_archives(&source, content_type)
                    .await
                    .unwrap_or_default(),
            );
        }
    }
    files.sort();
    files
}

fn mc_version_key(version: &str) -> Option<(u32, u32, u32)> {
    let version = parse_mc_version(version)?;
    Some((
        version.major,
        version.minor.unwrap_or(0),
        version.patch.unwrap_or(0),
    ))
}

fn version_folder_target(name: &str) -> Option<(Option<GameLoader>, (u32, u32, u32))> {
    let (loader, version) = name.rsplit_once('-').unwrap_or(("", name));
    Some((loader.parse().ok(), mc_version_key(version)?))
}

fn versioned_mods_dir(dir: &Path) -> Option<(Option<GameLoader>, (u32, u32, u32))> {
    if dir.parent().and_then(folder_content_type) != Some(ContentType::Mod) {
        return None;
    }
    version_folder_target(dir.file_name()?.to_str()?)
}

fn versioned_mods_target(path: &Path) -> Option<(Option<GameLoader>, (u32, u32, u32))> {
    versioned_mods_dir(path.parent()?)
}

fn fits_destination(path: &Path, mc_loader: GameLoader, mc_version: &str) -> bool {
    versioned_mods_target(path).is_none_or(|(loader, version)| {
        loader.is_none_or(|loader| mc_loader.compatible_with(loader))
            && mc_version_key(mc_version) == Some(version)
    })
}

async fn versioned_subfolders(mods: &Path) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    let Ok(mut entries) = polyio::read_dir(mods).await else {
        return folders;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let path = entry.path();
        let versioned = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(version_folder_target)
            .is_some();
        if versioned && polyio::stat(&path).await.is_ok_and(|m| m.is_dir()) {
            folders.push(path);
        }
    }
    folders
}

/// Precedence `.jar` is always a mod then the folder it sits in then the
/// current route then a name sniff
fn infer_content_type(
    path: &Path,
    route_type: Option<ContentType>,
    mod_loader: bool,
) -> Option<ContentType> {
    if extension(path).as_deref() == Some("jar") {
        return mod_loader.then_some(ContentType::Mod);
    }
    let folder_type = path
        .parent()
        .and_then(folder_content_type)
        .or_else(|| versioned_mods_target(path).map(|_| ContentType::Mod));
    if let Some(folder_type) = folder_type {
        return (mod_loader || !folder_type.needs_mod_loader()).then_some(folder_type);
    }
    if let Some(route_type) = route_type {
        if mod_loader || !route_type.needs_mod_loader() {
            return Some(route_type);
        }
        if route_type == ContentType::Shader {
            return None;
        }
    }
    let name = file_name(path).to_lowercase();
    if DATAPACK_HINTS.iter().any(|hint| name.contains(hint)) {
        Some(ContentType::DataPack)
    } else if mod_loader && SHADER_HINTS.iter().any(|hint| name.contains(hint)) {
        Some(ContentType::Shader)
    } else {
        Some(ContentType::ResourcePack)
    }
}

const DROP_SETTLE: Duration = Duration::from_millis(300);

pub fn accept_drop(
    paths: &[PathBuf],
    mut pending: State<Vec<PathBuf>>,
    mut modpacks: State<Vec<PathBuf>>,
    dispatch: &crate::Actions,
) {
    for path in paths {
        match extension(path).as_deref() {
            Some("mrpack") => modpacks.write().push(path.clone()),
            Some("zip") => {
                let path = path.clone();
                spawn(async move {
                    let probe = path.clone();
                    let is_modpack = off_ui(async move {
                        detect_format(&probe).await.is_ok()
                            || oneclient_core::is_instance_archive(&probe).await
                    })
                    .await;
                    if is_modpack {
                        modpacks.write().push(path);
                    } else {
                        pending.write().push(path);
                    }
                });
            }
            _ if path.is_dir() => {
                let dir = path.clone();
                let dispatch = dispatch.clone();
                spawn(async move {
                    let probe = dir.clone();
                    let files = off_ui(async move { expand_dropped_folder(&probe).await }).await;
                    if files.is_empty() {
                        dispatch
                            .notify(t("oneclient.components.file_drop.empty_folder.title"))
                            .body(tf(
                                "oneclient.components.file_drop.empty_folder.body",
                                &[&file_name(&dir)],
                            ))
                            .send();
                    } else {
                        pending.write().extend(files);
                    }
                });
            }
            _ => pending.write().push(path.clone()),
        }
    }
}

fn use_dropped_modpack_driver(pending: State<Vec<PathBuf>>, modpacks: State<Vec<PathBuf>>) {
    let dispatch = use_dispatch();
    let settled = use_debounced(
        (pending.read().is_empty(), modpacks.read().len()),
        DROP_SETTLE,
    );
    let settled = *settled.read();

    use_side_effect_with_deps(&settled, move |&(prompt_closed, queued)| {
        if !prompt_closed || queued == 0 || !pending.peek().is_empty() {
            return;
        }

        let mut modpacks = modpacks;
        let dropped = std::mem::take(&mut *modpacks.write());
        for path in dropped {
            dispatch.import_file(path);
        }
    });
}

fn route_target(route: &Route) -> Option<(ClusterId, ContentType)> {
    match route {
        Route::ClusterMods { cluster_id } => Some((*cluster_id, ContentType::Mod)),
        Route::ClusterShaders { cluster_id } => Some((*cluster_id, ContentType::Shader)),
        Route::ClusterTextures { cluster_id } => Some((*cluster_id, ContentType::ResourcePack)),
        Route::ClusterDataPacks { cluster_id } => Some((*cluster_id, ContentType::DataPack)),
        _ => None,
    }
}

/// State lives in the shell (owner of the bubbling `on_file_drop`) so it never re-renders on hover
#[derive(PartialEq)]
pub struct FileDropOverlay {
    pub hovering: State<bool>,
    pub pending: State<Vec<PathBuf>>,
    pub modpacks: State<Vec<PathBuf>>,
}

impl Component for FileDropOverlay {
    fn render(&self) -> impl IntoElement {
        use_dropped_modpack_driver(self.pending, self.modpacks);
        let files = self.pending.read().clone();

        if !files.is_empty() {
            return DropPrompt {
                files,
                pending: self.pending,
            }
            .into_element();
        }

        if !*self.hovering.read() {
            return rect().into_element();
        }

        DropVeil.into_element()
    }
}

#[derive(PartialEq)]
struct DropVeil;

impl Component for DropVeil {
    fn render(&self) -> impl IntoElement {
        let intro = use_animation(|conf| {
            conf.on_creation(OnCreation::Run);
            AnimNum::new(0., 1.)
                .time(170)
                .ease(Ease::Out)
                .function(Function::Cubic)
        });
        let progress = intro.read().value();

        rect()
            .layer(Layer::Overlay)
            .position(Position::new_global().top(0.).left(0.))
            .width(Size::window_percent(100.))
            .height(Size::window_percent(100.))
            // Purely decorative the drop must reach the shell handler beneath
            .interactive(false)
            .center()
            .opacity(progress)
            .background(Color::from_argb(190, 10, 14, 20))
            .child(
                rect()
                    .vertical()
                    .center()
                    .spacing(10.)
                    .padding(Gaps::new_symmetric(22., 28.))
                    .max_width(Size::px(360.))
                    .offset_y((1. - progress) * 12.)
                    .corner_radius(rounded(16.))
                    .background(colors::card())
                    .border(border_all_color(1., colors::brand().with_a(120)))
                    .shadow(Shadow::from((
                        0.,
                        16.,
                        44.,
                        0.,
                        Color::from_argb(160, 0, 0, 0),
                    )))
                    .child(icon_badge(IconType::FolderDownload, 52., 22.))
                    .child(
                        label()
                            .text(t("oneclient.components.file_drop.drop_title"))
                            .font_size(text_size(15.))
                            .font_weight(FontWeight::SEMI_BOLD)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        label()
                            .text(t("oneclient.components.file_drop.drop_subtitle"))
                            .font_size(text_size(12.5))
                            .color(colors::fg_secondary()),
                    ),
            )
    }
}

fn icon_badge(icon: IconType, size: f32, icon_size: f32) -> impl IntoElement {
    rect()
        .width(Size::px(size))
        .height(Size::px(size))
        .center()
        .corner_radius(rounded(size / 2.))
        .background(colors::brand().with_a(46))
        .child(Icon::new(icon).size(icon_size).color(colors::brand()))
}

#[derive(PartialEq)]
struct DropPrompt {
    files: Vec<PathBuf>,
    pending: State<Vec<PathBuf>>,
}

impl Component for DropPrompt {
    fn render(&self) -> impl IntoElement {
        let route = use_route::<Route>();
        let active_cluster = use_active_cluster_id();
        let clusters_query = use_clusters();
        let dispatch = use_dispatch();

        let files = self.files.clone();
        let mut pending = self.pending;

        let target = route_target(&route);
        let initial_cluster = target.map(|(id, _)| id).or(*active_cluster.peek());
        let selected_cluster = use_state(move || initial_cluster);
        let remembered_world = use_datapack_world();
        // Absent entries fall back to the inferred type covering drops landing mid-prompt
        let overrides = use_state(HashMap::<PathBuf, ContentType>::new);

        let clusters: Vec<Cluster> = settled_or_loading(&clusters_query).unwrap_or_default();

        // The remembered cluster may have been deleted while the prompt was open
        let cluster_id = selected_cluster
            .read()
            .filter(|id| clusters.iter().any(|c| c.id == *id))
            .or_else(|| clusters.first().map(|c| c.id));

        let worlds_query = use_cluster_worlds(cluster_id.unwrap_or_default());
        let worlds: Vec<String> = try_cluster_worlds(&worlds_query)
            .unwrap_or_default()
            .into_iter()
            .map(|w| w.folder_name)
            .collect();

        let body = match cluster_id {
            None => no_clusters_body(pending),
            Some(cluster_id) => prompt_body(
                &files,
                &clusters,
                cluster_id,
                target.map(|(_, ct)| ct),
                selected_cluster,
                &worlds,
                remembered_world,
                overrides,
                dispatch,
                pending,
            ),
        };

        OverlayPopup::new()
            .on_close(move |_| pending.set(Vec::new()))
            .child(
                rect()
                    .width(Size::window_percent(100.))
                    .height(Size::window_percent(100.))
                    .center()
                    .child(
                        rect()
                            .vertical()
                            .width(Size::px(DIALOG_W))
                            .max_width(Size::window_percent(94.))
                            .padding(Gaps::new_all(22.))
                            .spacing(16.)
                            .corner_radius(rounded(16.))
                            .background(colors::card())
                            .border(border_all_color(1., colors::component_border()))
                            .shadow(Shadow::from((
                                0.,
                                18.,
                                52.,
                                0.,
                                Color::from_argb(150, 0, 0, 0),
                            )))
                            .child(body),
                    ),
            )
            .into_element()
    }
}

fn dialog_header(title: String, subtitle: String) -> impl IntoElement {
    rect()
        .horizontal()
        .width(Size::fill())
        // Without Content::Flex the flexed text column doesn't resolve and the
        // badge stops centring against it
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(12.)
        .child(icon_badge(IconType::FilePlus02, 38., 18.))
        .child(
            rect()
                .vertical()
                .width(Size::flex(1.0))
                .spacing(3.)
                .child(
                    label()
                        .text(title)
                        .font_size(text_size(17.))
                        .font_weight(FontWeight::SEMI_BOLD)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .text(subtitle)
                        .font_size(text_size(12.5))
                        .max_lines(2)
                        .color(colors::fg_secondary()),
                ),
        )
}

fn no_clusters_body(mut pending: State<Vec<PathBuf>>) -> Element {
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(16.)
        .child(dialog_header(
            t("oneclient.components.file_drop.no_cluster.title").to_string(),
            t("oneclient.components.file_drop.no_cluster.body").to_string(),
        ))
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .main_align(Alignment::End)
                .child(
                    Button::new()
                        .primary()
                        .on_press(move |_| pending.set(Vec::new()))
                        .text(t("oneclient.common.close")),
                ),
        )
        .into_element()
}

#[allow(clippy::too_many_arguments)]
fn prompt_body(
    files: &[PathBuf],
    clusters: &[Cluster],
    cluster_id: ClusterId,
    route_type: Option<ContentType>,
    selected_cluster: State<Option<ClusterId>>,
    worlds: &[String],
    remembered_world: State<HashMap<ClusterId, String>>,
    overrides: State<HashMap<PathBuf, ContentType>>,
    dispatch: crate::Actions,
    mut pending: State<Vec<PathBuf>>,
) -> Element {
    let cluster_idx = clusters
        .iter()
        .position(|c| c.id == cluster_id)
        .unwrap_or_default();

    let destination = clusters.get(cluster_idx);
    let mod_loader = destination.is_none_or(|c| !c.lacks_mod_loader());
    let dropped = files.len();
    let files: Vec<PathBuf> = files
        .iter()
        .filter(|path| {
            destination.is_none_or(|c| fits_destination(path, c.mc_loader, &c.mc_version))
        })
        .cloned()
        .collect();
    let other_version = dropped - files.len();

    let mut rejected: Vec<PathBuf> = Vec::new();
    let resolved: Vec<(PathBuf, ContentType)> = files
        .iter()
        .filter_map(|path| {
            let content_type = overrides
                .read()
                .get(path)
                .copied()
                .filter(|ct| mod_loader || !ct.needs_mod_loader())
                .or_else(|| infer_content_type(path, route_type, mod_loader));
            match content_type {
                Some(content_type) => Some((path.clone(), content_type)),
                None => {
                    rejected.push(path.clone());
                    None
                }
            }
        })
        .collect();

    let has_datapacks = resolved.iter().any(|(_, ct)| *ct == ContentType::DataPack);
    let world = remembered_world
        .read()
        .get(&cluster_id)
        .filter(|name| worlds.contains(name))
        .cloned()
        .or_else(|| worlds.first().cloned());
    let can_import = !resolved.is_empty() && (!has_datapacks || world.is_some());
    let skipped = rejected.len();
    let destination_name = destination.map(|c| c.name.clone()).unwrap_or_default();

    let import_list = resolved.clone();
    let import_world = world.clone();
    let import = move |_| {
        if !can_import {
            return;
        }
        let (datapacks, packages): (Vec<_>, Vec<_>) = import_list
            .iter()
            .cloned()
            .partition(|(_, ct)| *ct == ContentType::DataPack);
        dispatch.import_local_files(cluster_id, packages);
        if let Some(world) = import_world.clone()
            && !datapacks.is_empty()
        {
            spawn_world_task(
                dispatch.clone(),
                t("oneclient.components.file_drop.datapacks_failed"),
                add_world_datapacks(
                    cluster_id,
                    world,
                    datapacks.into_iter().map(|(path, _)| path).collect(),
                ),
            );
        }
        if skipped > 0 {
            dispatch
                .notify(t("oneclient.components.file_drop.skipped.title"))
                .body(if skipped == 1 {
                    tf(
                        "oneclient.components.file_drop.skipped.body.one",
                        &[&destination_name],
                    )
                } else {
                    tf(
                        "oneclient.components.file_drop.skipped.body.other",
                        &[&destination_name, &skipped],
                    )
                })
                .send();
        }
        pending.set(Vec::new());
    };

    rect()
        .vertical()
        .width(Size::fill())
        .spacing(16.)
        .child(dialog_header(
            if files.len() == 1 {
                t("oneclient.components.file_drop.add.title.one").to_string()
            } else {
                tf(
                    "oneclient.components.file_drop.add.title.other",
                    &[&files.len()],
                )
            },
            t("oneclient.components.file_drop.add.subtitle").to_string(),
        ))
        .child(cluster_field(clusters, cluster_idx, selected_cluster))
        .maybe_child(
            has_datapacks
                .then(|| world_field(worlds, world.as_deref(), cluster_id, remembered_world)),
        )
        .child(file_field(&resolved, &rejected, mod_loader, overrides))
        .maybe_child((other_version > 0).then(|| {
            label()
                .text(tf(
                    "oneclient.components.file_drop.other_version",
                    &[&other_version],
                ))
                .font_size(text_size(12.))
                .color(colors::fg_secondary())
        }))
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .cross_align(Alignment::Center)
                .main_align(Alignment::End)
                .spacing(8.)
                .child(
                    Button::new()
                        .ghost()
                        .on_press(move |_| pending.set(Vec::new()))
                        .text(t("oneclient.common.cancel")),
                )
                .child(
                    Button::new()
                        .primary()
                        .enabled(can_import)
                        .on_press(import)
                        .child(Icon::new(IconType::Plus).size(15.))
                        .text(match files.len() {
                            1 => t("oneclient.components.file_drop.add.confirm.one").to_string(),
                            n => tf("oneclient.components.file_drop.add.confirm.other", &[&n]),
                        }),
                ),
        )
        .into_element()
}

fn field(title: &'static str, control: impl IntoElement) -> impl IntoElement {
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(7.)
        .child(
            label()
                .text(title)
                .font_size(text_size(11.5))
                .font_weight(FontWeight::MEDIUM)
                .color(colors::fg_secondary()),
        )
        .child(control)
}

fn cluster_field(
    clusters: &[Cluster],
    selected_idx: usize,
    mut selected: State<Option<ClusterId>>,
) -> impl IntoElement {
    let current = &clusters[selected_idx];

    field(
        t("oneclient.components.file_drop.destination_cluster"),
        ClusterPickerButton {
            label: format!("{} · {}", current.name, current.mc_version),
            selected: Some(current.id),
            only: Some(clusters.iter().map(|c| c.id).collect()),
            width: Size::fill(),
            height: 32.,
            disabled: false,
            on_pick: (move |cluster: Cluster| selected.set(Some(cluster.id))).into(),
        },
    )
}

fn world_field(
    worlds: &[String],
    current: Option<&str>,
    cluster_id: ClusterId,
    mut remembered: State<HashMap<ClusterId, String>>,
) -> Element {
    let Some(current) = current else {
        return field(
            t("oneclient.components.file_drop.destination_world"),
            label()
                .text(t("oneclient.components.file_drop.no_worlds"))
                .font_size(text_size(12.))
                .color(colors::fg_secondary()),
        )
        .into_element();
    };

    let names = worlds.to_vec();
    field(
        t("oneclient.components.file_drop.destination_world"),
        Dropdown::new(current.to_string(), worlds.to_vec())
            .width(Size::fill())
            .height(Size::px(32.))
            .on_select(move |idx: usize| {
                if let Some(name) = names.get(idx) {
                    remembered.write().insert(cluster_id, name.clone());
                }
            }),
    )
    .into_element()
}

fn file_field(
    resolved: &[(PathBuf, ContentType)],
    rejected: &[PathBuf],
    mod_loader: bool,
    overrides: State<HashMap<PathBuf, ContentType>>,
) -> impl IntoElement {
    let visible = (resolved.len() + rejected.len()).clamp(1, FILE_LIST_MAX_ROWS);
    let rows = resolved
        .iter()
        .map(|(path, content_type)| {
            file_row(path, Some(*content_type), mod_loader, overrides).into_element()
        })
        .chain(
            rejected
                .iter()
                .map(|path| file_row(path, None, mod_loader, overrides).into_element()),
        )
        .collect::<Vec<_>>();

    field(
        t("oneclient.components.file_drop.files"),
        rect()
            .width(Size::fill())
            .padding(Gaps::new_all(6.))
            .corner_radius(rounded(10.))
            .background(colors::page())
            .border(border_all_color(1., colors::component_border()))
            .child(
                ScrollArea::new()
                    .width(Size::fill())
                    .height(Size::px(visible as f32 * FILE_ROW_H))
                    .children(rows),
            ),
    )
}

fn file_row(
    path: &Path,
    content_type: Option<ContentType>,
    mod_loader: bool,
    mut overrides: State<HashMap<PathBuf, ContentType>>,
) -> impl IntoElement {
    let key = path.to_path_buf();
    let types = importable(mod_loader);
    let options: Vec<String> = types
        .iter()
        .map(|ct| content_label(*ct).to_string())
        .collect();
    let control = match content_type {
        Some(content_type) => Dropdown::new(content_label(content_type), options)
            .width(Size::px(TYPE_DROPDOWN_W))
            .height(Size::px(24.))
            .on_select(move |idx: usize| {
                if let Some(content_type) = types.get(idx) {
                    overrides.write().insert(key.clone(), *content_type);
                }
            })
            .into_element(),
        None => label()
            .text(t("oneclient.components.file_drop.needs_loader"))
            .font_size(text_size(12.))
            .max_lines(1)
            .color(colors::fg_secondary())
            .into_element(),
    };

    rect()
        .horizontal()
        .width(Size::fill())
        .height(Size::px(FILE_ROW_H))
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(8.)
        .padding(Gaps::new_symmetric(0., 4.))
        .child(
            Icon::new(IconType::File02)
                .size(13.)
                .color(colors::fg_secondary()),
        )
        .child(
            label()
                .text(file_name(path))
                .font_size(text_size(12.5))
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .width(Size::flex(1.0))
                .color(colors::fg_primary()),
        )
        .child(control)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("oneclient-file-drop-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn game_folder_expands_to_its_content() {
        let profile = scratch("profile");
        for dir in [
            "mods",
            "ResourcePacks",
            "shaderpacks",
            "config",
            "mods/nested.jar",
            "mods/fabric-1.20.4",
            "mods/fabric-1.21",
            "mods/fabric-1.21/deep/skipped.jar",
            "mods/fabric-1.21.4",
            "mods/backup",
        ] {
            fs::create_dir_all(profile.join(dir)).unwrap();
        }
        for file in [
            "mods/sodium.jar",
            "mods/notes.txt",
            "mods/fabric-1.20.4/old.jar",
            "mods/fabric-1.21/lithium.jar",
            "mods/fabric-1.21.4/iris.jar",
            "mods/backup/stale.jar",
            "ResourcePacks/faithful.zip",
            "shaderpacks/complementary.ZIP",
            "config/sodium.jar",
            "options.txt",
        ] {
            fs::write(profile.join(file), b"x").unwrap();
        }

        let files = expand_dropped_folder(&profile).await;
        let names: Vec<_> = files
            .iter()
            .map(|path| path.strip_prefix(&profile).unwrap().to_path_buf())
            .collect();
        assert_eq!(
            names,
            [
                Path::new("ResourcePacks/faithful.zip"),
                Path::new("mods/fabric-1.20.4/old.jar"),
                Path::new("mods/fabric-1.21/lithium.jar"),
                Path::new("mods/fabric-1.21.4/iris.jar"),
                Path::new("mods/sodium.jar"),
                Path::new("shaderpacks/complementary.ZIP"),
            ]
        );

        assert_eq!(
            expand_dropped_folder(&profile.join("mods")).await,
            [
                profile.join("mods/fabric-1.20.4/old.jar"),
                profile.join("mods/fabric-1.21/lithium.jar"),
                profile.join("mods/fabric-1.21.4/iris.jar"),
                profile.join("mods/sodium.jar")
            ]
        );
        assert!(
            expand_dropped_folder(&profile.join("config"))
                .await
                .is_empty()
        );
        fs::remove_dir_all(&profile).unwrap();
    }

    #[tokio::test]
    async fn lone_version_folder_is_imported() {
        let profile = scratch("lone");
        fs::create_dir_all(profile.join("mods/fabric-1.21.11")).unwrap();
        fs::write(profile.join("mods/fabric-1.21.11/sodium.jar"), b"x").unwrap();

        assert_eq!(
            expand_dropped_folder(&profile).await,
            [profile.join("mods/fabric-1.21.11/sodium.jar")]
        );
        assert_eq!(
            expand_dropped_folder(&profile.join("mods/fabric-1.21.11")).await,
            [profile.join("mods/fabric-1.21.11/sodium.jar")]
        );
        fs::remove_dir_all(&profile).unwrap();
    }

    #[test]
    fn version_folder_must_match_destination() {
        let mods = Path::new("profile").join("mods");
        let fabric_121 = mods.join("fabric-1.21").join("lithium.jar");
        assert!(fits_destination(&fabric_121, GameLoader::Fabric, "1.21"));
        assert!(fits_destination(&fabric_121, GameLoader::Fabric, "1.21.0"));
        assert!(fits_destination(&fabric_121, GameLoader::Quilt, "1.21"));
        assert!(!fits_destination(&fabric_121, GameLoader::Fabric, "1.21.4"));
        assert!(!fits_destination(&fabric_121, GameLoader::NeoForge, "1.21"));
        assert!(fits_destination(
            &mods.join("1.20.1").join("a.jar"),
            GameLoader::Forge,
            "1.20.1"
        ));
        assert!(fits_destination(
            &mods.join("a.jar"),
            GameLoader::Fabric,
            "1.8.9"
        ));
        assert!(fits_destination(
            &Path::new("downloads").join("fabric-1.21").join("a.jar"),
            GameLoader::Fabric,
            "1.8.9"
        ));

        let zip = mods.join("forge-1.12.2").join("old.zip");
        assert_eq!(
            infer_content_type(&zip, Some(ContentType::ResourcePack), true),
            Some(ContentType::Mod)
        );
    }

    #[test]
    fn folder_picks_content_type_over_route() {
        let shader = Path::new("profile").join("shaderpacks").join("pack.zip");
        assert_eq!(
            infer_content_type(&shader, Some(ContentType::Mod), true),
            Some(ContentType::Shader)
        );
        assert_eq!(
            infer_content_type(&shader, Some(ContentType::ResourcePack), false),
            None
        );
        let pack = Path::new("profile").join("ResourcePacks").join("pack.zip");
        assert_eq!(
            infer_content_type(&pack, Some(ContentType::Mod), true),
            Some(ContentType::ResourcePack)
        );
    }
}
