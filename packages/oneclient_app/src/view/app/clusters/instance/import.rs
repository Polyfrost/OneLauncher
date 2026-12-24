use freya::prelude::*;
use oneclient_common::domain::GameLoader;

use oneclient_core::{ExternalDetection, ExternalInstance, detect_external_folder};

use super::cards::{BUNDLE_CARD_H, CellCard, bundle_columns, cell_card};
use crate::components::{Button, GRID_GAP, Icon, IconType, ScrollArea, centered_spinner};
use crate::hooks::{Actions, external_launchers, use_dispatch, use_external_launchers};
use crate::i18n::{t, tf};
use crate::launcher::off_ui;
use crate::theme::{colors, rounded, text_size};
use crate::ui::fixed_grid;

/// Its own component so the disk scan only runs once this step is shown
///
/// Fills the wizard body (the shell leaves scrolling to it) so the loading
/// and empty states sit in the middle of the pane
#[derive(PartialEq)]
pub struct ImportStep {
    pub chosen: State<Vec<ExternalInstance>>,
    pub extra: State<Vec<ExternalDetection>>,
}

impl Component for ImportStep {
    fn render(&self) -> impl IntoElement {
        let query = use_external_launchers();
        let dispatch = use_dispatch();
        let chosen = self.chosen;
        let extra = self.extra;

        let Some(found) = external_launchers(&query) else {
            return rect()
                .width(Size::fill())
                .height(Size::fill())
                .child(centered_spinner(t(
                    "oneclient.clusters.instance.import.searching",
                )))
                .into_element();
        };

        let mut detections = found;
        for added in extra.read().iter() {
            match detections.iter_mut().find(|d| d.root == added.root) {
                // Read by hand since, like once its drive was back
                Some(known) if known.problem.is_some() => *known = added.clone(),
                Some(_) => {}
                None => detections.push(added.clone()),
            }
        }

        let listed = detections.clone();

        if detections.is_empty() {
            return nothing_found(dispatch, extra, listed);
        }

        ScrollArea::new()
            .scrollbar_gutter(true)
            .width(Size::fill())
            .height(Size::fill())
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .spacing(20.)
                    .children(
                        detections
                            .iter()
                            .map(|detection| launcher_section(detection, chosen)),
                    )
                    .child(not_listed_row(dispatch, extra, listed)),
            )
            .into_element()
    }
}

fn nothing_found(
    dispatch: Actions,
    extra: State<Vec<ExternalDetection>>,
    listed: Vec<ExternalDetection>,
) -> Element {
    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::fill())
        .center()
        .padding(Gaps::new_symmetric(0., 32.))
        .spacing(8.)
        .child(
            Icon::new(IconType::FolderDownload)
                .size(28.)
                .color(colors::fg_secondary()),
        )
        .child(
            label()
                .text(t("oneclient.clusters.instance.import.none_found.title"))
                .font_size(text_size(14.))
                .font_weight(FontWeight::MEDIUM)
                .color(colors::fg_primary()),
        )
        .child(
            label()
                .text(t(
                    "oneclient.clusters.instance.import.none_found.description",
                ))
                .width(Size::fill())
                .font_size(text_size(12.))
                .text_align(TextAlign::Center)
                .color(colors::fg_secondary()),
        )
        .child(
            label()
                .text(t("oneclient.clusters.instance.import.none_found.hint"))
                .width(Size::fill())
                .font_size(text_size(12.))
                .text_align(TextAlign::Center)
                .color(colors::fg_secondary()),
        )
        .child(
            rect()
                .padding(Gaps::new(8., 0., 0., 0.))
                .child(choose_folder_button(dispatch, extra, listed)),
        )
        .into_element()
}

fn not_listed_row(
    dispatch: Actions,
    extra: State<Vec<ExternalDetection>>,
    listed: Vec<ExternalDetection>,
) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(12.)
        .padding(Gaps::new_symmetric(12., 14.))
        .corner_radius(rounded(10.))
        .background(colors::page_elevated())
        .child(
            label()
                .width(Size::flex(1.0))
                .text(t("oneclient.clusters.instance.import.not_listed"))
                .font_size(text_size(12.))
                .color(colors::fg_secondary()),
        )
        .child(choose_folder_button(dispatch, extra, listed))
        .into_element()
}

/// `listed` are the installs already on screen; picking one of them again,
/// however the path is spelled, must not add a second copy of its section
/// (ticking an instance in both would import it twice)
fn choose_folder_button(
    dispatch: Actions,
    mut extra: State<Vec<ExternalDetection>>,
    listed: Vec<ExternalDetection>,
) -> Element {
    Button::new()
        .secondary()
        .small()
        .on_press(move |_| {
            let dispatch = dispatch.clone();
            let listed = listed.clone();
            spawn(async move {
                let Some(handle) = rfd::AsyncFileDialog::new()
                    .set_title(t("oneclient.clusters.instance.import.dialog.title"))
                    .pick_folder()
                    .await
                else {
                    return;
                };
                let root = handle.path().to_path_buf();
                let found = off_ui(async move {
                    let detection = detect_external_folder(root).await?;
                    let already = detection.as_ref().is_some_and(|detection| {
                        listed
                            .iter()
                            .any(|known| known.problem.is_none() && known.covers(detection))
                    });
                    Ok::<_, oneclient_core::LauncherError>((detection, already))
                })
                .await;
                match found {
                    Ok((Some(detection), true)) => dispatch
                        .notify(t("oneclient.clusters.instance.import.already_listed.title"))
                        .body(tf(
                            "oneclient.clusters.instance.import.already_listed.body",
                            &[&detection.launcher.display_name()],
                        ))
                        .send(),
                    Ok((Some(detection), false)) if !detection.instances.is_empty() => {
                        extra.write().push(detection);
                    }
                    Ok(_) => dispatch
                        .notify(t("oneclient.clusters.instance.import.no_instances.title"))
                        .body(t("oneclient.clusters.instance.import.no_instances.body"))
                        .error()
                        .send(),
                    Err(err) => dispatch
                        .notify(t("oneclient.clusters.instance.import.read_failed"))
                        .body(err.to_string())
                        .error()
                        .send(),
                }
            });
        })
        .child(Icon::new(IconType::Folder).size(14.))
        .text(t("oneclient.clusters.instance.import.choose_folder"))
        .into_element()
}

