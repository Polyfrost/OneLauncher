//! "What should come along?": what the picked instances hold, part by
//! part, with one switch for all of it

use freya::prelude::*;
use oneclient_core::{ExternalLauncher, ImportSurvey, Part, PartFinding};

use super::ImportCtx;
use super::card::check_box;
use super::frame::{FadedScroll, SCROLL_GUTTER, keyboard_ring};
use super::plan::{ImportPlan, LARGE_TERRAIN_BYTES, SourcePlan};
use super::source::GRID_GAP;
use super::sources::{count_text, size_text};
use crate::components::{Button, Icon, IconType, TooltipPlacement, use_tooltip_anchor};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;
use crate::view::onboarding::{onboarding_compact, onboarding_dense};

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
        .filter_map(|f| f.bytes)
        .sum()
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

/// The parts found that apply, in screen order
pub(crate) fn shown_parts(survey: &ImportSurvey, source: &SourcePlan) -> Vec<Part> {
    survey
        .parts()
        .filter(|part| applicable(*part, source))
        .collect()
}

/// `(chosen, all)` of the client's HUD layouts
fn count_line(finding: &PartFinding, source: &SourcePlan, layouts: (usize, usize)) -> String {
    let n = finding.count;
    let mains = source.selected().filter(|(_, p)| p.main.is_some()).count();
    let own = source.selected_count() - mains;
    match finding.part {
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
        Part::Servers if !finding.counted => {
            t("oneclient.onboarding.import.bring.server_list").to_string()
        }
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
        Part::ClientSettings if layouts.0 < layouts.1 => tf(
            "oneclient.onboarding.import.bring.layouts.some",
            &[&layouts.0, &layouts.1],
        ),
        Part::ClientSettings => count_text(
            layouts.1.max(1),
            "oneclient.onboarding.import.bring.layouts.one",
            "oneclient.onboarding.import.bring.layouts.other",
        ),
        Part::Other => count_text(
            n,
            "oneclient.onboarding.import.bring.items.one",
            "oneclient.onboarding.import.bring.items.other",
        ),
    }
}

/// Every pick goes into one of OneClient's versions and nothing found that
/// such a version takes is left on: going on would copy nothing at all
pub(crate) fn copies_nothing_now(ctx: &ImportCtx, source: &SourcePlan) -> bool {
    let Some(survey) = ctx.counts.as_ref() else {
        return false;
    };
    if source.selected_count() == 0 || source.selected().any(|(_, p)| p.main.is_none()) {
        return false;
    }
    !shown_parts(survey, source)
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

pub(crate) fn bring_body(
    ctx: &ImportCtx,
    source: &SourcePlan,
    settings_layouts: Vec<String>,
) -> Element {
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
    let layouts_all = settings_layouts.len();
    let layouts_on = source
        .settings_profiles
        .as_ref()
        .map_or(layouts_all, |c| c.len().min(layouts_all));
    let size_of = |part: Part| {
        // The HUD handoff is a few small files; its size says nothing
        sizes
            .and_then(|s| s.get(part))
            .and_then(|f| f.bytes)
            .filter(|_| part != Part::ClientSettings)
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
                // The buttons decide about distant terrain too
                if parts.contains(&Part::FarTerrain) {
                    source.terrain_touched = true;
                }
            }
        })
    };
    let all = on.len() == shown.len();
    let compact = onboarding_compact();
    let warning = copies_nothing_now(ctx, source).then(|| {
        warning_line(tf(
            "oneclient.onboarding.import.bring.nothing_copied",
            &[&source.launcher.display_name()],
        ))
    });

    let disk = total.map(|bytes| DiskWarning { bytes }.into_element());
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

    let layouts = (shown.contains(&Part::ClientSettings)
        && source.parts.contains(Part::ClientSettings)
        && settings_layouts.len() > 1)
        .then(|| {
            LayoutPicker {
                source: source.id.clone(),
                launcher: source.launcher,
                names: settings_layouts.clone(),
                chosen: source.settings_profiles.clone(),
                plan: ctx.plan,
            }
            .into_element()
        });
    let open = *ctx.bring_open.read();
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
            _ if part == Part::ClientSettings => count_text(
                layouts_on.max(1),
                "oneclient.onboarding.import.bring.layouts_short.one",
                "oneclient.onboarding.import.bring.layouts_short.other",
            ),
            Some(f) => count_line(f, source, (layouts_on, layouts_all)),
            None => String::new(),
        };
        lines.push(
            PartRow {
                part,
                title: part_label(part, source.launcher),
                meta,
                size: bytes.map(|b| {
                    if b >= MEGABYTE {
                        size_text(b)
                    } else {
                        t("oneclient.onboarding.import.bring.under_mb").to_string()
                    }
                }),
                share: match bytes {
                    Some(b) if most > 0 => b as f32 / most as f32,
                    _ => 0.,
                },
                measuring: sizes.is_none() && part != Part::ClientSettings,
                on: source.parts.contains(part),
                names: finding.map(|f| f.names).unwrap_or_default(),
                source: source.id.clone(),
                plan: ctx.plan,
                fold: (part == Part::ClientSettings && layouts.is_some()).then_some(ctx.bring_open),
            }
            .into_element(),
        );
        if part == Part::ClientSettings && open {
            lines.extend(layouts.clone());
        }
    }
    let list = FadedScroll {
        content: rect()
            .vertical()
            .width(Size::fill())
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
            .maybe_child(no_hud_slot(source))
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
    const ORDER: [Part; 14] = [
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
        Part::ClientSettings,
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
        let button = move |text: &'static str, enabled: bool, press: EventHandler<()>| {
            Button::new()
                .secondary()
                .width(if compact { Size::auto() } else { Size::fill() })
                .enabled(enabled)
                .on_press(move |_| press.call(()))
                .text(text)
        };
        let all = button(
            if self.all {
                t("oneclient.onboarding.import.bring.none")
            } else {
                t("oneclient.onboarding.import.bring.all")
            },
            true,
            on_all,
        );
        let large = button(
            t("oneclient.onboarding.import.bring.leave_large"),
            self.any_large,
            on_large,
        );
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
                .child(large)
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
                        .child(large),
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
}

