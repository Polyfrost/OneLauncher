//! "What should come along?": what the picked instances hold, part by
//! part, with one switch for all of it

use freya::prelude::*;
use oneclient_core::{ExternalLauncher, ImportSurvey, Part, PartFinding};

use super::ImportCtx;
use super::frame::{JumpScroll, SCROLL_GUTTER, keyboard_ring};
use super::other_files::{ChooseButton, OtherFiles, row_box};
use super::plan::{ImportPlan, LARGE_TERRAIN_BYTES, SourcePlan};
use super::source::GRID_GAP;
use super::sources::{count_text, size_text};
use crate::components::{Button, Icon, IconType};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::onboarding::onboarding_compact;

pub(crate) fn part_label(part: Part, launcher: ExternalLauncher) -> String {
    match part {
        Part::Worlds => t("oneclient.onboarding.import.parts.worlds").to_string(),
        Part::MapData => t("oneclient.onboarding.import.parts.map_data").to_string(),
        Part::FarTerrain => t("oneclient.onboarding.import.parts.far_terrain").to_string(),
        Part::Servers => t("oneclient.onboarding.import.parts.servers").to_string(),
        Part::Settings => t("oneclient.onboarding.import.parts.settings").to_string(),
        Part::ResourcePacks => t("oneclient.onboarding.import.parts.resource_packs").to_string(),
        Part::Shaders => t("oneclient.onboarding.import.parts.shaders").to_string(),
        Part::Screenshots => t("oneclient.onboarding.import.parts.screenshots").to_string(),
        Part::Replays => t("oneclient.onboarding.import.parts.replays").to_string(),
        Part::Schematics => t("oneclient.onboarding.import.parts.schematics").to_string(),
        Part::Mods => t("oneclient.onboarding.import.parts.mods").to_string(),
        Part::ModSettings => t("oneclient.onboarding.import.parts.mod_settings").to_string(),
        Part::ClientSettings => tf(
            "oneclient.onboarding.import.parts.client_settings",
            &[&launcher.display_name()],
        ),
        Part::Other => t("oneclient.onboarding.import.parts.other").to_string(),
    }
}

fn part_icon(part: Part) -> IconType {
    match part {
        Part::Worlds => IconType::Globe01,
        Part::MapData => IconType::LayersThree01,
        Part::FarTerrain => IconType::Maximize01,
        Part::Servers => IconType::Users01,
        Part::Settings => IconType::Settings01,
        Part::ResourcePacks => IconType::PaintPour,
        Part::Shaders => IconType::Colors,
        Part::Screenshots => IconType::Eye,
        Part::Replays => IconType::Play,
        Part::Schematics => IconType::Pencil01,
        Part::Mods => IconType::Cube01,
        Part::ModSettings => IconType::Sliders04,
        Part::ClientSettings => IconType::LayoutTop,
        Part::Other => IconType::File02,
    }
}

/// Which parts this source's picks can take at all: main versions never
/// take mods, their settings or other files; only they take HUD settings
pub(crate) fn applicable(part: Part, source: &SourcePlan) -> bool {
    let mains = source.selected().filter(|(_, p)| p.main.is_some()).count();
    let own = source.selected_count() - mains;
    if part.main_only() {
        return mains > 0;
    }
    part.fits_main() || own > 0
}

/// What the picks hold that can really be copied: parts a main version
/// takes from every pick, mods, mod settings and other files only from the
/// picks that stay instances of their own (`own`; `None` when there are
/// none). A main-bound instance's 400 mods are never counted or sized
pub(crate) fn eligible_survey(all: &ImportSurvey, own: Option<&ImportSurvey>) -> ImportSurvey {
    let mut findings: Vec<PartFinding> = all
        .findings
        .iter()
        .filter(|f| f.part.fits_main())
        .cloned()
        .collect();
    if let Some(own) = own {
        findings.extend(own.findings.iter().filter(|f| !f.part.fits_main()).cloned());
    }
    findings.sort_by_key(|f| Part::ALL.iter().position(|p| *p == f.part));
    let measured = all.total_bytes.is_some() && own.is_none_or(|own| own.total_bytes.is_some());
    let total_bytes = measured.then(|| findings.iter().filter_map(|f| f.bytes).sum());
    ImportSurvey {
        findings,
        total_bytes,
    }
}

