//! "Which instances would you like to bring over?": the card grid for one
//! source, grouped the way someone coming from it thinks of it

use freya::animation::{
    AnimNum, Ease, Function, OnChange, OnCreation, use_animation_with_dependencies,
};
use freya::prelude::*;
use oneclient_core::{ExternalDetection, ExternalInstance, ExternalLauncher, SourceKind};

use super::ImportCtx;
use super::card::{CardLook, InstanceCard, status_text};
use super::frame::{JumpScroll, SCROLL_GUTTER, keyboard_ring};
use super::plan::{ImportKey, SourcePlan, importable, main_target};
use super::source::GRID_GAP;
use super::sources::{count_text, import_key, launcher_logo, size_text};
use crate::components::{Icon, IconType, TextInput};
use crate::hooks::use_onboarding_selection;
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::onboarding::onboarding_dense;

/// Past this many, a search box helps find one
const SEARCH_FROM: usize = 12;

/// Three across in the step's column, two on narrow windows, so a card's
/// footer keeps room for both its controls
fn per_row(look: CardLook) -> usize {
    if onboarding_dense() {
        let width = Platform::get().current_window().root_size.read().width;
        return if width >= 1000. { 3 } else { 2 };
    }
    look.per_row()
}

/// Launchers that draw their instances as Prism does
fn prism_like(launcher: ExternalLauncher) -> bool {
    matches!(
        launcher,
        ExternalLauncher::Prism | ExternalLauncher::MultiMc | ExternalLauncher::PolyMc
    )
}

/// How a grid's cards look: the way the launcher they come from draws them
fn look_for(launcher: ExternalLauncher, members: &[&ExternalInstance]) -> CardLook {
    if onboarding_dense() {
        return CardLook::Banner;
    }
    match launcher {
        // Lunar's versions on their posters; its modpacks and custom
        // profiles on their own art, logo, icon or version's poster
        ExternalLauncher::Lunar
            if !members.is_empty() && members.iter().all(|i| i.hints.client_profile) =>
        {
            CardLook::Poster
        }
        ExternalLauncher::Lunar => CardLook::Showcase,
        // Feather's players are on Dawn now, which draws them both
        ExternalLauncher::Dawn | ExternalLauncher::Feather => CardLook::Dawn,
        launcher if prism_like(launcher) => CardLook::Cell,
        ExternalLauncher::MinecraftLauncher => CardLook::Row,
        // Everyone else: the instance's own icon, never a stand-in banner
        _ => CardLook::Tile,
    }
}

/// A launcher's own groups only help once there are enough instances to
/// sort; a handful reads better as one grid
const GROUP_FROM: usize = 9;

/// The groups the grid is split into: a client's own versions apart from
/// its modpacks; a launcher's own groups when it has several
fn groups<'a>(
    detection: &'a ExternalDetection,
    shown: &[&'a ExternalInstance],
) -> Vec<(Option<String>, Vec<&'a ExternalInstance>)> {
    let launcher = detection.launcher;
    if launcher.kind() == SourceKind::Client {
        let (own, rest): (Vec<&ExternalInstance>, Vec<&ExternalInstance>) =
            shown.iter().partition(|i| i.hints.client_profile);
        let mut out = Vec::new();
        if !own.is_empty() {
            out.push((
                Some(tf(
                    "oneclient.onboarding.import.instances.group.client",
                    &[&launcher.display_name()],
                )),
                own,
            ));
        }
        if !rest.is_empty() {
            out.push((
                Some(t("oneclient.onboarding.import.instances.group.modded").to_string()),
                rest,
            ));
        }
        if out.len() == 1 {
            out[0].0 = None;
        }
        return out;
    }

    let mut names: Vec<String> = Vec::new();
    for instance in shown {
        if let Some(group) = instance.groups.first()
            && !names.contains(group)
        {
            names.push(group.clone());
        }
    }
    // Prism always shows its groups, "Ungrouped" too; elsewhere they only
    // help once there are enough instances to sort
    let as_prism = prism_like(launcher) && !names.is_empty();
    if !as_prism && (names.len() < 2 || shown.len() < GROUP_FROM) {
        return vec![(None, shown.to_vec())];
    }
    let mut out: Vec<(Option<String>, Vec<&ExternalInstance>)> = names
        .into_iter()
        .map(|name| {
            let members = shown
                .iter()
                .filter(|i| i.groups.first() == Some(&name))
                .copied()
                .collect();
            (Some(name), members)
        })
        .collect();
    let loose: Vec<&ExternalInstance> = shown
        .iter()
        .filter(|i| i.groups.is_empty())
        .copied()
        .collect();
    if !loose.is_empty() {
        out.push((
            Some(t("oneclient.onboarding.import.instances.group.ungrouped").to_string()),
            loose,
        ));
    }
    out
}

