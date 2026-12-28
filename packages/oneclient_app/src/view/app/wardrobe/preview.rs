use std::path::PathBuf;

use freya::prelude::*;
use oneclient_polyplus::api::{self, SkinModel};
use oneclient_polyplus::colors::{AURA_SLOT, SavedColors};
use uuid::Uuid;

use super::page::{
    BACK_VIEW_TYPES, Selection, Shared, WardrobeData, add_to_cart, cart_key, cart_name,
    collection_label, is_new, perform, perform_then, pet_thumbnail, pick_key, shop_thumbnail,
    toggle_owned, type_label, variant_label, variant_options,
};
use super::parts::{BACK_YAW, CapeSource, CoverThumb, FRONT_YAW, LookThumb, money, price_label};
use crate::components::{
    Button, ColorPicker, ColorSlot, Icon, IconType, ScrollArea, Segment, SegmentedControl,
    TextInput, dropped_skin,
};
use crate::hooks::wardrobe::{
    ColorEdit, CosmeticBundleKeys, WardrobeAction, use_cosmetic_bundle, use_transactions,
};
use crate::hooks::{query_error, query_is_loading, settled_or_loading};
use crate::i18n::{t, tf};
use crate::theme::{colors, rounded, text_size};
use crate::ui::border_all_color;

fn panel_box() -> Rect {
    rect()
        .corner_radius(rounded(12.))
        .background(colors::page_elevated())
        .border(border_all_color(1., colors::component_border()))
        .overflow(Overflow::Clip)
}

fn wardrobe_panel() -> Rect {
    rect()
        .corner_radius(rounded(16.))
        .background(colors::page_elevated())
        .border(border_all_color(1., colors::component_border()))
}