/// The bytes the parts left on would copy
pub(crate) fn copy_bytes(sizes: &ImportSurvey, source: &SourcePlan) -> u64 {
    sizes
        .findings
        .iter()
        .filter(|f| source.parts.contains(f.part) && applicable(f.part, source))
        .filter_map(|f| part_bytes(f, source))
        .sum()
}

/// What a part would copy: "Other files" without the single ones left out
fn part_bytes(finding: &PartFinding, source: &SourcePlan) -> Option<u64> {
    let left: u64 = if finding.part == Part::Other && source.parts.contains(Part::Other) {
        finding
            .largest
            .iter()
            .filter(|(name, _)| !source.brings_other(name))
            .map(|(_, bytes)| *bytes)
            .sum()
    } else {
        0
    };
    finding.bytes.map(|bytes| bytes.saturating_sub(left))
}

pub(super) fn size_or_small(bytes: u64) -> String {
    if bytes >= MEGABYTE {
        size_text(bytes)
    } else {
        t("oneclient.onboarding.import.bring.under_mb").to_string()
    }
}

/// Whether going on would carry what the screen really found: the count is
/// in, and distant terrain, which is left out by default only when large,
/// has been sized (or the player decided themselves)
pub(crate) fn settled(ctx: &ImportCtx, source: &SourcePlan) -> bool {
    let Some(counts) = ctx.counts.as_ref() else {
        return false;
    };
    !source.terrain_pending(
        counts.get(Part::FarTerrain).is_some(),
        applicable(Part::FarTerrain, source),
        ctx.sizes.is_some(),
    )
}

/// The parts found that apply, in screen order. A client's HUD is not one
/// of them: it is handed to the game, whose own setup asks about it
pub(crate) fn shown_parts(survey: &ImportSurvey, source: &SourcePlan) -> Vec<Part> {
    survey
        .parts()
        .filter(|part| *part != Part::ClientSettings && applicable(*part, source))
        .collect()
}

/// What an import is worth doing for: the parts shown or, when there are
/// none, the HUD the game is handed
pub(crate) fn carried_parts(survey: &ImportSurvey, source: &SourcePlan) -> Vec<Part> {
    let shown = shown_parts(survey, source);
    if shown.is_empty()
        && survey.get(Part::ClientSettings).is_some()
        && applicable(Part::ClientSettings, source)
    {
        return vec![Part::ClientSettings];
    }
    shown
}

fn count_line(finding: &PartFinding, source: &SourcePlan) -> String {
    let n = finding.count;
    let mains = source.selected().filter(|(_, p)| p.main.is_some()).count();
    let own = source.selected_count() - mains;
    match finding.part {
        Part::Servers if !finding.counted => {
            t("oneclient.onboarding.import.bring.server_list").to_string()
        }
        _ if n == 0 => t("oneclient.onboarding.import.bring.unavailable").to_string(),
        Part::Worlds => count_text(
            n,
            "oneclient.onboarding.import.bring.worlds.one",
            "oneclient.onboarding.import.bring.worlds.other",
        ),
        Part::MapData => count_text(
            n,
            "oneclient.onboarding.import.bring.places.one",
            "oneclient.onboarding.import.bring.places.other",
        ),
        Part::FarTerrain => count_text(
            n,
            "oneclient.onboarding.import.bring.places.one",
            "oneclient.onboarding.import.bring.places.other",
        ),
        Part::Servers => count_text(
            n,
            "oneclient.onboarding.import.bring.servers.one",
            "oneclient.onboarding.import.bring.servers.other",
        ),
        Part::Settings => t("oneclient.onboarding.import.bring.settings").to_string(),
        Part::ResourcePacks => count_text(
            n,
            "oneclient.onboarding.import.bring.packs.one",
            "oneclient.onboarding.import.bring.packs.other",
        ),
        Part::Shaders => count_text(
            n,
            "oneclient.onboarding.import.bring.shaders.one",
            "oneclient.onboarding.import.bring.shaders.other",
        ),
        Part::Screenshots => count_text(
            n,
            "oneclient.onboarding.import.bring.screenshots.one",
            "oneclient.onboarding.import.bring.screenshots.other",
        ),
        Part::Replays => count_text(
            n,
            "oneclient.onboarding.import.bring.replays.one",
            "oneclient.onboarding.import.bring.replays.other",
        ),
        Part::Schematics => count_text(
            n,
            "oneclient.onboarding.import.bring.files.one",
            "oneclient.onboarding.import.bring.files.other",
        ),
        Part::Mods if mains > 0 => format!(
            "{} · {}",
            count_text(
                n,
                "oneclient.onboarding.import.bring.mods.one",
                "oneclient.onboarding.import.bring.mods.other",
            ),
            lower_first(&count_text(
                own,
                "oneclient.onboarding.import.bring.for_new.one",
                "oneclient.onboarding.import.bring.for_new.other",
            ))
        ),
        Part::Mods => count_text(
            n,
            "oneclient.onboarding.import.bring.mods.one",
            "oneclient.onboarding.import.bring.mods.other",
        ),
        Part::ModSettings if mains > 0 => count_text(
            own,
            "oneclient.onboarding.import.bring.for_new.one",
            "oneclient.onboarding.import.bring.for_new.other",
        ),
        Part::ModSettings => count_text(
            finding.instances,
            "oneclient.onboarding.import.bring.for_instances.one",
            "oneclient.onboarding.import.bring.for_instances.other",
        ),
        // Never listed: the game's own setup asks about it
        Part::ClientSettings => String::new(),
        Part::Other => count_text(
            n,
            "oneclient.onboarding.import.bring.items.one",
            "oneclient.onboarding.import.bring.items.other",
        ),
    }
}