pub(crate) fn instances_body(
    ctx: &ImportCtx,
    detection: &ExternalDetection,
    source: &SourcePlan,
) -> Element {
    let query = ctx.search.read().trim().to_lowercase();
    let supported: Vec<&ExternalInstance> = detection
        .instances
        .iter()
        .filter(|i| importable(i))
        .collect();
    let unsupported: Vec<&ExternalInstance> = detection
        .instances
        .iter()
        .filter(|i| !importable(i))
        .collect();
    let searchable = supported.len() > SEARCH_FROM;
    let searching = searchable && !query.is_empty();
    let shown: Vec<&ExternalInstance> = supported
        .iter()
        .filter(|i| !searching || i.name.to_lowercase().contains(&query))
        .copied()
        .collect();

    let mut body: Vec<Element> = Vec::new();
    let grouped = groups(detection, &shown);
    let flat = grouped.iter().all(|g| g.0.is_none());
    let client = detection.launcher.kind() == SourceKind::Client;
    // A client's modpacks are their own group, below its own versions
    let packs_group = client && grouped.len() == 2;
    let mut index = 0usize;
    let collapsible = prism_like(detection.launcher);
    for (i, (name, members)) in grouped.iter().enumerate() {
        if let Some(name) = name {
            // The client's own versions carry its logo, as in the client
            let logo = (client && members.iter().all(|m| m.hints.client_profile))
                .then_some(detection.launcher);
            body.push(group_header(
                ctx,
                source,
                name,
                members,
                packs_group && i == 1,
                logo,
                collapsible,
            ));
            // A folded group, as in Prism, keeps its cards out of sight
            if collapsible && ctx.collapsed.read().contains(name) {
                index += members.len();
                continue;
            }
        }
        body.push(grid(ctx, source, detection.launcher, members, &mut index));
    }
    if shown.is_empty() && searching {
        let mut search = ctx.search;
        body.push(
            rect()
                .vertical()
                .width(Size::fill())
                .padding(Gaps::new_symmetric(36., 0.))
                .cross_align(Alignment::Center)
                .spacing(10.)
                .child(
                    label()
                        .text(tf(
                            "oneclient.onboarding.import.instances.no_match",
                            &[&ctx.search.read().trim()],
                        ))
                        .font_size(text_size(14.))
                        .width(Size::fill())
                        .text_align(TextAlign::Center)
                        .color(colors::fg_secondary_readable()),
                )
                .child(text_action(
                    t("oneclient.onboarding.import.instances.clear_search").to_string(),
                    move || search.set(String::new()),
                ))
                .into_element(),
        );
    }
    if !unsupported.is_empty() {
        let open = *ctx.show_unsupported.read();
        let mut toggle = ctx.show_unsupported;
        body.push(
            Disclosure {
                open,
                text: tf(
                    "oneclient.onboarding.import.instances.unsupported",
                    &[&unsupported.len()],
                ),
                on_press: EventHandler::new(move |()| toggle.toggle()),
            }
            .into_element(),
        );
        if open {
            body.push(unsupported_rows(&unsupported));
        }
    }

    let toolbar = toolbar(
        ctx,
        source,
        &supported,
        &shown,
        searchable,
        flat,
        client,
        packs_group,
    );
    let mut anchors = ctx.anchors;

    rect()
        .vertical()
        .width(Size::fill())
        .height(Size::fill())
        .content(Content::Flex)
        .spacing(12.)
        .maybe_child(toolbar.map(|toolbar| {
            rect()
                .width(Size::fill())
                .padding(Gaps::new(0., SCROLL_GUTTER, 0., 0.))
                .child(toolbar)
                .into_element()
        }))
        .child(
            rect()
                .width(Size::fill())
                .height(Size::flex(1.))
                .child(JumpScroll {
                    content: rect()
                        .vertical()
                        .width(Size::fill())
                        .spacing(GRID_GAP)
                        .padding(Gaps::new(2., SCROLL_GUTTER, 12., 0.))
                        .on_sized(move |e: Event<SizedEventData>| {
                            anchors.write().0 = e.area.min_y();
                        })
                        .children(body)
                        .into_element(),
                    controller: ctx.scroll,
                }),
        )
        .into_element()
}