fn centered(text: &str) -> Element {
    rect()
        .width(Size::fill())
        .height(Size::fill())
        .main_align(Alignment::Center)
        .padding(Gaps::new_all(18.))
        .child(
            label()
                .text(text.to_string())
                .width(Size::fill())
                .text_align(TextAlign::Center)
                .font_size(text_size(12.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}

fn centered_block(text: &str) -> Element {
    rect()
        .width(Size::fill())
        .height(Size::px(360.))
        .main_align(Alignment::Center)
        .child(
            label()
                .text(text.to_string())
                .width(Size::fill())
                .text_align(TextAlign::Center)
                .font_size(text_size(12.))
                .color(colors::fg_secondary()),
        )
        .into_element()
}

fn status_text(status: &Option<String>) -> Option<Element> {
    status.as_ref().map(|text| {
        label()
            .text(text.clone())
            .width(Size::fill())
            .font_size(text_size(12.))
            .color(colors::fg_secondary())
            .into_element()
    })
}

fn chip_rows(chips: Vec<Element>) -> Element {
    let mut rows = rect().vertical().width(Size::fill()).spacing(6.);
    for chunk in chips.chunks(3) {
        rows = rows.child(
            rect()
                .horizontal()
                .width(Size::fill())
                .spacing(6.)
                .children(chunk.iter().cloned()),
        );
    }
    rows.into_element()
}

#[derive(PartialEq)]
pub(super) struct RightColumn {
    pub data: WardrobeData,
    pub shared: Shared,
}

impl Component for RightColumn {
    fn render(&self) -> impl IntoElement {
        let shared = self.shared;
        let mut adding_skin = shared.adding_skin;
        let mut show_cart = shared.show_cart;
        let picked = shared.selection.read().clone();
        let data = &self.data;
        let store_enabled = data.plus_available();

        let panel = if *show_cart.read() && store_enabled {
            CartPane {
                data: data.clone(),
                shared,
                on_close: EventHandler::new(move |()| show_cart.set(false)),
            }
            .into_element()
        } else if *adding_skin.read() && store_enabled {
            AddSkinPanel {
                account: data.account,
                busy: data.busy,
                shared,
                on_close: EventHandler::new(move |()| {
                    if let Some(mut open) = adding_skin.try_write() {
                        *open = false;
                    }
                }),
            }
            .into_element()
        } else if let Some(Selection::Shop(id)) = picked
            && data.store_item(id).is_some()
        {
            StoreDetailPanel {
                data: data.clone(),
                item: id,
                shared,
            }
            .into_element()
        } else if let Some(Selection::Bundle(id)) = picked
            && data.bundle(id).is_some()
        {
            BundleDetailPanel {
                data: data.clone(),
                bundle: id,
                shared,
            }
            .into_element()
        } else {
            PreviewPanel {
                data: data.clone(),
                shared,
            }
            .into_element()
        };

        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .spacing(12.)
            .maybe_child(
                (store_enabled && data.outfits_error.is_none()).then(|| OutfitSwitcher {
                    data: data.clone(),
                    shared,
                }),
            )
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .child(panel),
            )
    }
}

#[derive(PartialEq)]
struct OutfitSwitcher {
    data: WardrobeData,
    shared: Shared,
}

impl Component for OutfitSwitcher {
    fn render(&self) -> impl IntoElement {
        let data = &self.data;
        let shared = self.shared;
        let outfits = data.outfits_in_order();
        let active_id = data.outfits.as_ref().and_then(|list| list.active_outfit_id);
        let active = outfits.iter().find(|outfit| Some(outfit.id) == active_id);
        let loaded = data.outfits.is_some();
        let can_cycle =
            !data.busy && loaded && !outfits.is_empty() && (active.is_none() || outfits.len() > 1);
        let text = match active {
            Some(outfit) => outfit.name.clone(),
            None if !loaded => t("oneclient.wardrobe.preview.outfits_loading").into(),
            None if outfits.is_empty() => t("oneclient.wardrobe.preview.no_outfits").into(),
            None => t("oneclient.wardrobe.preview.no_outfit_selected").into(),
        };
        let account = data.account;

        let step = |direction: isize| {
            let index = outfits
                .iter()
                .position(|outfit| Some(outfit.id) == active_id);
            let next = match index {
                None if direction > 0 => outfits.first(),
                None => outfits.last(),
                Some(index) => {
                    let len = outfits.len() as isize;
                    outfits.get((index as isize + direction).rem_euclid(len) as usize)
                }
            };
            match next {
                Some(outfit) => shared.run(WardrobeAction::ApplyOutfit {
                    account,
                    id: outfit.id,
                    name: outfit.name.clone(),
                }),
                None => EventHandler::new(|()| {}),
            }
        };

        let previous = step(-1);
        let next = step(1);
        let create = shared.run(WardrobeAction::CreateOutfit { account });

        rect()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(32.))
            .content(Content::Flex)
            .cross_align(Alignment::Center)
            .spacing(8.)
            .child(
                Button::new()
                    .secondary()
                    .icon()
                    .tooltip(t("oneclient.wardrobe.preview.previous_outfit"))
                    .enabled(can_cycle)
                    .on_press(move |_| previous.call(()))
                    .child(Icon::new(IconType::ArrowLeft).size(14.)),
            )
            .child(
                rect()
                    .width(Size::flex(1.0))
                    .height(Size::fill())
                    .center()
                    .padding(Gaps::new_symmetric(0., 10.))
                    .corner_radius(rounded(8.))
                    .background(colors::component_bg())
                    .border(border_all_color(1., colors::component_border()))
                    .child(
                        label()
                            .text(text)
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .font_size(text_size(12.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(if active.is_some() {
                                colors::fg_primary()
                            } else {
                                colors::fg_secondary()
                            }),
                    ),
            )
            .child(
                Button::new()
                    .secondary()
                    .icon()
                    .tooltip(t("oneclient.wardrobe.preview.next_outfit"))
                    .enabled(can_cycle)
                    .on_press(move |_| next.call(()))
                    .child(Icon::new(IconType::ArrowRight).size(14.)),
            )
            .child(
                Button::new()
                    .secondary()
                    .icon()
                    .tooltip(t("oneclient.wardrobe.preview.new_outfit"))
                    .enabled(!data.busy && loaded)
                    .on_press(move |_| create.call(()))
                    .child(Icon::new(IconType::Plus).size(14.)),
            )
    }
}

#[derive(PartialEq)]
struct PreviewPanel {
    data: WardrobeData,
    shared: Shared,
}

impl Component for PreviewPanel {
    fn render(&self) -> impl IntoElement {
        let data = &self.data;
        let shared = self.shared;
        let picked = shared.selection.read().clone();
        let status = shared.status.read().clone();

        let owned = match &picked {
            Some(Selection::Owned(id)) => data.group(*id),
            _ => None,
        };
        let heading: Option<(String, String)> = match &picked {
            Some(Selection::MojangCape(id)) => data.mojang_cape(id).map(|cape| {
                (
                    cape.alias.clone(),
                    t("oneclient.wardrobe.minecraft_cape").to_string(),
                )
            }),
            Some(Selection::Outfit(id)) => data.outfit(*id).map(|outfit| {
                (
                    outfit.name.clone(),
                    t("oneclient.wardrobe.preview.outfit").to_string(),
                )
            }),
            Some(Selection::Skin(id)) => data.skin(*id).map(|skin| {
                (
                    skin.name.clone(),
                    if skin.model == SkinModel::Slim {
                        t("oneclient.wardrobe.preview.slim_skin").to_string()
                    } else {
                        t("oneclient.wardrobe.preview.classic_skin").to_string()
                    },
                )
            }),
            Some(Selection::Owned(_)) => {
                owned.map(|group| (group.name.clone(), collection_label(group.kind)))
            }
            Some(Selection::Emote(id)) => {
                data.emotes()
                    .iter()
                    .find(|emote| emote.id == *id)
                    .map(|emote| {
                        (
                            emote.name.clone(),
                            collection_label(api::CosmeticType::Emote),
                        )
                    })
            }
            _ => None,
        };

        let show_back = faces_back(picked.as_ref(), owned.map(|group| group.kind));

        let variants = owned
            .map(|group| (group, variant_options(group)))
            .filter(|(_, options)| options.len() > 1)
            .map(|(group, options)| {
                let current = pick_key(group, &data.pick(group));
                let chips: Vec<Element> = options
                    .into_iter()
                    .map(|(text, pick)| {
                        let group_key = group.key();
                        let mut picks = shared.variant_picks;
                        let mut trying_on = shared.trying_on;
                        VariantChip {
                            selected: !pick.is_empty() && pick_key(group, &pick) == current,
                            text,
                            // Picking only previews; the Equip button below applies it
                            on_press: EventHandler::new(move |()| {
                                picks.write().insert(group_key, pick.clone());
                                trying_on.set(true);
                            }),
                        }
                        .into_element()
                    })
                    .collect();
                let equip = toggle_owned(data, group);
                let worn = data.pick_worn(group);
                let mut status = shared.status;
                let mut trying_on = shared.trying_on;
                rect()
                    .vertical()
                    .width(Size::fill())
                    .padding(Gaps::new_all(10.))
                    .spacing(8.)
                    .corner_radius(rounded(12.))
                    .background(colors::component_bg())
                    .border(border_all_color(1., colors::component_border()))
                    .child(
                        label()
                            .text(t("oneclient.wardrobe.preview.variants"))
                            .font_size(text_size(12.))
                            .color(colors::fg_secondary()),
                    )
                    .child(chip_rows(chips))
                    .child(
                        Button::new()
                            .primary()
                            .width(Size::fill())
                            .enabled(!data.busy)
                            .on_press(move |_| match &equip {
                                Ok(keys) => {
                                    trying_on.set(false);
                                    perform(shared.action, shared.status, keys.clone());
                                }
                                Err(message) => status.set(Some(message.clone())),
                            })
                            .child(
                                Icon::new(if worn {
                                    IconType::XClose
                                } else {
                                    IconType::Plus
                                })
                                .size(14.),
                            )
                            .text(if worn {
                                t("oneclient.wardrobe.action.unequip")
                            } else {
                                t("oneclient.wardrobe.action.equip")
                            }),
                    )
                    .into_element()
            });

        let particles = owned
            .filter(|group| group.kind == api::CosmeticType::Aura)
            .map(|_| {
                let current = data.particle_color();
                let account = data.account;
                let set = move |color: Option<i32>| {
                    if color != current {
                        perform(
                            shared.action,
                            shared.status,
                            WardrobeAction::ParticleColor { account, color },
                        );
                    }
                };
                let alpha = current.map_or(0xFF, |color| (color as u32) >> 24);
                let shown = current.map_or(Color::WHITE, |color| {
                    Color::from_rgb((color >> 16) as u8, (color >> 8) as u8, color as u8)
                });
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .content(Content::Flex)
                    .padding(Gaps::new_all(10.))
                    .spacing(8.)
                    .cross_align(Alignment::Center)
                    .corner_radius(rounded(12.))
                    .background(colors::component_bg())
                    .border(border_all_color(1., colors::component_border()))
                    .child(
                        label()
                            .text(t("oneclient.wardrobe.preview.particle_color"))
                            .width(Size::flex(1.))
                            .font_size(text_size(12.))
                            .color(colors::fg_secondary()),
                    )
                    .maybe_child(current.is_some().then(|| {
                        Button::new()
                            .ghost()
                            .small()
                            .enabled(!data.busy)
                            .on_press(move |_| set(None))
                            .text(t("oneclient.common.reset"))
                    }))
                    .child(
                        ColorPicker::new(shown, |_| {}).on_close(move |picked: Color| {
                            let rgb = (u32::from(picked.r()) << 16)
                                | (u32::from(picked.g()) << 8)
                                | u32::from(picked.b());
                            set(Some((alpha << 24 | rgb) as i32));
                        }),
                    )
                    .into_element()
            });
        let colors = owned.map(|group| {
            let cosmetics = data
                .resolved_pick(group)
                .into_iter()
                .filter_map(|(_, id)| Some((id, CosmeticBundleKeys::of(data.variant(id)?.1)?)))
                .collect();
            ColorEditor {
                account: data.account,
                name: group.name.clone(),
                aura: group.kind == api::CosmeticType::Aura,
                cosmetics,
                saved: data.colors.clone(),
                error: data.colors_error.clone(),
                busy: data.busy,
                shared,
            }
            .into_element()
        });
        let footer: Vec<Element> = variants
            .into_iter()
            .chain(particles)
            .chain(colors)
            .collect();

        let mut overlay = rect()
            .position(Position::new_absolute().top(0.).left(0.))
            .layer(Layer::Relative(1))
            .vertical()
            .width(Size::fill())
            .padding(Gaps::new_all(18.))
            .spacing(8.)
            .interactive(false);
        if let Some((title, subtitle)) = heading {
            overlay = overlay.child(
                rect()
                    .vertical()
                    .child(
                        label()
                            .text(title)
                            .max_lines(1)
                            .font_size(text_size(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        label()
                            .text(subtitle)
                            .max_lines(1)
                            .font_size(text_size(12.))
                            .color(colors::fg_secondary()),
                    ),
            );
        }
        overlay = overlay.maybe_child(status_text(&status));

        let trying_on = *shared.trying_on.read();
        let (skin, cape) = match &picked {
            Some(Selection::Skin(id)) => (
                data.skin(*id)
                    .map(|skin| (skin.url.clone(), skin.model == SkinModel::Slim)),
                data.current_cape(),
            ),
            Some(Selection::Outfit(id)) => match data.outfit(*id) {
                Some(outfit) => data.outfit_look(outfit),
                None => (None, data.current_cape()),
            },
            Some(Selection::MojangCape(id)) if trying_on => (
                None,
                data.mojang_cape(id)
                    .map(|cape| CapeSource::Mojang(cape.url.clone())),
            ),
            Some(Selection::Owned(_))
                if trying_on
                    && owned.is_some_and(|group| group.kind == api::CosmeticType::Cape) =>
            {
                (
                    None,
                    owned
                        .and_then(|group| data.selected_variant(group))
                        .and_then(|variant| data.bundle_keys(variant))
                        .map(CapeSource::Plus),
                )
            }
            _ => (None, data.current_cape()),
        };

        let outfit = match &picked {
            Some(Selection::Outfit(id)) => data.outfit(*id),
            _ => None,
        };
        let equipped = outfit.map_or_else(|| data.equipped(), |outfit| outfit.equipped.clone());
        let particle_color =
            outfit.map_or_else(|| data.particle_color(), |outfit| outfit.particle_color);
        let tried = owned.filter(|_| trying_on);
        let mut equipped = equipped;
        let try_on: Vec<_> = tried.map_or_else(Vec::new, |group| {
            // Hide the group's other slots so switching hands doesn't show both
            equipped.retain(|_, id| group.variants.iter().all(|variant| variant.id != *id));
            data.pick_bundles(group)
        });
        let cosmetics = data.look_cosmetics(&equipped, try_on);
        let emote = match &picked {
            Some(Selection::Emote(id)) => data
                .emotes()
                .iter()
                .find(|emote| emote.id == *id)
                .and_then(|emote| emote.url.clone()),
            _ => None,
        };

        panel_box()
            .width(Size::fill())
            .height(Size::fill())
            .vertical()
            .content(Content::Flex)
            .main_align(Alignment::Center)
            .cross_align(Alignment::Center)
            .child(
                rect()
                    .width(Size::fill())
                    // Beside a footer the model shrinks, clear of it and of the heading
                    .padding(Gaps::new(
                        if footer.is_empty() { 0. } else { 64. },
                        0.,
                        0.,
                        0.,
                    ))
                    .height(if footer.is_empty() {
                        Size::percent(80.)
                    } else {
                        Size::flex(1.)
                    })
                    .child(
                        match owned.filter(|group| group.kind == api::CosmeticType::Pet) {
                            Some(pet) => pet_thumbnail(data, data.pick_bundles(pet), true),
                            None => LookThumb {
                                editor: None,
                                solo: false,
                                uuid: data.uuid.clone(),
                                skin,
                                cape,
                                cosmetics,
                                emote,
                                particle_color,
                                yaw: if show_back { BACK_YAW } else { FRONT_YAW },
                                zoom: 1.0,
                                interactive: true,
                            }
                            .into_element(),
                        },
                    ),
            )
            .child(overlay)
            .maybe_child((!footer.is_empty()).then(|| {
                rect()
                    .vertical()
                    .width(Size::fill())
                    .padding(Gaps::new_all(12.))
                    .spacing(8.)
                    .children(footer)
            }))
    }
}

const COLOR_ROWS: f32 = 3.;
const COLOR_ROW_HEIGHT: f32 = 44.;

/// Pickers for the palette slots the picked cosmetics let players recolor
#[derive(PartialEq)]
struct ColorEditor {
    account: Uuid,
    name: String,
    aura: bool,
    cosmetics: Vec<(i32, CosmeticBundleKeys)>,
    saved: Option<SavedColors>,
    error: Option<String>,
    busy: bool,
    shared: Shared,
}

impl Component for ColorEditor {
    fn render(&self) -> impl IntoElement {
        // A pick is one cosmetic, or one for each hand
        let keys = |index: usize| self.cosmetics.get(index).map(|(_, keys)| keys.clone());
        let bundles = [use_cosmetic_bundle(keys(0)), use_cosmetic_bundle(keys(1))];
        let cosmetics: Vec<(i32, Vec<ColorSlot>)> = self
            .cosmetics
            .iter()
            .zip(&bundles)
            .filter_map(|((id, _), query)| {
                let mut slots = settled_or_loading(query)?.engine?.color_slots();
                // The particle color picker covers it
                slots.retain(|slot| !self.aura || slot.id != AURA_SLOT);
                Some((*id, slots))
            })
            .filter(|(_, slots)| !slots.is_empty())
            .collect();
        let Some((first, _)) = cosmetics.first() else {
            return rect().into_element();
        };

        let panel = rect()
            .vertical()
            .width(Size::fill())
            .padding(Gaps::new_all(10.))
            .spacing(8.)
            .corner_radius(rounded(12.))
            .background(colors::component_bg())
            .border(border_all_color(1., colors::component_border()));
        let note = |text: String| {
            label()
                .text(text)
                .font_size(text_size(12.))
                .color(colors::fg_secondary())
        };
        let Some(saved) = &self.saved else {
            let text = self.error.clone();
            return panel
                .child(note(text.unwrap_or_else(|| {
                    t("oneclient.wardrobe.colors.loading").into()
                })))
                .into_element();
        };

        let targets: Vec<(i32, Vec<String>)> = cosmetics
            .iter()
            .map(|(id, slots)| (*id, slots.iter().map(|slot| slot.id.clone()).collect()))
            .collect();
        let has_saved = targets.iter().any(|(id, slots)| {
            let palette = saved.palettes.get(id);
            palette.is_some_and(|palette| palette.keys().any(|slot| slots.contains(slot)))
        });
        let active = saved.active.contains(first);
        let apply = {
            let (account, aura, name) = (self.account, self.aura, self.name.clone());
            let shared = self.shared;
            EventHandler::new(move |edit: ColorEdit| {
                let action = WardrobeAction::CosmeticColors {
                    account,
                    cosmetics: targets.clone(),
                    aura,
                    edit,
                    name: name.clone(),
                };
                perform(shared.action, shared.status, action);
            })
        };

        let mut rows: Vec<(i32, &ColorSlot)> = Vec::new();
        for (id, slots) in &cosmetics {
            for slot in slots {
                if rows.iter().all(|(_, other)| other.id != slot.id) {
                    rows.push((*id, slot));
                }
            }
        }
        let height = (rows.len() as f32).min(COLOR_ROWS) * COLOR_ROW_HEIGHT;
        // Room for the scrollbar
        let gutter = if rows.len() as f32 > COLOR_ROWS {
            14.
        } else {
            0.
        };
        let rows = rows.into_iter().map(|(id, slot)| {
            let custom = saved.worn(id).get(&slot.id).map(|rgb| *rgb as u32);
            let rgb = custom.unwrap_or(slot.rgb);
            let shown = Color::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
            let (apply, slot_id, busy) = (apply.clone(), slot.id.clone(), self.busy);
            rect()
                .key((id, slot.id.clone()))
                .horizontal()
                .width(Size::fill())
                .height(Size::px(COLOR_ROW_HEIGHT))
                .content(Content::Flex)
                .cross_align(Alignment::Center)
                .spacing(8.)
                .child(
                    note(slot.name.clone())
                        .width(Size::flex(1.))
                        .max_lines(1)
                        .text_overflow(TextOverflow::Ellipsis),
                )
                .child(
                    ColorPicker::new(shown, |_| {}).on_close(move |picked: Color| {
                        let picked = (u32::from(picked.r()) << 16)
                            | (u32::from(picked.g()) << 8)
                            | u32::from(picked.b());
                        if picked != rgb && !busy {
                            apply.call(ColorEdit::Slot(slot_id.clone(), picked as i32));
                        }
                    }),
                )
                .into_element()
        });

        let (toggle, reset) = (apply.clone(), apply.clone());
        panel
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .content(Content::Flex)
                    .cross_align(Alignment::Center)
                    .spacing(8.)
                    .child(note(t("oneclient.wardrobe.colors.title").into()).width(Size::flex(1.)))
                    // Hiding an aura's palette would hide its particle color too
                    .maybe_child((has_saved && !self.aura).then(|| {
                        Button::new()
                            .ghost()
                            .small()
                            .enabled(!self.busy)
                            .on_press(move |_| toggle.call(ColorEdit::Active(!active)))
                            .text(if active {
                                t("oneclient.wardrobe.colors.use_original")
                            } else {
                                t("oneclient.wardrobe.colors.use_custom")
                            })
                    }))
                    .maybe_child(has_saved.then(|| {
                        Button::new()
                            .ghost()
                            .small()
                            .enabled(!self.busy)
                            .on_press(move |_| reset.call(ColorEdit::Reset))
                            .text(t("oneclient.common.reset"))
                    })),
            )
            .child(
                ScrollArea::new()
                    .width(Size::fill())
                    .height(Size::px(height))
                    .child(
                        rect()
                            .vertical()
                            .width(Size::fill())
                            .padding(Gaps::new(0., gutter, 0., 0.))
                            .children(rows),
                    ),
            )
            .into_element()
    }
}

#[derive(PartialEq)]
struct VariantChip {
    text: String,
    selected: bool,
    on_press: EventHandler<()>,
}

impl Component for VariantChip {
    fn render(&self) -> impl IntoElement {
        let mut hovered = use_state(|| false);
        let on_press = self.on_press.clone();

        rect()
            .height(Size::px(28.))
            .padding(Gaps::new_symmetric(0., 10.))
            .main_align(Alignment::Center)
            .corner_radius(rounded(6.))
            .background(if self.selected {
                colors::brand()
            } else {
                colors::component_bg()
            })
            .border(border_all_color(
                1.,
                if *hovered.read() && !self.selected {
                    colors::component_border_hover()
                } else {
                    colors::component_border()
                },
            ))
            .cursor(CursorIcon::Pointer)
            .on_pointer_enter(move |_| hovered.set(true))
            .on_pointer_leave(move |_| hovered.set(false))
            .on_press(move |_| on_press.call(()))
            .child(
                label()
                    .text(self.text.clone())
                    .max_lines(1)
                    .font_size(text_size(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .color(if self.selected {
                        colors::on_brand()
                    } else {
                        colors::fg_secondary()
                    }),
            )
    }
}

#[derive(PartialEq)]
struct CartPane {
    data: WardrobeData,
    shared: Shared,
    on_close: EventHandler<()>,
}

impl Component for CartPane {
    fn render(&self) -> impl IntoElement {
        let shared = self.shared;
        let mut cart = shared.cart;
        let items = cart.read().clone();
        let close = self.on_close.clone();
        let account = self.data.account;
        let status = shared.status.read().clone();

        let body = if items.is_empty() {
            centered(t("oneclient.wardrobe.cart.empty"))
        } else {
            let priced = items
                .iter()
                .all(|item| item.final_price.or(item.base_price).is_some());
            let subtotal: f32 = items.iter().map(|item| item.base_price.unwrap_or(0.)).sum();
            let total: f32 = items
                .iter()
                .map(|item| item.final_price.or(item.base_price).unwrap_or(0.))
                .sum();
            let discount = if priced {
                (subtotal - total).max(0.)
            } else {
                0.
            };
            let products: Vec<String> = items.iter().map(|item| item.product_id.clone()).collect();
            let count = items.len();
            let busy = self.data.busy;
            let checkout = shared.run(WardrobeAction::Checkout { account, products });

            let rows: Vec<Element> = items
                .into_iter()
                .map(|item| {
                    let key = item.key.clone();
                    CartRow {
                        item,
                        on_remove: EventHandler::new(move |()| {
                            cart.write().retain(|entry| entry.key != key);
                        }),
                    }
                    .into_element()
                })
                .collect();

            rect()
                .vertical()
                .width(Size::fill())
                .height(Size::fill())
                .content(Content::Flex)
                .spacing(11.)
                .child(
                    ScrollArea::new()
                        .width(Size::fill())
                        .height(Size::flex(1.0))
                        .spacing(11.)
                        .children(rows),
                )
                .child(totals_row(
                    t("oneclient.wardrobe.cart.subtotal"),
                    if priced {
                        money(subtotal)
                    } else {
                        "—".into()
                    },
                    colors::fg_primary(),
                    false,
                ))
                .maybe_child((discount > 0.).then(|| {
                    totals_row(
                        t("oneclient.wardrobe.cart.discounts"),
                        format!("-{}", money(discount)),
                        colors::success(),
                        false,
                    )
                }))
                .child(totals_row(
                    t("oneclient.wardrobe.cart.total"),
                    if !priced {
                        "—".into()
                    } else if total <= 0. {
                        t("oneclient.wardrobe.price.free").into()
                    } else {
                        money(total)
                    },
                    colors::fg_primary(),
                    true,
                ))
                .maybe_child(status_text(&status))
                .child(
                    Button::new()
                        .primary()
                        .width(Size::fill())
                        .enabled(!busy)
                        .on_press(move |_| checkout.call(()))
                        .child(Icon::new(IconType::LinkExternal01).size(14.))
                        .text(if count == 1 {
                            tf("oneclient.wardrobe.cart.checkout.one", &[&count])
                        } else {
                            tf("oneclient.wardrobe.cart.checkout.other", &[&count])
                        }),
                )
                .into_element()
        };

        wardrobe_panel()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .padding(Gaps::new_all(16.))
            .spacing(12.)
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .content(Content::Flex)
                    .cross_align(Alignment::Center)
                    .child(
                        label()
                            .text(t("oneclient.wardrobe.cart.title"))
                            .width(Size::flex(1.0))
                            .font_size(text_size(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        Button::new()
                            .secondary()
                            .icon()
                            .tooltip(t("oneclient.common.close"))
                            .on_press(move |_| close.call(()))
                            .child(Icon::new(IconType::XClose).size(14.)),
                    ),
            )
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .child(body),
            )
    }
}

fn totals_row(text: &str, value: String, color: Color, large: bool) -> Element {
    rect()
        .horizontal()
        .width(Size::fill())
        .content(Content::Flex)
        .cross_align(Alignment::Center)
        .child(
            label()
                .text(text.to_string())
                .width(Size::flex(1.0))
                .font_size(text_size(if large { 18. } else { 12. }))
                .color(colors::fg_primary()),
        )
        .child(
            label()
                .text(value)
                .font_size(text_size(if large { 22. } else { 12. }))
                .font_weight(if large {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .color(color),
        )
        .into_element()
}

#[derive(PartialEq)]
struct CartRow {
    item: super::page::CartEntry,
    on_remove: EventHandler<()>,
}

impl Component for CartRow {
    fn render(&self) -> impl IntoElement {
        let item = &self.item;
        let remove = self.on_remove.clone();

        panel_box()
            .horizontal()
            .width(Size::fill())
            .height(Size::px(81.))
            .content(Content::Flex)
            .padding(Gaps::new_symmetric(11., 13.))
            .cross_align(Alignment::Center)
            .spacing(13.)
            .child(
                rect()
                    .width(Size::px(58.))
                    .height(Size::px(58.))
                    .corner_radius(rounded(5.))
                    .background(colors::page())
                    .overflow(Overflow::Clip)
                    .child(CoverThumb {
                        url: item.cover_asset_id.map(api::asset_url),
                    }),
            )
            .child(
                rect()
                    .vertical()
                    .width(Size::flex(1.0))
                    .spacing(2.)
                    .child(
                        label()
                            .text(item.name.clone())
                            .max_lines(1)
                            .text_overflow(TextOverflow::Ellipsis)
                            .width(Size::fill())
                            .font_size(text_size(14.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(colors::fg_primary()),
                    )
                    .maybe_child(
                        item.description
                            .clone()
                            .filter(|text| !text.trim().is_empty())
                            .map(|text| {
                                label()
                                    .text(text)
                                    .max_lines(2)
                                    .text_overflow(TextOverflow::Ellipsis)
                                    .width(Size::fill())
                                    .font_size(text_size(12.))
                                    .color(colors::fg_secondary())
                            }),
                    ),
            )
            .child(
                rect()
                    .vertical()
                    .cross_align(Alignment::End)
                    .spacing(2.)
                    .child(price_label(
                        item.base_price,
                        item.final_price,
                        item.discounted(),
                    ))
                    .maybe_child(item.discounted().then(|| {
                        label()
                            .text(tf(
                                "oneclient.wardrobe.badge.save",
                                &[&item.discount_percent.unwrap_or(0)],
                            ))
                            .font_size(text_size(12.))
                            .color(colors::success())
                    }))
                    .child(
                        Button::new()
                            .ghost()
                            .icon()
                            .tooltip(t("oneclient.common.remove"))
                            .on_press(move |_| remove.call(()))
                            .child(Icon::new(IconType::Trash01).size(14.)),
                    ),
            )
    }
}

#[derive(PartialEq)]
struct StoreDetailPanel {
    data: WardrobeData,
    item: i32,
    shared: Shared,
}

impl Component for StoreDetailPanel {
    fn render(&self) -> impl IntoElement {
        let data = &self.data;
        let shared = self.shared;
        let status = shared.status.read().clone();
        let Some(item) = data.store_item(self.item).cloned() else {
            return panel_box()
                .width(Size::fill())
                .height(Size::fill())
                .child(centered(t("oneclient.wardrobe.preview.select_prompt")))
                .into_element();
        };
        let variant = data.shop_variant(&item);
        let owned = data.owned_ids().contains(&variant.id);
        let in_cart = data.cart_keys.contains(&cart_key(variant.id));
        let variants = item.ui_variants();
        let mut picks = shared.store_picks;

        let badge = if owned {
            Some((t("oneclient.wardrobe.badge.owned"), colors::success()))
        } else if is_new(&item.created_at) {
            Some((t("oneclient.wardrobe.badge.new"), colors::brand()))
        } else {
            None
        };

        let variant_rows = (variants.len() > 1).then(|| {
            let item_id = item.id;
            let chips: Vec<Element> = variants
                .iter()
                .map(|option| {
                    let option_id = option.id;
                    VariantChip {
                        text: variant_label(option, &item),
                        selected: variant_label(option, &item) == variant_label(&variant, &item),
                        on_press: EventHandler::new(move |()| {
                            picks.write().insert(item_id, option_id);
                        }),
                    }
                    .into_element()
                })
                .collect();
            chip_rows(chips)
        });

        let tags: Vec<String> = item
            .tags
            .custom
            .iter()
            .chain(item.tags.colors.iter())
            .take(4)
            .map(|tag| {
                let mut chars = tag.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
                    .unwrap_or_default()
            })
            .collect();

        let add = {
            let item = item.clone();
            let variant = variant.clone();
            EventHandler::new(move |()| {
                if !in_cart {
                    add_to_cart(owned, shared.cart, shared.status, &item, &variant);
                }
            })
        };
        let buy = shared.run(WardrobeAction::BuyNow {
            account: data.account,
            cosmetic: variant.id,
            name: cart_name(&item, &variant),
        });

        let info = rect()
            .vertical()
            .width(Size::fill())
            .spacing(10.)
            .child(
                label()
                    .text(type_label(item.kind))
                    .font_size(text_size(12.))
                    .color(colors::fg_secondary()),
            )
            .child(
                label()
                    .text(item.name.clone())
                    .width(Size::fill())
                    .font_size(text_size(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .color(colors::fg_primary()),
            )
            .child(price_label(
                item.base_price,
                item.final_price(),
                item.discounted(),
            ))
            .maybe_child(variant_rows)
            .maybe_child((!tags.is_empty()).then(|| {
                rect()
                    .horizontal()
                    .spacing(6.)
                    .children(tags.into_iter().map(|tag| {
                        rect()
                            .padding(Gaps::new_symmetric(3., 8.))
                            .corner_radius(rounded(5.))
                            .background(colors::component_bg())
                            .border(border_all_color(1., colors::component_border()))
                            .child(
                                label()
                                    .text(tag)
                                    .font_size(text_size(11.))
                                    .color(colors::fg_primary()),
                            )
                            .into_element()
                    }))
            }))
            .maybe_child(
                item.description
                    .clone()
                    .filter(|text| !text.trim().is_empty())
                    .map(|text| {
                        label()
                            .text(text)
                            .width(Size::fill())
                            .font_size(text_size(12.))
                            .color(colors::fg_secondary())
                    }),
            );

        rect()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .spacing(14.)
            .child(
                panel_box()
                    .width(Size::fill())
                    .height(Size::percent(55.))
                    .min_height(Size::px(330.))
                    .child(shop_thumbnail(data, &item, &variant, true))
                    .maybe_child(badge.map(|(text, color)| {
                        rect()
                            .position(Position::new_absolute().top(12.).left(12.))
                            .layer(Layer::Relative(1))
                            .padding(Gaps::new_symmetric(3., 8.))
                            .corner_radius(rounded(5.))
                            .background(color)
                            .child(
                                label()
                                    .text(text)
                                    .font_size(text_size(11.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .color(colors::on_color(color)),
                            )
                    })),
            )
            .child(
                panel_box()
                    .vertical()
                    .width(Size::fill())
                    .height(Size::flex(1.0))
                    .content(Content::Flex)
                    .padding(Gaps::new_all(18.))
                    .spacing(10.)
                    .child(
                        ScrollArea::new()
                            .width(Size::fill())
                            .height(Size::flex(1.0))
                            .child(info),
                    )
                    .maybe_child(status_text(&status))
                    .child(if owned {
                        label()
                            .text(t("oneclient.wardrobe.preview.already_owned"))
                            .font_size(text_size(12.))
                            .color(colors::fg_secondary())
                            .into_element()
                    } else {
                        rect()
                            .horizontal()
                            .spacing(8.)
                            .child(
                                Button::new()
                                    .secondary()
                                    .enabled(!in_cart && !data.busy && data.plus.is_some())
                                    .on_press(move |_| add.call(()))
                                    .maybe_child(
                                        (!in_cart).then(|| Icon::new(IconType::Plus).size(14.)),
                                    )
                                    .text(if in_cart {
                                        t("oneclient.wardrobe.action.in_cart")
                                    } else {
                                        t("oneclient.wardrobe.action.add_to_cart")
                                    }),
                            )
                            .child(
                                Button::new()
                                    .primary()
                                    .enabled(!data.busy && data.plus.is_some())
                                    .on_press(move |_| buy.call(()))
                                    .child(Icon::new(IconType::LinkExternal01).size(14.))
                                    .text(t("oneclient.wardrobe.action.buy_now")),
                            )
                            .into_element()
                    }),
            )
            .into_element()
    }
}

#[derive(PartialEq)]
struct BundleDetailPanel {
    data: WardrobeData,
    bundle: i32,
    shared: Shared,
}

impl Component for BundleDetailPanel {
    fn render(&self) -> impl IntoElement {
        let shared = self.shared;
        let status = shared.status.read().clone();
        let Some(bundle) = self.data.bundle(self.bundle).cloned() else {
            return panel_box()
                .width(Size::fill())
                .height(Size::fill())
                .into_element();
        };
        let mut status_state = shared.status;
        let buy = match bundle.store_product_id.clone() {
            Some(product) => shared.run(WardrobeAction::Checkout {
                account: self.data.account,
                products: vec![product],
            }),
            None => {
                let message = tf("oneclient.wardrobe.not_purchasable", &[&bundle.name]);
                EventHandler::new(move |()| status_state.set(Some(message.clone())))
            }
        };

        wardrobe_panel()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .content(Content::Flex)
            .padding(Gaps::new_all(16.))
            .spacing(10.)
            .child(
                rect()
                    .width(Size::fill())
                    .height(Size::px(200.))
                    .corner_radius(rounded(5.))
                    .background(colors::page())
                    .overflow(Overflow::Clip)
                    .child(CoverThumb {
                        url: bundle.asset_id.map(api::asset_url),
                    }),
            )
            .child(
                label()
                    .text(t("oneclient.wardrobe.preview.bundle"))
                    .font_size(text_size(12.))
                    .color(colors::fg_secondary()),
            )
            .child(
                label()
                    .text(bundle.name.clone())
                    .width(Size::fill())
                    .font_size(text_size(16.))
                    .font_weight(FontWeight::MEDIUM)
                    .color(colors::fg_primary()),
            )
            .child(price_label(
                bundle.base_price,
                bundle.final_price(),
                bundle.discounted(),
            ))
            .maybe_child(
                bundle
                    .description
                    .clone()
                    .filter(|text| !text.trim().is_empty())
                    .map(|text| {
                        label()
                            .text(text)
                            .width(Size::fill())
                            .font_size(text_size(12.))
                            .color(colors::fg_secondary())
                    }),
            )
            .child(rect().width(Size::fill()).height(Size::flex(1.0)))
            .maybe_child(status_text(&status))
            .child(
                Button::new()
                    .primary()
                    .width(Size::fill())
                    .enabled(!self.data.busy)
                    .on_press(move |_| buy.call(()))
                    .child(Icon::new(IconType::LinkExternal01).size(14.))
                    .text(t("oneclient.wardrobe.action.buy_now")),
            )
            .into_element()
    }
}

#[derive(PartialEq)]
pub(super) struct HistoryList {
    pub account: Uuid,
}

impl Component for HistoryList {
    fn render(&self) -> impl IntoElement {
        let query = use_transactions(self.account);
        let transactions = settled_or_loading(&query);
        let error = query_error(&query);

        let body = match (&transactions, &error) {
            (None, Some(error)) => centered_block(error),
            (None, None) if query_is_loading(&query) => {
                centered_block(t("oneclient.wardrobe.history.loading"))
            }
            (Some(list), _) if list.is_empty() => {
                centered_block(t("oneclient.wardrobe.history.empty"))
            }
            (Some(list), _) => rect()
                .vertical()
                .width(Size::fill())
                .spacing(9.)
                .children(list.iter().map(|tx| {
                    let (status, color) = status_style(&tx.status);
                    rect()
                        .horizontal()
                        .width(Size::fill())
                        .content(Content::Flex)
                        .cross_align(Alignment::Center)
                        .padding(Gaps::new_symmetric(10., 13.))
                        .spacing(13.)
                        .corner_radius(rounded(8.))
                        .border(border_all_color(1., colors::component_border()))
                        .child(
                            rect()
                                .vertical()
                                .width(Size::flex(1.0))
                                .child(
                                    label()
                                        .text(tf("oneclient.wardrobe.history.order", &[&tx.id]))
                                        .font_size(text_size(14.))
                                        .font_weight(FontWeight::MEDIUM)
                                        .color(colors::fg_primary()),
                                )
                                .child(
                                    label()
                                        .text(provider_name(&tx.provider))
                                        .font_size(text_size(12.))
                                        .color(colors::fg_secondary()),
                                ),
                        )
                        .maybe_child(tx.amount_minor.map(|minor| {
                            let amount = minor as f32 / 100.;
                            let text = match tx.currency.as_deref() {
                                Some(currency) if !currency.eq_ignore_ascii_case("usd") => {
                                    format!("{amount:.2} {}", currency.to_uppercase())
                                }
                                _ => money(amount),
                            };
                            label()
                                .text(text)
                                .font_size(text_size(14.))
                                .font_weight(FontWeight::MEDIUM)
                                .color(colors::fg_primary())
                        }))
                        .child(
                            label()
                                .text(status)
                                .font_size(text_size(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .color(color),
                        )
                        .into_element()
                }))
                .into_element(),
            _ => centered_block(t("oneclient.wardrobe.history.loading")),
        };

        panel_box()
            .width(Size::fill())
            .min_height(Size::px(400.))
            .padding(Gaps::new_all(18.))
            .child(body)
    }
}

fn provider_name(provider: &str) -> String {
    match provider {
        "stripe" => "Stripe".into(),
        "paynow" => "PayNow".into(),
        "ingame" => t("oneclient.wardrobe.history.provider.ingame").into(),
        "admin_grant" => t("oneclient.wardrobe.history.provider.admin_grant").into(),
        _ => t("oneclient.wardrobe.history.unknown").into(),
    }
}

fn status_style(status: &str) -> (String, Color) {
    let muted = colors::fg_secondary();
    match status {
        "completed" => (
            t("oneclient.wardrobe.history.status.completed").into(),
            colors::success(),
        ),
        "pending" => (
            t("oneclient.wardrobe.history.status.pending").into(),
            colors::code_warn(),
        ),
        "failed" => (
            t("oneclient.wardrobe.history.status.failed").into(),
            colors::danger(),
        ),
        "refunded" => (
            t("oneclient.wardrobe.history.status.refunded").into(),
            muted,
        ),
        "partially_refunded" => (
            t("oneclient.wardrobe.history.status.partially_refunded").into(),
            muted,
        ),
        "chargeback" => (
            t("oneclient.wardrobe.history.status.chargeback").into(),
            muted,
        ),
        _ => (t("oneclient.wardrobe.history.unknown").into(), muted),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SkinSource {
    Username,
    Url,
    File,
}

#[derive(PartialEq)]
struct AddSkinPanel {
    account: Uuid,
    busy: bool,
    shared: Shared,
    on_close: EventHandler<()>,
}

impl Component for AddSkinPanel {
    fn render(&self) -> impl IntoElement {
        let shared = self.shared;
        let source = use_state(|| SkinSource::Username);
        let username = use_state(String::new);
        let url = use_state(String::new);
        let name = use_state(String::new);
        let mut file = use_state(|| None::<PathBuf>);
        let slim = use_state(|| false);
        let mut message = use_state(|| None::<String>);

        let mut skin_drop = dropped_skin();
        let incoming = skin_drop.read().clone();
        use_side_effect_with_deps(&incoming, move |incoming| {
            if let Some(path) = incoming {
                let mut source = source;
                source.set(SkinSource::File);
                file.set(Some(path.clone()));
                skin_drop.set(None);
            }
        });

        let account = self.account;
        let close = self.on_close.clone();
        let done = self.on_close.clone();
        let picked = *source.read();

        use_side_effect_with_deps(&picked, move |_| message.set(None));

        let submit = EventHandler::new(move |()| {
            let custom_name: String = name.read().trim().chars().take(64).collect();
            let custom_name = custom_name.trim().to_string();
            let custom_name = (!custom_name.is_empty()).then_some(custom_name);
            let keys = match *source.read() {
                SkinSource::Username => {
                    let username = username.read().trim().to_string();
                    if username.is_empty() {
                        message.set(Some(t("oneclient.wardrobe.add_skin.error.username").into()));
                        return;
                    }
                    WardrobeAction::AddSkinUsername { account, username }
                }
                SkinSource::Url => {
                    let url = url.read().trim().to_string();
                    if !url.starts_with("http://") && !url.starts_with("https://") {
                        message.set(Some(t("oneclient.wardrobe.add_skin.error.url").into()));
                        return;
                    }
                    WardrobeAction::AddSkinUrl {
                        account,
                        url,
                        slim: *slim.read(),
                        name: custom_name,
                    }
                }
                SkinSource::File => {
                    let Some(path) = file.read().clone() else {
                        message.set(Some(t("oneclient.wardrobe.add_skin.error.file").into()));
                        return;
                    };
                    WardrobeAction::AddSkinFile {
                        account,
                        path,
                        slim: *slim.read(),
                        name: custom_name,
                        restore: None,
                    }
                }
            };
            message.set(None);
            let done = done.clone();
            perform_then(shared.action, shared.status, keys, move || {
                if message.try_peek().is_some() {
                    done.call(());
                }
            });
        });

        let mut body = rect().vertical().width(Size::fill()).spacing(12.);

        body = match picked {
            SkinSource::Username => body.child(
                TextInput::new(username)
                    .placeholder(t("oneclient.wardrobe.add_skin.username_placeholder"))
                    .compact()
                    .width(Size::fill()),
            ),
            SkinSource::Url => body.child(
                TextInput::new(url)
                    .placeholder(t("oneclient.wardrobe.add_skin.url_placeholder"))
                    .compact()
                    .width(Size::fill()),
            ),
            SkinSource::File => {
                let chosen = file
                    .read()
                    .as_ref()
                    .and_then(|path| path.file_name())
                    .map(|name| name.to_string_lossy().to_string());
                body.child(
                    rect()
                        .horizontal()
                        .width(Size::fill())
                        .content(Content::Flex)
                        .cross_align(Alignment::Center)
                        .spacing(10.)
                        .child(
                            Button::new()
                                .secondary()
                                .on_press(move |_| {
                                    spawn(async move {
                                        if let Some(handle) = rfd::AsyncFileDialog::new()
                                            .set_title(t("oneclient.wardrobe.add_skin.dialog"))
                                            .add_filter(
                                                t("oneclient.wardrobe.add_skin.png_filter"),
                                                &["png"],
                                            )
                                            .pick_file()
                                            .await
                                        {
                                            file.set(Some(handle.path().to_path_buf()));
                                        }
                                    });
                                })
                                .child(Icon::new(IconType::Folder).size(14.))
                                .text(t("oneclient.wardrobe.add_skin.choose_file")),
                        )
                        .child(
                            label()
                                .text(chosen.unwrap_or_else(|| {
                                    t("oneclient.wardrobe.add_skin.no_file").into()
                                }))
                                .width(Size::flex(1.0))
                                .max_lines(1)
                                .text_overflow(TextOverflow::Ellipsis)
                                .font_size(text_size(12.))
                                .color(colors::fg_secondary()),
                        ),
                )
            }
        };

        if picked != SkinSource::Username {
            body = body
                .child(
                    TextInput::new(name)
                        .placeholder(t("oneclient.wardrobe.add_skin.name_placeholder"))
                        .compact()
                        .width(Size::fill()),
                )
                .child(
                    SegmentedControl::new(slim)
                        .segment(Segment::new(false).label(t("oneclient.wardrobe.skins.classic")))
                        .segment(Segment::new(true).label(t("oneclient.wardrobe.skins.slim"))),
                );
        }

        let note = match picked {
            SkinSource::Username => t("oneclient.wardrobe.add_skin.note.username"),
            _ => t("oneclient.wardrobe.add_skin.note.upload"),
        };

        wardrobe_panel()
            .vertical()
            .width(Size::fill())
            .height(Size::fill())
            .padding(Gaps::new_all(16.))
            .spacing(12.)
            .child(
                rect()
                    .horizontal()
                    .width(Size::fill())
                    .content(Content::Flex)
                    .cross_align(Alignment::Center)
                    .child(
                        label()
                            .text(t("oneclient.wardrobe.skins.add"))
                            .width(Size::flex(1.0))
                            .font_size(text_size(16.))
                            .font_weight(FontWeight::MEDIUM)
                            .color(colors::fg_primary()),
                    )
                    .child(
                        Button::new()
                            .secondary()
                            .icon()
                            .tooltip(t("oneclient.common.close"))
                            .on_press(move |_| close.call(()))
                            .child(Icon::new(IconType::XClose).size(14.)),
                    ),
            )
            .child(
                SegmentedControl::new(source)
                    .segment(
                        Segment::new(SkinSource::Username)
                            .icon(IconType::Users01)
                            .label(t("oneclient.wardrobe.add_skin.source.username")),
                    )
                    .segment(
                        Segment::new(SkinSource::Url)
                            .icon(IconType::Link03)
                            .label(t("oneclient.wardrobe.add_skin.source.url")),
                    )
                    .segment(
                        Segment::new(SkinSource::File)
                            .icon(IconType::Folder)
                            .label(t("oneclient.wardrobe.add_skin.source.file")),
                    ),
            )
            .child(body)
            .child(
                label()
                    .text(message.read().clone().unwrap_or_else(|| note.to_string()))
                    .width(Size::fill())
                    .font_size(text_size(12.))
                    .color(colors::fg_secondary()),
            )
            .maybe_child(status_text(&shared.status.read().clone()))
            .child(
                Button::new()
                    .primary()
                    .width(Size::fill())
                    .enabled(!self.busy)
                    .on_press(move |_| submit.call(()))
                    .child(Icon::new(IconType::Plus).size(14.))
                    .text(t("oneclient.wardrobe.skins.add")),
            )
    }
}

fn faces_back(picked: Option<&Selection>, owned: Option<api::CosmeticType>) -> bool {
    matches!(picked, Some(Selection::MojangCape(_)))
        || owned.is_some_and(|kind| BACK_VIEW_TYPES.contains(&kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_picked_faces_front() {
        assert!(!faces_back(None, None));
    }

    #[test]
    fn back_items_face_back() {
        assert!(faces_back(Some(&Selection::MojangCape("a".into())), None));
        for kind in BACK_VIEW_TYPES {
            assert!(faces_back(Some(&Selection::Shop(1)), Some(kind)));
        }
    }

    #[test]
    fn other_picks_face_front() {
        assert!(!faces_back(Some(&Selection::Shop(1)), Some(api::CosmeticType::Hat)));
        assert!(!faces_back(Some(&Selection::Skin(1)), None));
        assert!(!faces_back(Some(&Selection::Emote(1)), None));
    }
}