/// How many it holds and what takes the most room ("72 items · mostly
/// journeymap, .fabric"); `None` until measured, or for any other part
fn other_line(finding: &PartFinding) -> Option<String> {
    if finding.part != Part::Other {
        return None;
    }
    let big: Vec<&str> = finding
        .largest
        .iter()
        .filter(|(_, bytes)| *bytes >= MEGABYTE)
        .take(OTHER_NAMED)
        .map(|(name, _)| name.as_str())
        .collect();
    if big.is_empty() {
        return None;
    }
    let count = count_text(
        finding.count,
        "oneclient.onboarding.import.bring.items.one",
        "oneclient.onboarding.import.bring.items.other",
    );
    Some(tf(
        "oneclient.onboarding.import.bring.other_mostly",
        &[&count, &big.join(", ")],
    ))
}

/// Named on the "Other files" row itself; the rest show when it is opened
const OTHER_NAMED: usize = 3;

/// Every pick goes into one of OneClient's versions and nothing found that
/// such a version takes is left on: going on would copy nothing at all
pub(crate) fn copies_nothing_now(ctx: &ImportCtx, source: &SourcePlan) -> bool {
    let Some(survey) = ctx.counts.as_ref() else {
        return false;
    };
    if source.selected_count() == 0 || source.selected().any(|(_, p)| p.main.is_none()) {
        return false;
    }
    !carried_parts(survey, source)
        .iter()
        .any(|p| p.fits_main() && source.parts.contains(*p))
}

/// What "Everything we found" says in place of a size when nothing is on:
/// the instances still come, or nothing does
fn nothing_text(source: &SourcePlan) -> String {
    if source.selected().any(|(_, p)| p.main.is_none()) {
        t("oneclient.onboarding.import.bring.only_instances").to_string()
    } else {
        t("oneclient.onboarding.import.bring.no_files").to_string()
    }
}