const UNAVAILABLE_OPACITY: f32 = 0.5;

fn launcher_section(
    detection: &ExternalDetection,
    mut chosen: State<Vec<ExternalInstance>>,
) -> Element {
    let picked = chosen.read().clone();
    let all_picked = detection
        .instances
        .iter()
        .filter(|instance| instance.unsupported_loader.is_none())
        .all(|instance| picked.iter().any(|c| same_instance(c, instance)));

    let cards: Vec<Element> = detection
        .instances
        .iter()
        .map(|instance| {
            if let Some(loader) = &instance.unsupported_loader {
                return rect()
                    .width(Size::fill())
                    .height(Size::fill())
                    .opacity(UNAVAILABLE_OPACITY)
                    .cursor(CursorIcon::NotAllowed)
                    .child(cell_card(CellCard {
                        id: format!(
                            "{}|{}|{}",
                            instance.launcher.id(),
                            instance.game_dir.display(),
                            instance.id
                        ),
                        title: instance.name.clone(),
                        blurb: version_line(instance),
                        meta: Some(tf(
                            "oneclient.clusters.instance.import.unsupported_loader",
                            &[&loader],
                        )),
                        corner: None,
                        selected: false,
                        checkbox: true,
                        on_press: (move |()| {}).into(),
                    }))
                    .into_element();
            }
            let selected = picked.iter().any(|c| same_instance(c, instance));
            let toggled = instance.clone();
            cell_card(CellCard {
                id: format!(
                    "{}|{}|{}",
                    instance.launcher.id(),
                    instance.game_dir.display(),
                    instance.id
                ),
                title: instance.name.clone(),
                blurb: version_line(instance),
                meta: meta_line(instance),
                corner: None,
                selected,
                checkbox: true,
                on_press: (move |()| {
                    let mut list = chosen.write();
                    match list.iter().position(|c| same_instance(c, &toggled)) {
                        Some(index) => {
                            list.remove(index);
                        }
                        None => list.push(toggled.clone()),
                    }
                })
                .into(),
            })
        })
        .collect();

    let section_instances: Vec<ExternalInstance> = detection
        .instances
        .iter()
        .filter(|instance| instance.unsupported_loader.is_none())
        .cloned()
        .collect();
    let toggle_all = (!section_instances.is_empty()).then(|| {
        label()
            .text(if all_picked {
                t("oneclient.clusters.instance.import.clear")
            } else {
                t("oneclient.clusters.instance.import.select_all")
            })
            .font_size(text_size(12.))
            .color(colors::fg_secondary())
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_press(move |_| {
                let mut list = chosen.write();
                if all_picked {
                    list.retain(|c| !section_instances.iter().any(|i| same_instance(i, c)));
                } else {
                    for instance in &section_instances {
                        if !list.iter().any(|c| same_instance(c, instance)) {
                            list.push(instance.clone());
                        }
                    }
                }
            })
    });
    let body = match &detection.problem {
        Some(problem) => label()
            .width(Size::fill())
            .text(tf(
                "oneclient.clusters.instance.import.problem",
                &[&problem],
            ))
            .font_size(text_size(12.))
            .color(colors::fg_secondary())
            .into_element(),
        None => fixed_grid(cards, bundle_columns(), BUNDLE_CARD_H, GRID_GAP),
    };

    rect()
        .vertical()
        .width(Size::fill())
        .spacing(10.)
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .content(Content::Flex)
                .cross_align(Alignment::Center)
                .spacing(8.)
                .child(
                    label()
                        .text(detection.launcher.display_name())
                        .font_size(text_size(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .color(colors::fg_primary()),
                )
                .child(
                    label()
                        .width(Size::flex(1.0))
                        .text(detection.root.display().to_string())
                        .font_size(text_size(11.))
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis)
                        .color(colors::fg_secondary()),
                )
                .maybe_child(toggle_all),
        )
        .child(body)
        .into_element()
}

fn version_line(instance: &ExternalInstance) -> String {
    match (instance.loader, instance.loader_version.as_deref()) {
        (GameLoader::Vanilla, _) => format!("{} · Vanilla", instance.mc_version),
        (loader, Some(version)) => format!("{} · {loader} {version}", instance.mc_version),
        (loader, None) => format!("{} · {loader}", instance.mc_version),
    }
}

fn meta_line(instance: &ExternalInstance) -> Option<String> {
    if instance.linked_pack.is_some() {
        return Some(t("oneclient.clusters.instance.import.linked_pack").to_string());
    }
    if !instance.groups.is_empty() {
        return Some(instance.groups.join(", "));
    }
    let hours = instance.played_secs / 3600;
    (hours > 0).then(|| tf("oneclient.clusters.instance.import.hours_played", &[&hours]))
}

fn same_instance(a: &ExternalInstance, b: &ExternalInstance) -> bool {
    a.key() == b.key()
}