impl Component for DiskWarning {
    fn render(&self) -> impl IntoElement {
        // Read once per visit: enough to catch a drive that is nearly full
        let free = use_hook(free_space);
        let short = free.filter(|free| self.bytes > *free);
        match short {
            Some(free) => warning_line(tf(
                "oneclient.onboarding.import.bring.no_room",
                &[&size_text(self.bytes), &size_text(free)],
            )),
            None => rect().into_element(),
        }
    }
}

fn warning_line(text: String) -> Element {
    rect()
        .horizontal()
        .margin(Gaps::new(10., 0., 0., 0.))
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

/// Which of the client's HUD layouts are set up in game: all by default
#[derive(PartialEq)]
struct LayoutPicker {
    source: String,
    launcher: ExternalLauncher,
    names: Vec<String>,
    /// `None` for all of them
    chosen: Option<Vec<String>>,
    plan: State<ImportPlan>,
}

impl Component for LayoutPicker {
    fn render(&self) -> impl IntoElement {
        let chips: Vec<Element> = self
            .names
            .iter()
            .map(|name| {
                let on = self.chosen.as_ref().is_none_or(|c| c.contains(name));
                let mut plan = self.plan;
                let source = self.source.clone();
                let all = self.names.clone();
                let name_owned = name.clone();
                LayoutChip {
                    name: name.clone(),
                    on,
                    on_press: EventHandler::new(move |()| {
                        let mut plan = plan.write();
                        let Some(source) = plan.source_mut(&source) else {
                            return;
                        };
                        let mut chosen = source
                            .settings_profiles
                            .clone()
                            .unwrap_or_else(|| all.clone());
                        if on {
                            // One layout always stays: none at all is the
                            // row's own tick
                            if chosen.len() > 1 {
                                chosen.retain(|n| *n != name_owned);
                            }
                        } else {
                            chosen.push(name_owned.clone());
                        }
                        source.settings_profiles = (chosen.len() < all.len()).then_some(chosen);
                    }),
                }
                .into_element()
            })
            .collect();
        rect()
            .vertical()
            .width(Size::fill())
            .spacing(10.)
            .padding(Gaps::new(4., 10., 10., 68.))
            .child(
                label()
                    .text(tf(
                        "oneclient.onboarding.import.bring.layouts_title",
                        &[&self.launcher.display_name()],
                    ))
                    .font_size(text_size(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .color(colors::fg_secondary_readable()),
            )
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .content(Content::wrap_spacing(8.))
                    .spacing(8.)
                    .children(chips),
            )
    }
}

#[derive(PartialEq)]
struct LayoutChip {
    name: String,
    on: bool,
    on_press: EventHandler<()>,
}

impl Component for LayoutChip {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let on_press = self.on_press.clone();
        rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(8.)
            .padding(Gaps::new_symmetric(6., 10.))
            .corner_radius(rounded(999.))
            .background(if *hovering.read() {
                colors::component_bg_hover()
            } else {
                colors::component_bg()
            })
            .border(
                border_all_color(
                    1.,
                    if self.on {
                        colors::brand()
                    } else {
                        colors::component_border()
                    },
                )
                .alignment(BorderAlignment::Inner),
            )
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::CheckBox)
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |_| on_press.call(()))
            .child(check_box(self.on))
            .child(
                label()
                    .text(self.name.clone())
                    .font_size(text_size(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .max_lines(1)
                    .color(colors::fg_primary()),
            )
    }
}

/// Badlion's HUD has no converter yet: said where its tile would be,
/// never left out silently
fn no_hud_slot(source: &SourcePlan) -> Option<Element> {
    let mains = source.selected().any(|(_, p)| p.main.is_some());
    (source.launcher == ExternalLauncher::Badlion && mains).then(|| {
        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(if onboarding_dense() { 44. } else { 52. }))
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(12.)
            .padding(Gaps::new_symmetric(0., 16.))
            .corner_radius(rounded(12.))
            .border(
                border_all_color(1., colors::component_border()).alignment(BorderAlignment::Inner),
            )
            .child(
                Icon::new(IconType::LayoutTop)
                    .size(16.)
                    .color(colors::fg_secondary()),
            )
            .child(
                label()
                    .text(t("oneclient.onboarding.import.bring.badlion_hud"))
                    .font_size(text_size(12.5))
                    .width(Size::flex(1.))
                    .color(colors::fg_secondary()),
            )
            .into_element()
    })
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
#[derive(PartialEq)]
struct PartRow {
    part: Part,
    title: String,
    meta: String,
    size: Option<String>,
    /// Its size next to the largest part's, 0 to 1
    share: f32,
    measuring: bool,
    on: bool,
    /// What "Other files" holds, for its tooltip
    names: Vec<String>,
    source: String,
    plan: State<ImportPlan>,
    /// Whether what it holds is unfolded under it, when it can be
    fold: Option<State<bool>>,
}

impl Component for PartRow {
    fn render(&self) -> impl IntoElement {
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let tip = (!self.names.is_empty()).then(|| self.names.join(", ").into_boxed_str());
        let tooltip = use_tooltip_anchor(tip, TooltipPlacement::Top);
        let mut plan = self.plan;
        let source = self.source.clone();
        let part = self.part;
        let on = self.on;
        let quiet = colors::fg_secondary_readable();
        // A usual player's parts fit the window without scrolling
        let short = Platform::get().current_window().root_size.read().height < 900.;

        tooltip
            .attach(rect())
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
                let mut plan = plan.write();
                if let Some(source) = plan.source_mut(&source) {
                    source.parts.set(part, !on);
                    // Only its own row decides about distant terrain
                    if part == Part::FarTerrain {
                        source.terrain_touched = true;
                    }
                }
            })
            .child(check_box(on))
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
                    .child(match self.fold {
                        Some(open) => FoldButton {
                            text: self.meta.clone(),
                            open,
                        }
                        .into_element(),
                        None => label()
                            .text(self.meta.clone())
                            .font_size(text_size(12.))
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::fill())
                            .color(quiet)
                            .into_element(),
                    }),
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