/// "For 2 new instances" in the middle of a line
fn lower_first(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

pub(crate) fn bring_body(ctx: &ImportCtx, source: &SourcePlan) -> Element {
    let Some(survey) = ctx.counts.clone() else {
        return placeholder(t("oneclient.onboarding.import.bring.looking").to_string());
    };
    let shown = shown_parts(&survey, source);
    if shown.is_empty() {
        return placeholder(t("oneclient.onboarding.import.bring.nothing_found").to_string());
    }
    let sizes = ctx.sizes.as_ref();
    let on: Vec<Part> = shown
        .iter()
        .copied()
        .filter(|p| source.parts.contains(*p))
        .collect();
    let total = ctx.bytes_to_copy(source);
    let size_of = |part: Part| {
        sizes
            .and_then(|s| s.get(part))
            .and_then(|f| part_bytes(f, source))
    };
    let large: Vec<Part> = on
        .iter()
        .copied()
        .filter(|p| size_of(*p).is_some_and(|b| b >= LARGE_BYTES))
        .collect();
    let set_parts = |parts: Vec<Part>, to: bool| {
        let mut plan = ctx.plan;
        let id = source.id.clone();
        EventHandler::new(move |()| {
            let mut plan = plan.write();
            if let Some(source) = plan.source_mut(&id) {
                for part in &parts {
                    source.parts.set(*part, to);
                }
                if parts.contains(&Part::Other) {
                    source.left_files.clear();
                }
                // The buttons decide about distant terrain too
                if parts.contains(&Part::FarTerrain) {
                    source.terrain_touched = true;
                }
            }
        })
    };
    let others_found: Vec<(String, u64)> = sizes
        .and_then(|s| s.get(Part::Other))
        .map(|f| f.largest.clone())
        .unwrap_or_default();
    let others_on: Vec<bool> = others_found
        .iter()
        .map(|(name, _)| source.brings_other(name))
        .collect();
    let some_left = source.parts.contains(Part::Other) && others_on.contains(&false);
    let all = on.len() == shown.len() && !some_left;
    let compact = onboarding_compact();
    let warning = copies_nothing_now(ctx, source).then(|| {
        warning_line(
            tf(
                "oneclient.onboarding.import.bring.nothing_copied",
                &[&source.launcher.display_name()],
            ),
            UNDER_TOTAL,
        )
    });

    let others = ctx
        .plan
        .read()
        .finished()
        .filter(|s| s.id != source.id && s.selected_count() > 0)
        .filter_map(|s| Some(copy_bytes(s.sizes.as_ref()?, s)))
        .sum();
    let disk = total
        .filter(|bytes| *bytes > 0)
        .map(|bytes| DiskWarning { bytes, others }.into_element());
    let summary = Summary {
        size: match total {
            _ if on.is_empty() => nothing_text(source),
            Some(bytes) => size_text(bytes),
            None => t("oneclient.onboarding.import.bring.measuring").to_string(),
        },
        sized: total.is_some() && !on.is_empty(),
        picked: tf(
            "oneclient.onboarding.import.bring.picked",
            &[&on.len(), &shown.len()],
        ),
        all,
        any_large: !large.is_empty(),
        compact,
        on_all: set_parts(shown.clone(), !all),
        on_large: set_parts(large, false),
    };

    let most = shown
        .iter()
        .filter_map(|p| size_of(*p))
        .max()
        .unwrap_or_default();
    let mut lines: Vec<Element> = Vec::new();
    for part in list_order(&shown) {
        let finding = survey.get(part).cloned();
        let bytes = size_of(part);
        let meta = match &finding {
            _ if part == Part::FarTerrain && bytes.is_some_and(|b| b > LARGE_TERRAIN_BYTES) => {
                t("oneclient.onboarding.import.bring.large").to_string()
            }
            Some(_) if part == Part::Other && some_left => tf(
                "oneclient.onboarding.import.bring.other_some",
                &[
                    &others_on.iter().filter(|on| **on).count(),
                    &others_on.len(),
                ],
            ),
            Some(f) => other_line(f).unwrap_or_else(|| count_line(f, source)),
            None => String::new(),
        };
        let row = PartRow {
            part,
            title: part_label(part, source.launcher),
            meta,
            size: bytes.map(size_or_small),
            share: match bytes {
                Some(b) if most > 0 => b as f32 / most as f32,
                _ => 0.,
            },
            measuring: sizes.is_none(),
            on: source.parts.contains(part),
            mixed: false,
            on_toggle: None,
            choose: None,
            source: source.id.clone(),
            plan: ctx.plan,
        };
        lines.push(if part == Part::Other {
            OtherFiles {
                row,
                items: others_found.clone(),
                on: others_on.clone(),
                source: source.id.clone(),
                plan: ctx.plan,
                scroll: ctx.scroll,
                anchors: ctx.anchors,
            }
            .into_element()
        } else {
            row.into_element()
        });
    }
    let mut anchors = ctx.anchors;
    let list = JumpScroll {
        controller: ctx.scroll,
        content: rect()
            .vertical()
            .width(Size::fill())
            .on_sized(move |e: Event<SizedEventData>| {
                if (anchors.peek().0 - e.area.min_y()).abs() > 0.1 {
                    anchors.write().0 = e.area.min_y();
                }
            })
            .spacing(GRID_GAP)
            .padding(Gaps::new(2., SCROLL_GUTTER, 12., 0.))
            .child(
                rect()
                    .vertical()
                    .width(Size::fill())
                    .padding(Gaps::new_all(6.))
                    .corner_radius(rounded(14.))
                    .background(colors::component_bg())
                    .border(
                        border_all_color(1., colors::component_border())
                            .alignment(BorderAlignment::Inner),
                    )
                    .children(lines),
            )
            .into_element(),
    };
    let side = rect()
        .vertical()
        .width(if compact {
            Size::fill()
        } else {
            Size::px(SUMMARY_WIDTH)
        })
        .padding(Gaps::new(2., SCROLL_GUTTER, 0., 0.))
        .child(summary)
        .maybe_child(warning)
        .maybe_child(disk);

    // What it comes to stays put while the parts scroll
    if compact {
        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .spacing(10.)
            .child(side)
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.))
                    .child(list),
            )
            .into_element()
    } else {
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .child(
                rect()
                    .width(Size::flex(1.))
                    .height(Size::fill())
                    .child(list),
            )
            .child(side)
            .into_element()
    }
}