/// The instances that can't come, each with why, readable rather than
/// greyed out: they are information, not choices
fn unsupported_rows(instances: &[&ExternalInstance]) -> Element {
    let rows: Vec<Element> = instances
        .iter()
        .enumerate()
        .map(|(i, instance)| {
            let mut row = rect()
                .horizontal()
                .width(Size::fill())
                .height(Size::px(52.))
                .content(Content::Flex)
                .cross_align(Alignment::Center)
                .spacing(12.)
                .padding(Gaps::new_symmetric(0., 14.));
            if i > 0 {
                row = row.border(
                    Border::new()
                        .fill(colors::component_border())
                        .width(BorderWidth {
                            top: 1.,
                            right: 0.,
                            bottom: 0.,
                            left: 0.,
                        })
                        .alignment(BorderAlignment::Inner),
                );
            }
            row.child(
                Icon::new(IconType::AlertCircle)
                    .size(14.)
                    .color(colors::fg_secondary_readable()),
            )
            .child(
                label()
                    .text(instance.name.clone())
                    .font_size(text_size(13.5))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .width(Size::flex(1.))
                    .color(colors::fg_primary()),
            )
            .child(
                label()
                    .text(status_text(instance))
                    .font_size(text_size(12.5))
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .max_width(Size::percent(60.))
                    .color(colors::fg_secondary_readable()),
            )
            .into_element()
        })
        .collect();
    rect()
        .vertical()
        .width(Size::fill())
        .corner_radius(rounded(12.))
        .border(border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner))
        .overflow(Overflow::Clip)
        .children(rows)
        .into_element()
}