/// "7 layouts" on a row that unfolds, without ticking the row
#[derive(PartialEq)]
struct FoldButton {
    text: String,
    open: State<bool>,
}

impl Component for FoldButton {
    fn render(&self) -> impl IntoElement {
        let mut open = self.open;
        let mut hovering = use_state(|| false);
        let a11y_id = use_a11y();
        let focus = use_focus(a11y_id);
        let color = if *hovering.read() {
            colors::fg_primary()
        } else {
            colors::fg_secondary_readable()
        };
        rect()
            .horizontal()
            .cross_align(Alignment::Center)
            .spacing(4.)
            .padding(Gaps::new_symmetric(4., 8.))
            .corner_radius(rounded(6.))
            .border(keyboard_ring(focus()))
            .a11y_id(a11y_id)
            .a11y_focusable(true)
            .a11y_role(AccessibilityRole::Button)
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovering.set(true))
            .on_pointer_leave(move |_| hovering.set(false))
            .on_press(move |e: Event<PressEventData>| {
                e.stop_propagation();
                open.toggle();
            })
            .child(
                label()
                    .text(self.text.clone())
                    .font_size(text_size(12.))
                    .max_lines(1)
                    .color(color),
            )
            .child(
                Icon::new(if *open.read() {
                    IconType::ChevronDown
                } else {
                    IconType::ChevronRight
                })
                .size(13.)
                .color(color),
            )
    }
}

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
    use std::collections::HashMap;

    use oneclient_core::PartSet;

    use super::*;
    use crate::view::onboarding::import::plan::{InstancePick, Stage};

    const MB: u64 = 1024 * 1024;

    fn finding(part: Part, count: usize, mb: u64) -> PartFinding {
        PartFinding {
            part,
            count,
            counted: true,
            bytes: Some(mb * MB),
            instances: 1,
            names: Vec::new(),
        }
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
                    features: false,
                },
            );
        }
        SourcePlan {
            id: "prism|x".into(),
            launcher: ExternalLauncher::Prism,
            picks,
            parts: PartSet::all(),
            terrain_touched: false,
            settings_profiles: None,
            done: false,
            picked_on: Stage::Source,
            found: None,
        }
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