const MEGABYTE: u64 = 1024 * 1024;
/// What "Leave out large items" leaves out
const LARGE_BYTES: u64 = 1 << 30;
const SUMMARY_WIDTH: f32 = 316.;

/// The parts found, the ones that tend to be largest first. Never sorted by
/// the sizes themselves: those arrive late, and rows would move
fn list_order(shown: &[Part]) -> Vec<Part> {
    const ORDER: [Part; 13] = [
        Part::Worlds,
        Part::Replays,
        Part::Screenshots,
        Part::FarTerrain,
        Part::MapData,
        Part::Mods,
        Part::ResourcePacks,
        Part::Shaders,
        Part::Schematics,
        Part::Servers,
        Part::Settings,
        Part::ModSettings,
        Part::Other,
    ];
    ORDER.into_iter().filter(|p| shown.contains(p)).collect()
}

/// What all of it comes to, and the two things worth doing in one press
#[derive(PartialEq)]
struct Summary {
    /// "37 GB", or what happens when nothing is on
    size: String,
    /// `size` is a size, worth "to copy" next to it
    sized: bool,
    picked: String,
    all: bool,
    any_large: bool,
    compact: bool,
    on_all: EventHandler<()>,
    on_large: EventHandler<()>,
}

impl Component for Summary {
    fn render(&self) -> impl IntoElement {
        // Read once per visit: it hardly moves while the player picks
        let free = use_hook(free_space);
        let (on_all, on_large) = (self.on_all.clone(), self.on_large.clone());
        let quiet = colors::fg_secondary_readable();
        let line = |text: String| {
            label()
                .text(text)
                .font_size(text_size(12.5))
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .width(Size::fill())
                .color(quiet)
        };
        let free = free.map(|b| tf("oneclient.onboarding.import.bring.free", &[&size_text(b)]));
        let size = rect()
            .horizontal()
            .width(Size::fill())
            .cross_align(Alignment::End)
            .spacing(8.)
            .child(
                label()
                    .text(self.size.clone())
                    .font_size(text_size(match (self.sized, self.compact) {
                        (true, false) => 30.,
                        (true, true) => 18.,
                        (false, _) => 14.,
                    }))
                    .font_weight(FontWeight::BOLD)
                    .max_lines(2)
                    .color(colors::fg_primary()),
            )
            .maybe_child(self.sized.then(|| {
                label()
                    .text(t("oneclient.onboarding.import.bring.to_copy"))
                    .font_size(text_size(13.))
                    .max_lines(1)
                    .margin(Gaps::new(0., 0., if self.compact { 2. } else { 6. }, 0.))
                    .color(quiet)
            }));
        let compact = self.compact;
        let button = move |text: &'static str, press: EventHandler<()>| {
            Button::new()
                .secondary()
                .width(if compact { Size::auto() } else { Size::fill() })
                .on_press(move |_| press.call(()))
                .text(text)
        };
        let all = button(
            if self.all {
                t("oneclient.onboarding.import.bring.none")
            } else {
                t("oneclient.onboarding.import.bring.all")
            },
            on_all,
        );
        let large = self.any_large.then(|| {
            button(t("oneclient.onboarding.import.bring.leave_large"), on_large).into_element()
        });
        let card = rect()
            .width(Size::fill())
            .corner_radius(rounded(14.))
            .background(colors::component_bg())
            .border(
                border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner),
            );
        if compact {
            card.horizontal()
                .content(Content::Flex)
                .cross_align(Alignment::Center)
                .spacing(8.)
                .padding(Gaps::new_symmetric(10., 14.))
                .child(
                    rect()
                        .vertical()
                        .width(Size::flex(1.))
                        .child(size)
                        .maybe_child(free.map(line)),
                )
                .child(all)
                .maybe_child(large)
        } else {
            card.vertical()
                .spacing(4.)
                .padding(Gaps::new_all(18.))
                .child(size)
                .child(line(self.picked.clone()))
                .maybe_child(free.map(line))
                .child(
                    rect()
                        .vertical()
                        .width(Size::fill())
                        .spacing(8.)
                        .padding(Gaps::new(12., 0., 0., 0.))
                        .child(all)
                        .maybe_child(large),
                )
        }
    }
}