/// "4 of 5 selected · 1 can't come over", the search box and the bulk
/// action. Grouped grids count per group instead, in their headers; a
/// client's grid says where its picks go instead, the modpacks part a way
/// down to them
#[allow(clippy::too_many_arguments)]
fn toolbar(
    ctx: &ImportCtx,
    source: &SourcePlan,
    supported: &[&ExternalInstance],
    shown: &[&ExternalInstance],
    searchable: bool,
    flat: bool,
    client: bool,
    packs_group: bool,
) -> Option<Element> {
    if !flat && !searchable && !client {
        return None;
    }
    let keys: Vec<ImportKey> = supported.iter().map(|i| import_key(i)).collect();
    let chosen = keys
        .iter()
        .filter(|k| source.picks.get(*k).is_some_and(|p| p.selected))
        .count();
    let blocked = source.picks.len().saturating_sub(keys.len());
    let mut counter = tf(
        "oneclient.onboarding.import.instances.counter",
        &[&chosen, &keys.len()],
    );
    if blocked > 0 {
        counter = format!(
            "{counter} · {}",
            tf(
                "oneclient.onboarding.import.instances.counter_blocked",
                &[&blocked]
            )
        );
    }
    let searching = searchable && !ctx.search.read().trim().is_empty();
    let shown_keys: Vec<ImportKey> = shown.iter().map(|i| import_key(i)).collect();
    let mut search = ctx.search;
    Some(
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(36.))
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .child(if client {
                client_split(ctx, source, supported, packs_group)
            } else {
                label()
                    .text(counter)
                    .font_size(text_size(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .max_lines(1)
                    .text_overflow(TextOverflow::Ellipsis)
                    .width(Size::flex(1.))
                    .color(colors::fg_secondary_readable())
                    .into_element()
            })
            .maybe_child(searchable.then(|| {
                rect()
                    .width(Size::px(if onboarding_dense() { 200. } else { 260. }))
                    .child(
                        TextInput::new(ctx.search)
                            .compact()
                            .placeholder(t("oneclient.onboarding.import.instances.search"))
                            .leading(
                                Icon::new(IconType::SearchMd)
                                    .size(14.)
                                    .color(colors::fg_secondary())
                                    .into_element(),
                            )
                            .trailing(if searching {
                                rect()
                                    .center()
                                    .width(Size::px(20.))
                                    .height(Size::px(20.))
                                    .corner_radius(rounded(999.))
                                    .a11y_role(AccessibilityRole::Button)
                                    .cursor(CursorIcon::Pointer)
                                    .on_press(move |e: Event<PressEventData>| {
                                        e.stop_propagation();
                                        search.set(String::new());
                                    })
                                    .child(
                                        Icon::new(IconType::XClose)
                                            .size(14.)
                                            .color(colors::fg_secondary_readable()),
                                    )
                                    .into_element()
                            } else {
                                rect().into_element()
                            }),
                    )
                    .into_element()
            }))
            .maybe_child(
                (flat && !searching || searching && !shown_keys.is_empty()).then(|| {
                    if searching {
                        // With a search, the action only touches what is shown
                        select_all(ctx, source, shown_keys, true)
                    } else {
                        select_all(ctx, source, keys, false)
                    }
                }),
            )
            .into_element(),
    )
}

/// A word that does something, in the accent's readable text colour
fn text_action(text: String, mut on_press: impl FnMut() + 'static) -> Element {
    TextAction {
        text,
        on_press: EventHandler::new(move |()| on_press()),
    }
    .into_element()
}

#[derive(PartialEq)]
struct TextAction {
    text: String,
    on_press: EventHandler<()>,
}

impl Component for TextAction {
    fn render(&self) -> impl IntoElement {
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let on_press = self.on_press.clone();
        rect()
            .padding(Gaps::new_symmetric(2., 4.))
            .corner_radius(rounded(6.))
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_press(move |_| on_press.call(()))
            .child(
                label()
                    .text(self.text.clone())
                    .font_size(text_size(13.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .max_lines(1)
                    .color(colors::brand_text()),
            )
    }
}

/// "Can't be brought over (1)", which opens to say why
#[derive(PartialEq)]
pub(crate) struct Disclosure {
    pub(crate) open: bool,
    pub(crate) text: String,
    pub(crate) on_press: EventHandler<()>,
}

impl Component for Disclosure {
    fn render(&self) -> impl IntoElement {
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let on_press = self.on_press.clone();
        rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(6.)
            .padding(Gaps::new(6., 8., 4., 2.))
            .corner_radius(rounded(6.))
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_press(move |_| on_press.call(()))
            .child(
                Icon::new(if self.open {
                    IconType::ChevronDown
                } else {
                    IconType::ChevronRight
                })
                .size(16.)
                .color(colors::fg_secondary_readable()),
            )
            .child(
                label()
                    .text(self.text.clone())
                    .font_size(text_size(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .color(colors::fg_secondary_readable()),
            )
    }
}

/// Select all / Clear selection for `keys`; "these" when they are what a
/// search matched
fn select_all(ctx: &ImportCtx, source: &SourcePlan, keys: Vec<ImportKey>, these: bool) -> Element {
    let chosen = keys
        .iter()
        .filter(|k| source.picks.get(*k).is_some_and(|p| p.selected))
        .count();
    let all = chosen == keys.len() && chosen > 0;
    let mut plan = ctx.plan;
    let id = source.id.clone();
    let n = keys.len();
    let text = match (these, all) {
        (true, true) => tf("oneclient.onboarding.import.instances.clear_these", &[&n]),
        (true, false) => tf("oneclient.onboarding.import.instances.select_these", &[&n]),
        (false, true) => t("oneclient.onboarding.import.instances.clear").to_string(),
        (false, false) => t("oneclient.onboarding.import.instances.select_all").to_string(),
    };
    text_action(text, move || plan.write().set_all(&id, &keys, !all))
}

fn group_header(
    ctx: &ImportCtx,
    source: &SourcePlan,
    name: &str,
    members: &[&ExternalInstance],
    packs: bool,
    logo: Option<ExternalLauncher>,
    collapsible: bool,
) -> Element {
    let keys: Vec<ImportKey> = members.iter().map(|i| import_key(i)).collect();
    let folded = collapsible && ctx.collapsed.read().iter().any(|n| n == name);
    let chosen = keys
        .iter()
        .filter(|k| source.picks.get(*k).is_some_and(|p| p.selected))
        .count();
    let mut anchors = ctx.anchors;
    rect()
        // Where "2 modpacks selected" goes
        .maybe(packs, |el| {
            el.on_sized(move |e: Event<SizedEventData>| {
                anchors.write().1 = Some(e.area.min_y());
            })
        })
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(12.)
        .padding(Gaps::new(6., 0., 0., 0.))
        .maybe_child(logo.map(|launcher| launcher_logo(launcher, 20.)))
        .child(if collapsible {
            GroupToggle {
                name: name.to_string(),
                folded,
                collapsed: ctx.collapsed,
            }
            .into_element()
        } else {
            label()
                .text(name.to_string())
                .font_size(text_size(14.))
                .font_weight(FontWeight::SEMI_BOLD)
                .max_lines(1)
                .color(colors::fg_primary())
                .into_element()
        })
        .child(
            label()
                .text(tf(
                    "oneclient.onboarding.import.instances.group_count",
                    &[&chosen, &keys.len()],
                ))
                .font_size(text_size(13.))
                .font_weight(FontWeight::MEDIUM)
                .max_lines(1)
                .color(colors::fg_secondary_readable()),
        )
        .child(
            rect()
                .width(Size::flex(1.))
                .height(Size::px(1.))
                .background(colors::component_border()),
        )
        .child(select_all(ctx, source, keys, false))
        .into_element()
}

/// "▾ SMP": a Prism group's name, which folds the group away as in Prism
#[derive(PartialEq)]
struct GroupToggle {
    name: String,
    folded: bool,
    collapsed: State<Vec<String>>,
}

impl Component for GroupToggle {
    fn render(&self) -> impl IntoElement {
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let mut hovering = use_state(|| false);
        let mut collapsed = self.collapsed;
        let name = self.name.clone();
        rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(6.)
            .padding(Gaps::new_symmetric(3., 6.))
            .corner_radius(rounded(7.))
            .background(if *hovering.read() {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .a11y_builder({
                let folded = self.folded;
                move |node| node.set_expanded(!folded)
            })
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |_| {
                let mut list = collapsed.write();
                match list.iter().position(|n| *n == name) {
                    Some(at) => {
                        list.remove(at);
                    }
                    None => list.push(name.clone()),
                }
            })
            .child(
                Icon::new(if self.folded {
                    IconType::ChevronRight
                } else {
                    IconType::ChevronDown
                })
                .size(16.)
                .color(colors::fg_secondary_readable()),
            )
            .child(
                label()
                    .text(self.name.clone())
                    .font_size(text_size(14.))
                    .font_weight(FontWeight::SEMI_BOLD)
                    .max_lines(1)
                    .color(colors::fg_primary()),
            )
    }
}

fn grid(
    ctx: &ImportCtx,
    source: &SourcePlan,
    launcher: ExternalLauncher,
    members: &[&ExternalInstance],
    index: &mut usize,
) -> Element {
    let look = look_for(launcher, members);
    let per_row = per_row(look);
    let plan = ctx.plan.read();
    let rows: Vec<Element> = members
        .chunks(per_row)
        .map(|chunk| {
            let any_selected = chunk.iter().any(|i| {
                importable(i) && source.picks.get(&import_key(i)).is_some_and(|p| p.selected)
            });
            let mut cards: Vec<Element> = Vec::new();
            for instance in chunk {
                let key = import_key(instance);
                let pick = source
                    .picks
                    .get(&key)
                    .copied()
                    .unwrap_or(super::plan::InstancePick {
                        selected: false,
                        main: None,
                        fits: None,
                        features: false,
                    });
                let target = main_target(instance, &ctx.items)
                    .map(|cb| (cb.cluster.id, cb.cluster.mc_version.clone()));
                let claimed_by = target.as_ref().and_then(|(id, _)| {
                    plan.claims(&source.id, &key)
                        .get(id)
                        .and_then(|other| ctx.name_of(other))
                });
                cards.push(
                    InstanceCard {
                        instance: (*instance).clone(),
                        source: source.id.clone(),
                        key: key.clone(),
                        pick,
                        target,
                        claimed_by,
                        support: ctx.support.get(&key).cloned(),
                        plan: ctx.plan,
                        menu: ctx.menu,
                        toast: ctx.toast,
                        names: ctx.names.clone(),
                        index: *index,
                        look,
                    }
                    .into_element(),
                );
                *index += 1;
            }
            CardRow {
                cards,
                per_row,
                open: any_selected,
                look,
            }
            .into_element()
        })
        .collect();
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(GRID_GAP)
        .children(rows)
        .into_element()
}

/// A row of cards that grows and shrinks with its footers, rather than
/// jumping, when the first card in it is picked or the last one unpicked
#[derive(PartialEq)]
struct CardRow {
    cards: Vec<Element>,
    per_row: usize,
    open: bool,
    look: CardLook,
}

impl Component for CardRow {
    fn render(&self) -> impl IntoElement {
        let reduce_motion = *use_onboarding_selection().reduce_motion.read();
        let open = self.open;
        let anim = use_animation_with_dependencies(&open, |conf, on| {
            conf.on_change(OnChange::Rerun);
            conf.on_creation(OnCreation::Finish);
            let (from, to) = if *on { (0., 1.) } else { (1., 0.) };
            AnimNum::new(from, to)
                .time(160)
                .ease(Ease::Out)
                .function(Function::Cubic)
        });
        let p = if reduce_motion {
            if open { 1. } else { 0. }
        } else {
            anim.get().value()
        };
        // A tile's icon is as tall as the card is wide: the row's height
        // follows its width
        let mut width = use_state(|| 0f32);
        let gaps = GRID_GAP * (self.per_row.saturating_sub(1)) as f32;
        let card_w = match *width.read() {
            w if w > 0. => (w - gaps) / self.per_row as f32,
            _ => 200.,
        };
        let height = self.look.row_height(card_w, p);
        let mut line = rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(height))
            .on_sized(move |e: Event<SizedEventData>| {
                width.set_if_modified(e.area.width());
            })
            .content(Content::Flex)
            .spacing(GRID_GAP);
        for card in &self.cards {
            line = line.child(
                rect()
                    .width(Size::flex(1.))
                    .height(Size::fill())
                    .child(card.clone()),
            );
        }
        // A short last row keeps the columns of the rows above
        for _ in self.cards.len()..self.per_row {
            line = line.child(rect().width(Size::flex(1.)));
        }
        line
    }
}

/// "3 into OneClient · 1 new instance · 2 modpacks selected": what a
/// client's picks become, said above its grid; the modpacks part takes the
/// player down to them when they are a group of their own
pub(crate) fn client_split_parts(
    source: &SourcePlan,
    packs: &[ImportKey],
) -> (Vec<String>, String) {
    let mut parts = Vec::new();
    let mains = source.selected().filter(|(_, p)| p.main.is_some()).count();
    if mains > 0 {
        parts.push(tf("oneclient.onboarding.import.tally.into", &[&mains]));
    }
    let picked_packs = packs
        .iter()
        .filter(|k| source.picks.get(*k).is_some_and(|p| p.selected))
        .count();
    let own = source.selected_count() - mains - picked_packs;
    if own > 0 {
        parts.push(count_text(
            own,
            "oneclient.onboarding.import.tally.new.one",
            "oneclient.onboarding.import.tally.new.other",
        ));
    }
    let packs_text = if picked_packs == 0 {
        t("oneclient.onboarding.import.instances.split.no_packs").to_string()
    } else {
        count_text(
            picked_packs,
            "oneclient.onboarding.import.instances.split.packs.one",
            "oneclient.onboarding.import.instances.split.packs.other",
        )
    };
    (parts, packs_text)
}

fn client_split(
    ctx: &ImportCtx,
    source: &SourcePlan,
    supported: &[&ExternalInstance],
    packs_group: bool,
) -> Element {
    let packs: Vec<ImportKey> = supported
        .iter()
        .filter(|i| !i.hints.client_profile)
        .map(|i| import_key(i))
        .collect();
    let (mut parts, packs_text) = client_split_parts(source, &packs);
    // Nothing goes into a OneClient version: a plain count says more
    if packs.is_empty() && source.selected().all(|(_, p)| p.main.is_none()) {
        parts = vec![tf(
            "oneclient.onboarding.import.instances.counter",
            &[&source.selected_count(), &supported.len()],
        )];
    }
    // No modpacks to point at: the line ends with what is already said
    let lead = match (parts.is_empty(), packs.is_empty()) {
        (true, _) => String::new(),
        (false, true) => parts.join(" · "),
        (false, false) => format!("{} · ", parts.join(" · ")),
    };
    let words = |text: String| {
        label()
            .text(text)
            .font_size(text_size(13.))
            .font_weight(FontWeight::MEDIUM)
            .max_lines(1)
            .color(colors::fg_secondary_readable())
            .into_element()
    };
    let anchors = ctx.anchors;
    let mut scroll = ctx.scroll;
    rect()
        .horizontal()
        .width(Size::flex(1.))
        .cross_align(Alignment::Center)
        .maybe_child((!lead.is_empty()).then(|| words(lead)))
        .child(if packs_group {
            text_action(packs_text, move || {
                // The group's heading to the top of the grid, its cards
                // under it
                let (top, packs) = *anchors.peek();
                if let Some(at) = packs {
                    scroll.scroll_to_y(-((at - top - 2.).max(0.).round() as i32));
                }
            })
        } else if packs.is_empty() {
            rect().into_element()
        } else {
            words(packs_text)
        })
        .into_element()
}

/// "5 instances · about 6.8 GB to copy"; with some going into OneClient's
/// versions, "3 into OneClient · 2 new instances · about 6.8 GB to copy",
/// which also says picks further down the grid are there. A client says
/// that split above its grid, so here it only counts
pub(crate) fn tally(ctx: &ImportCtx, source: &SourcePlan, client: bool) -> String {
    tally_text(source, ctx.bytes_to_copy(source), client)
}

pub(crate) fn tally_text(source: &SourcePlan, bytes: Option<u64>, client: bool) -> String {
    let n = source.selected_count();
    if n == 0 {
        return t("oneclient.onboarding.import.tally.nothing").to_string();
    }
    let mains = source.selected().filter(|(_, p)| p.main.is_some()).count();
    if mains > 0 && !client {
        let own = n - mains;
        let mut parts = vec![tf("oneclient.onboarding.import.tally.into", &[&mains])];
        if own > 0 {
            parts.push(count_text(
                own,
                "oneclient.onboarding.import.tally.new.one",
                "oneclient.onboarding.import.tally.new.other",
            ));
        }
        parts.push(match bytes {
            Some(bytes) => tf(
                "oneclient.onboarding.import.tally.copy",
                &[&size_text(bytes)],
            ),
            None => t("oneclient.onboarding.import.tally.measuring_short").to_string(),
        });
        return parts.join(" · ");
    }
    match bytes {
        Some(bytes) if n == 1 => tf(
            "oneclient.onboarding.import.tally.one",
            &[&size_text(bytes)],
        ),
        Some(bytes) => tf(
            "oneclient.onboarding.import.tally.other",
            &[&n, &size_text(bytes)],
        ),
        None => format!(
            "{} · {}",
            super::sources::instances_text(n),
            t("oneclient.onboarding.import.tally.measuring_short")
        ),
    }
}

/// The tally with a warning beside it, not under it: a taller note would
/// push the switch that was just pressed out of the grid
fn tally_with_warning(tally: String, warning: String) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(8.)
        .child(
            Icon::new(IconType::InfoCircle)
                .size(14.)
                .color(colors::fg_secondary_readable()),
        )
        .child(
            label()
                .text(tally)
                .font_size(text_size(12.5))
                .max_lines(1)
                .margin(Gaps::new(0., 10., 0., 0.))
                .color(colors::fg_secondary_readable()),
        )
        .child(
            Icon::new(IconType::AlertTriangle)
                .size(14.)
                .color(colors::code_warn()),
        )
        .child(
            label()
                .text(warning)
                .font_size(text_size(12.5))
                .width(Size::flex(1.))
                .color(colors::fg_primary()),
        )
        .into_element()
}

/// The note under the grid: the tally, and above it a just-moved version
/// with a way back
pub(crate) fn instances_note(ctx: &ImportCtx, source: &SourcePlan) -> Element {
    let client = source.launcher.kind() == SourceKind::Client;
    let text = tally(ctx, source, client);
    let tally = if source.selected().any(|(key, pick)| {
        pick.main.is_none()
            && !pick.features
            && super::plan::features_possible(ctx.support.get(key))
    }) {
        tally_with_warning(text, t("oneclient.onboarding.import.features_off").to_string())
    } else {
        super::frame::note_line(IconType::InfoCircle, text, None)
    };
    let Some(toast) = ctx.toast.read().clone() else {
        return tally;
    };
    let mut plan = ctx.plan;
    let mut toast_state = ctx.toast;
    let undo = toast.undo.clone();
    rect()
        .vertical()
        .width(Size::fill())
        .spacing(8.)
        .child(
            rect()
                .horizontal()
                .width(Size::fill())
                .content(Content::Flex)
                .cross_align(Alignment::Center)
                .spacing(10.)
                .padding(Gaps::new_symmetric(7., 12.))
                .corner_radius(rounded(9.))
                .background(colors::component_bg())
                .border(
                    border_all_color(1., colors::brand().with_a(140))
                        .alignment(BorderAlignment::Inner),
                )
                .child(
                    Icon::new(IconType::InfoCircle)
                        .size(14.)
                        .color(colors::brand_text()),
                )
                .child(
                    label()
                        .text(toast.text)
                        .font_size(text_size(12.5))
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis)
                        .width(Size::flex(1.))
                        .color(colors::fg_primary()),
                )
                .child(text_action(
                    t("oneclient.onboarding.import.card.undo").to_string(),
                    move || {
                        plan.write().undo_main(&undo);
                        toast_state.set(None);
                    },
                )),
        )
        .child(tally)
        .into_element()
}