/// How much room the drive OneClient keeps its instances on has
fn free_space() -> Option<u64> {
    oneclient_common::paths::data_dir()
        .ok()
        .and_then(oneclient_core::settings::data_dir::available_space)
}

/// A yellow line under the total when what is left on would not fit
/// on the drive OneClient keeps its instances on
#[derive(PartialEq)]
struct DiskWarning {
    bytes: u64,
    /// What the other launchers finished before copy onto the same drive
    others: u64,
}

impl Component for DiskWarning {
    fn render(&self) -> impl IntoElement {
        // Read once per visit: enough to catch a drive that is nearly full
        let free = use_hook(free_space);
        let bytes = self.bytes + self.others;
        let short = free.filter(|free| bytes > *free);
        match short {
            Some(free) => warning_line(
                tf(
                    if self.others > 0 {
                        "oneclient.onboarding.import.bring.no_room_together"
                    } else {
                        "oneclient.onboarding.import.bring.no_room"
                    },
                    &[&size_text(bytes), &size_text(free)],
                ),
                UNDER_TOTAL,
            ),
            None => rect().into_element(),
        }
    }
}

/// A warning's distance from the total above it
const UNDER_TOTAL: Gaps = Gaps::new(10., 0., 0., 0.);

pub(super) fn warning_line(text: String, margin: Gaps) -> Element {
    rect()
        .horizontal()
        .margin(margin)
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .spacing(10.)
        .padding(Gaps::new_symmetric(10., 14.))
        .corner_radius(rounded(10.))
        .background(colors::code_warn().with_a(24))
        .border(border_all_color(1., colors::code_warn().with_a(110)))
        .child(
            Icon::new(IconType::AlertTriangle)
                .size(15.)
                .color(colors::code_warn()),
        )
        .child(
            label()
                .text(text)
                .font_size(text_size(12.5))
                .width(Size::flex(1.))
                .color(colors::fg_primary()),
        )
        .into_element()
}

fn placeholder(text: String) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .padding(Gaps::new_symmetric(40., 0.))
        .main_align(Alignment::Center)
        .child(
            label()
                .text(text)
                .font_size(text_size(14.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}

/// One part in the list: ticked or not, what it is, how much there is
#[derive(Clone, PartialEq)]
pub(super) struct PartRow {
    part: Part,
    title: String,
    meta: String,
    size: Option<String>,
    /// Its size next to the largest part's, 0 to 1
    share: f32,
    measuring: bool,
    pub(super) on: bool,
    /// On, but not for everything it holds
    pub(super) mixed: bool,
    /// What pressing it does, when not just the part on or off
    pub(super) on_toggle: Option<EventHandler<()>>,
    /// Opens it to pick from what it holds, and whether it is open
    pub(super) choose: Option<(bool, EventHandler<()>)>,
    source: String,
    plan: State<ImportPlan>,
}

impl Component for PartRow {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let on_toggle = self.on_toggle.clone();
        let mut plan = self.plan;
        let source = self.source.clone();
        let part = self.part;
        let on = self.on;
        let quiet = colors::fg_secondary_readable();
        // A usual player's parts fit the window without scrolling
        let short = Platform::get().current_window().root_size.read().height < 900.;

        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(if short { 38. } else { 42. }))
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_symmetric(0., 10.))
            .corner_radius(rounded(9.))
            .background(if *hovering.read() {
                colors::component_bg_hover()
            } else {
                Color::TRANSPARENT
            })
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::CheckBox)
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |_| {
                if let Some(on_toggle) = &on_toggle {
                    on_toggle.call(());
                    return;
                }
                let mut plan = plan.write();
                if let Some(source) = plan.source_mut(&source) {
                    source.parts.set(part, !on);
                    // Only its own row decides about distant terrain
                    if part == Part::FarTerrain {
                        source.terrain_touched = true;
                    }
                }
            })
            .child(row_box(on, self.mixed))
            .child(Icon::new(part_icon(part)).size(16.).color(if on {
                colors::fg_primary()
            } else {
                quiet
            }))
            .child(
                label()
                    .text(self.title.clone())
                    .font_size(text_size(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .max_lines(1)
                    .color(if on { colors::fg_primary() } else { quiet }),
            )
            .child(
                rect()
                    .horizontal()
                    .width(Size::flex(1.))
                    .cross_align(Alignment::Center)
                    .child(
                        label()
                            .text(self.meta.clone())
                            .font_size(text_size(12.))
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::fill())
                            .color(quiet),
                    ),
            )
            .maybe_child(
                self.choose
                    .clone()
                    .map(|(open, on_press)| ChooseButton { open, on_press }),
            )
            .child(
                rect()
                    .width(Size::px(BAR))
                    .height(Size::px(4.))
                    .corner_radius(rounded(2.))
                    // Without a size there is nothing to compare
                    .maybe(self.share > 0., |track| track.background(colors::page()))
                    .maybe_child((self.share > 0.).then(|| {
                        rect()
                            .width(Size::px((BAR * self.share).max(3.)))
                            .height(Size::fill())
                            .corner_radius(rounded(2.))
                            .background(if on {
                                colors::brand()
                            } else {
                                colors::fg_secondary().with_a(110)
                            })
                    })),
            )
            // One column of sizes down the panel
            .child(
                label()
                    .text(match (&self.size, self.measuring) {
                        (Some(size), _) => size.clone(),
                        (None, true) => {
                            t("oneclient.onboarding.import.bring.measuring_short").to_string()
                        }
                        (None, false) => String::new(),
                    })
                    .font_size(text_size(12.))
                    .max_lines(1)
                    .width(Size::px(84.))
                    .text_align(TextAlign::End)
                    .color(if on { colors::fg_primary() } else { quiet }),
            )
    }
}

/// How wide the largest part's bar is
const BAR: f32 = 96.;

/// The reassurance under the parts, and what a client's main versions
/// leave behind
pub(crate) fn bring_note(source: &SourcePlan) -> String {
    let name = source.launcher.display_name();
    let mut note = tf("oneclient.onboarding.import.bring.note", &[&name]);
    let mains = source.selected().filter(|(_, p)| p.main.is_some()).count();
    if mains > 0 && mains == source.selected_count() {
        note.push(' ');
        note.push_str(&tf("oneclient.onboarding.import.bring.mods_stay", &[&name]));
    }
    note
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use oneclient_core::PartSet;

    use super::*;
    use crate::view::onboarding::import::plan::InstancePick;

    const MB: u64 = 1024 * 1024;

    fn finding(part: Part, count: usize, mb: u64) -> PartFinding {
        PartFinding {
            part,
            count,
            counted: true,
            bytes: Some(mb * MB),
            instances: 1,
            names: Vec::new(),
            largest: Vec::new(),
        }
    }

    #[test]
    fn other_files_name_what_takes_the_room() {
        let mut other = finding(Part::Other, 72, 4000);
        assert_eq!(other_line(&other), None, "not measured yet");
        other.largest = vec![
            ("journeymap".into(), 2000 * MB),
            (".fabric".into(), 900 * MB),
            ("logs".into(), 300 * MB),
            ("crash-reports".into(), 200 * MB),
            ("tiny.txt".into(), 10),
        ];
        let line = other_line(&other).unwrap();
        assert!(line.contains("journeymap, .fabric, logs"), "{line}");
        assert!(!line.contains("crash-reports"), "{line}");

        // What is left out is not part of the size
        let mut plan = source(0, 1);
        let found = survey(vec![other]);
        assert_eq!(copy_bytes(&found, &plan), 4000 * MB);
        plan.left_files.insert("journeymap".into());
        assert_eq!(copy_bytes(&found, &plan), 2000 * MB);
        assert_eq!(other_line(&finding(Part::Worlds, 3, 10)), None);

        // Only names found now count as left out; others are remembered
        plan.sizes = Some(found);
        assert!(plan.leaves_some_other());
        plan.left_files = HashSet::from(["backups".to_string()]);
        assert!(!plan.leaves_some_other());
    }

    fn survey(findings: Vec<PartFinding>) -> ImportSurvey {
        let total = findings.iter().filter_map(|f| f.bytes).sum();
        ImportSurvey {
            findings,
            total_bytes: Some(total),
        }
    }

    /// `mains` picks going into OneClient's versions, `own` as instances
    fn source(mains: usize, own: usize) -> SourcePlan {
        let mut picks = HashMap::new();
        for i in 0..mains + own {
            picks.insert(
                format!("k{i}"),
                InstancePick {
                    selected: true,
                    main: (i < mains).then_some(i as i64 + 1),
                    fits: None,
                    features: false,
                },
            );
        }
        SourcePlan {
            id: "prism|x".into(),
            launcher: ExternalLauncher::Prism,
            picks,
            parts: PartSet::all(),
            left_files: HashSet::new(),
            skip_mods: HashSet::new(),
            terrain_touched: false,
            done: false,
            sizes: None,
            huds: HashSet::new(),
            found: None,
        }
    }

    #[test]
    fn a_hud_is_never_offered_and_still_comes() {
        let both = survey(vec![
            finding(Part::Worlds, 9, 100),
            finding(Part::ClientSettings, 1, 0),
        ]);
        assert_eq!(shown_parts(&both, &source(1, 0)), [Part::Worlds]);
        assert_eq!(carried_parts(&both, &source(1, 0)), [Part::Worlds]);
        assert!(source(1, 0).parts.contains(Part::ClientSettings));

        // All there is: worth the import, unless it has nowhere to go
        let only = survey(vec![finding(Part::ClientSettings, 1, 0)]);
        assert_eq!(carried_parts(&only, &source(1, 0)), [Part::ClientSettings]);
        assert!(carried_parts(&only, &source(0, 1)).is_empty());
    }

    #[test]
    fn a_main_versions_mods_are_never_counted_or_sized() {
        // Every pick: the main-bound one has 400 mods, the new one 12
        let all = survey(vec![
            finding(Part::Worlds, 9, 100),
            finding(Part::Mods, 412, 500),
            finding(Part::Other, 3, 10),
        ]);
        let own = survey(vec![
            finding(Part::Worlds, 2, 40),
            finding(Part::Mods, 12, 50),
        ]);

        let mixed = eligible_survey(&all, Some(&own));
        assert_eq!(mixed.get(Part::Mods).map(|f| f.count), Some(12));
        assert_eq!(mixed.get(Part::Worlds).map(|f| f.count), Some(9));
        assert!(mixed.get(Part::Other).is_none(), "only the main one had it");
        assert_eq!(copy_bytes(&mixed, &source(1, 1)), 150 * MB);
        assert_eq!(mixed.total_bytes, Some(150 * MB));

        // Only main versions: no mods at all
        let mains = eligible_survey(&all, None);
        assert!(mains.get(Part::Mods).is_none());
        assert_eq!(copy_bytes(&mains, &source(2, 0)), 100 * MB);

        // Not measured yet on one side: no total to show
        let mut pending = own.clone();
        pending.total_bytes = None;
        assert_eq!(eligible_survey(&all, Some(&pending)).total_bytes, None);
    }
}
