use super::*;

pub(super) fn card_element(ctx: &GridCtx, card: &Card) -> Option<Element> {
    let data = ctx.data;
    match card {
        Card::Mojang(id) => data.mojang_cape(id).map(|cape| mojang_card(ctx, cape)),
        Card::Owned(id) => data.group(*id).map(|group| owned_card(ctx, group)),
        Card::Shop(id) => data.store_item(*id).map(|item| shop_card(ctx, item)),
        Card::Bundle(id) => data.bundle(*id).map(|bundle| bundle_card(ctx, bundle)),
        Card::Emote(id) => data
            .emotes()
            .iter()
            .find(|emote| emote.id == *id)
            .map(|emote| emote_card(ctx, emote)),
        Card::Outfit(id) => data.outfit(*id).map(|outfit| outfit_card(ctx, outfit)),
        Card::Skin(id) => data.skin(*id).map(|skin| skin_card(ctx, skin)),
    }
}

fn equip_strip(equipped: bool) -> (&'static str, IconType) {
    if equipped {
        (t("oneclient.wardrobe.action.equipped"), IconType::Check)
    } else {
        (t("oneclient.wardrobe.action.equip"), IconType::Plus)
    }
}

fn featured_rows(ctx: &GridCtx) -> Vec<Block> {
    let data = ctx.data;
    let Some(store) = &data.store else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (text, items) in [
        (t("oneclient.wardrobe.featured.popular"), &store.popular),
        (t("oneclient.wardrobe.featured.new"), &store.newest),
    ] {
        let cards: Vec<Card> = items
            .iter()
            .filter(|item| data.matches(&item.name))
            .map(|item| Card::Shop(item.id))
            .collect();
        if !cards.is_empty() {
            out.push(ctx.anchor(text));
            out.push(ctx.grid(cards));
        }
    }
    let bundles: Vec<Card> = store
        .bundles
        .iter()
        .filter(|bundle| data.matches(&bundle.name))
        .map(|bundle| Card::Bundle(bundle.id))
        .collect();
    if !bundles.is_empty() {
        out.push(ctx.anchor(t("oneclient.wardrobe.featured.bundles")));
        out.push(ctx.grid(bundles));
    }
    out
}

/// Owned cards, then the store's under a small label so the two never blur together
fn owned_then_shop(owned: Vec<Card>, shop: Vec<Card>) -> Vec<Block> {
    let mut out = Vec::new();
    if !owned.is_empty() {
        out.push(Block::Cards(owned));
    }
    if !shop.is_empty() {
        out.push(Block::fixed(
            store_label(t("oneclient.wardrobe.store.section")),
            STORE_LABEL_HEIGHT,
        ));
        out.push(Block::Cards(shop));
    }
    out
}

fn store_missing(data: &WardrobeData, kind: CosmeticType) -> bool {
    data.store
        .as_ref()
        .is_some_and(|store| store.missing.contains(&kind))
}

pub(super) fn cosmetics_content(ctx: &GridCtx) -> Vec<Block> {
    let data = ctx.data;
    let mut out = Vec::new();
    let searching = !data.query.trim().is_empty();
    let store_down = data.store.as_ref().is_some_and(|store| store.failed);
    out.extend(featured_rows(ctx));

    for (kind, text) in &categories() {
        if *kind == CosmeticType::Cape {
            let capes = cape_groups(ctx);
            if !capes.is_empty() {
                out.push(ctx.anchor(text));
                out.extend(capes);
            }
            continue;
        }

        let owned = data.groups(*kind);
        let shop = data.shop(*kind);
        let missing = !searching && !store_down && store_missing(data, *kind);
        if owned.is_empty() && shop.is_empty() && !missing {
            continue;
        }

        out.push(ctx.anchor(text));
        out.extend(owned_then_shop(
            owned
                .into_iter()
                .map(|group| Card::Owned(group.key()))
                .collect(),
            shop.iter().map(|item| Card::Shop(item.id)).collect(),
        ));
        if missing {
            out.push(Block::notice(t("oneclient.wardrobe.store.unreachable")));
        }
    }

    let emotes = owned_then_shop(
        data.emotes()
            .iter()
            .filter(|emote| data.matches(&emote.name))
            .map(|emote| Card::Emote(emote.id))
            .collect(),
        data.shop(CosmeticType::Emote)
            .iter()
            .map(|item| Card::Shop(item.id))
            .collect(),
    );
    let emotes_missing = !searching && !store_down && store_missing(data, CosmeticType::Emote);
    if !emotes.is_empty() || emotes_missing {
        out.push(ctx.anchor(t("oneclient.wardrobe.category.emotes")));
        out.extend(emotes);
        if emotes_missing {
            out.push(Block::notice(t("oneclient.wardrobe.store.unreachable")));
        }
    }

    if out.is_empty() {
        out.push(Block::notice(t("oneclient.wardrobe.cosmetics.no_match")));
    }
    if store_down {
        out.insert(0, Block::notice(t("oneclient.wardrobe.store.unreachable")));
    }
    out
}

fn cape_groups(ctx: &GridCtx) -> Vec<Block> {
    let data = ctx.data;
    let searching = !data.query.trim().is_empty();
    let mojang_matches = data.look.as_ref().map(|look| {
        look.capes
            .iter()
            .filter(|cape| data.matches(&cape.alias))
            .collect::<Vec<&MojangCape>>()
    });
    let plus_matches = data.plus.as_ref().map(|_| {
        (
            data.groups(CosmeticType::Cape),
            data.shop(CosmeticType::Cape),
        )
    });
    if searching
        && mojang_matches.as_ref().is_some_and(Vec::is_empty)
        && plus_matches
            .as_ref()
            .is_some_and(|(owned, shop)| owned.is_empty() && shop.is_empty())
    {
        return Vec::new();
    }

    let mut out = vec![Block::heading(
        t("oneclient.wardrobe.capes.minecraft.title"),
        t("oneclient.wardrobe.capes.minecraft.description"),
    )];

    match (&data.look, &data.look_error) {
        (None, Some(error)) => out.push(Block::notice(error.clone())),
        (None, None) => out.push(Block::notice(t(
            "oneclient.wardrobe.capes.minecraft.loading",
        ))),
        (Some(look), _) => {
            let capes = mojang_matches.unwrap_or_default();
            if look.capes.is_empty() {
                out.push(Block::notice(t("oneclient.wardrobe.capes.minecraft.empty")));
            } else if capes.is_empty() {
                out.push(Block::notice(t(
                    "oneclient.wardrobe.capes.minecraft.no_match",
                )));
            } else {
                out.push(
                    ctx.grid(
                        capes
                            .into_iter()
                            .map(|cape| Card::Mojang(cape.id.clone()))
                            .collect(),
                    ),
                );
            }
        }
    }

    out.push(Block::heading(
        t("oneclient.wardrobe.capes.plus.title"),
        t("oneclient.wardrobe.capes.plus.description"),
    ));

    let Some((owned, shop)) = plus_matches else {
        out.push(Block::notice(match &data.plus_error {
            Some(error) => error.clone(),
            None => t("oneclient.wardrobe.capes.plus.loading").into(),
        }));
        return out;
    };

    if owned.is_empty() && shop.is_empty() {
        let store_down = data.store.as_ref().is_some_and(|store| store.failed);
        out.push(Block::notice(
            if !store_down && store_missing(data, CosmeticType::Cape) {
                t("oneclient.wardrobe.store.unreachable")
            } else if searching {
                t("oneclient.wardrobe.capes.plus.no_match")
            } else if store_down {
                t("oneclient.wardrobe.capes.plus.empty")
            } else {
                t("oneclient.wardrobe.capes.plus.not_found")
            },
        ));
    } else {
        out.extend(owned_then_shop(
            owned
                .into_iter()
                .map(|group| Card::Owned(group.key()))
                .collect(),
            shop.iter().map(|item| Card::Shop(item.id)).collect(),
        ));
    }

    out
}

fn mojang_card(ctx: &GridCtx, cape: &MojangCape) -> Element {
    let data = ctx.data;
    let active = cape.state.eq_ignore_ascii_case("ACTIVE");
    let toggle = ctx.run(toggle_mojang_action(data, cape));
    let (action_label, action_icon) = equip_strip(active);
    let picked = Selection::MojangCape(cape.id.clone());

    WardrobeCard {
        name: cape.alias.clone(),
        detail: detail_text(t("oneclient.wardrobe.minecraft_cape")),
        action_label,
        action_icon,
        equipped: active,
        action_enabled: true,
        selected: ctx.selected() == Some(picked.clone()),
        badge: None,
        thumbnail: LookThumb {
            solo: false,
            uuid: data.uuid.clone(),
            skin: None,
            cape: Some(CapeSource::Mojang(cape.url.clone())),
            cosmetics: Vec::new(),
            emote: None,
            particle_color: None,
            yaw: BACK_YAW,
            zoom: CAPE_ZOOM,
            interactive: false,
        }
        .into_element(),
        preview: None,
        menu: vec![{
            let toggle = ctx.equip(toggle.clone());
            MenuAction::new(
                if active {
                    IconType::XClose
                } else {
                    IconType::Plus
                },
                if active {
                    t("oneclient.common.remove")
                } else {
                    t("oneclient.wardrobe.action.equip")
                },
                true,
                move |()| toggle.call(()),
            )
        }],
        rename: None,
        enabled: !data.busy,
        swatches: Vec::new(),
        on_pick: None,
        on_select: ctx.select(picked.clone()),
        on_action: ctx.equip(toggle),
    }
    .into_element()
}

fn owned_card(ctx: &GridCtx, group: &CosmeticGroup) -> Element {
    let data = ctx.data;
    let variant = data.selected_variant(group);
    let worn = data.pick_worn(group);
    let equipped = !data.worn(group).is_empty();
    let (action_label, action_icon) = equip_strip(worn);
    let picked = Selection::Owned(group.key());
    let mut status = ctx.shared.status;

    let toggle = match toggle_owned(data, group) {
        Ok(keys) => ctx.run(keys),
        Err(message) => EventHandler::new(move |()| status.set(Some(message.clone()))),
    };
    let on_equip = ctx.equip(toggle);

    let pet = group.kind == CosmeticType::Pet;
    let thumbnail = if pet {
        pet_thumbnail(data, data.pick_bundles(group), false)
    } else {
        CoverThumb {
            url: variant.and_then(|variant| data.variant_cover(variant)),
        }
        .into_element()
    };

    // Swatch ids are indexes into the chip list, since a Both chip has no single variant id
    let options = variant_options(group);
    let current = pick_key(group, &data.pick(group));
    let swatches: Vec<Swatch> = options
        .iter()
        .enumerate()
        .map(|(index, (name, pick))| Swatch {
            id: index as i32,
            name: name.clone(),
            texture: pick
                .last()
                .and_then(|(_, id)| data.variant(*id))
                .and_then(|(_, variant)| BundleKeys::of(variant)),
            cape: group.kind == CosmeticType::Cape,
            selected: pick_key(group, pick) == current,
        })
        .collect();
    let on_pick = {
        let mut picks = ctx.shared.variant_picks;
        let preview = ctx.select(picked.clone());
        let group_key = group.key();
        EventHandler::new(move |index: i32| {
            if let Some((_, pick)) = usize::try_from(index).ok().and_then(|i| options.get(i)) {
                picks.write().insert(group_key, pick.clone());
            }
            preview.call(());
        })
    };

    WardrobeCard {
        name: group.name.clone(),
        detail: detail_text(collection_label(group.kind)),
        action_label,
        action_icon,
        equipped,
        action_enabled: true,
        selected: ctx.selected() == Some(picked.clone()),
        badge: None,
        thumbnail,
        preview: variant
            .filter(|_| !pet)
            .and_then(|variant| data.preview_for_variant(variant.id)),
        menu: vec![
            {
                let preview = ctx.select(picked.clone());
                MenuAction::new(
                    IconType::Eye,
                    t("oneclient.wardrobe.action.preview"),
                    true,
                    move |()| preview.call(()),
                )
            },
            {
                let on_equip = on_equip.clone();
                MenuAction::new(
                    if worn {
                        IconType::XClose
                    } else {
                        IconType::Plus
                    },
                    if worn {
                        t("oneclient.wardrobe.action.unequip")
                    } else {
                        t("oneclient.wardrobe.action.equip")
                    },
                    !data.busy,
                    move |()| on_equip.call(()),
                )
            },
        ],
        rename: None,
        enabled: true,
        swatches,
        on_pick: Some(on_pick),
        on_select: ctx.select(picked),
        on_action: on_equip,
    }
    .into_element()
}

fn shop_card(ctx: &GridCtx, item: &StoreItem) -> Element {
    let data = ctx.data;
    let variant = data.shop_variant(item);
    let owned_ids = data.owned_ids();
    let owned = data.fully_owned(item) || owned_ids.contains(&variant.id);
    let in_cart = data.cart_keys.contains(&cart_key(variant.id));
    let variants = item.ui_variants();
    let ownership_known = data.plus.is_some();

    let (action_label, action_icon, action_enabled) = if owned {
        (t("oneclient.wardrobe.action.owned"), IconType::Check, false)
    } else if in_cart {
        (
            t("oneclient.wardrobe.action.in_cart"),
            IconType::Check,
            false,
        )
    } else {
        (
            t("oneclient.wardrobe.action.add_to_cart"),
            IconType::Plus,
            ownership_known,
        )
    };

    let badge = if owned {
        None
    } else if item.discounted() {
        Some(Badge::text(
            tf(
                "oneclient.wardrobe.badge.off",
                &[&item.discount_percent().unwrap_or(0)],
            ),
            BadgeStyle::Sale,
        ))
    } else if is_new(&item.created_at) {
        Some(Badge::text(
            t("oneclient.wardrobe.badge.new"),
            BadgeStyle::New,
        ))
    } else {
        None
    };

    let detail = rect()
        .horizontal()
        .cross_align(Alignment::Center)
        .spacing(6.)
        .child(price_label(
            item.base_price,
            item.final_price(),
            item.discounted(),
        ))
        .maybe_child((variants.len() > 1).then(|| {
            label()
                .text(tf("oneclient.wardrobe.bundled", &[&variants.len()]))
                .max_lines(1)
                .text_overflow(TextOverflow::Ellipsis)
                .font_size(text_size(11.))
                .color(colors::fg_secondary())
        }))
        .into_element();

    let add = {
        let cart = ctx.shared.cart;
        let status = ctx.shared.status;
        let item = item.clone();
        let variant = variant.clone();
        let already_owned = owned_ids.contains(&variant.id);
        EventHandler::new(move |()| add_to_cart(already_owned, cart, status, &item, &variant))
    };
    let buy = ctx.run(WardrobeAction::BuyNow {
        account: data.account,
        cosmetic: variant.id,
        name: cart_name(item, &variant),
    });
    let preview = ctx.select(Selection::Shop(item.id));

    let swatches: Vec<Swatch> = variants
        .iter()
        .map(|option| Swatch {
            id: option.id,
            name: variant_label(option, item),
            texture: option
                .asset_id
                .or(item.asset_id)
                .map(|id| BundleKeys::new(api::asset_url(id))),
            cape: item.kind == CosmeticType::Cape,
            selected: option.id == variant.id,
        })
        .collect();
    let on_pick = {
        let mut picks = ctx.shared.store_picks;
        let item_id = item.id;
        EventHandler::new(move |variant_id: i32| {
            picks.write().insert(item_id, variant_id);
        })
    };

    WardrobeCard {
        name: item.name.clone(),
        detail,
        action_label,
        action_icon,
        equipped: false,
        action_enabled,
        selected: ctx.selected() == Some(Selection::Shop(item.id)),
        badge,
        thumbnail: shop_thumbnail(data, item, &variant, false),
        preview: variant
            .preview_url
            .clone()
            .or_else(|| item.preview_url.clone())
            .filter(|_| item.kind != CosmeticType::Pet),
        menu: vec![
            {
                let preview = preview.clone();
                MenuAction::new(
                    IconType::Eye,
                    t("oneclient.wardrobe.action.preview"),
                    true,
                    move |()| preview.call(()),
                )
            },
            {
                let add = add.clone();
                MenuAction::new(
                    IconType::Plus,
                    t("oneclient.wardrobe.action.add_to_cart"),
                    !in_cart && !owned && ownership_known,
                    move |()| add.call(()),
                )
            },
            MenuAction::new(
                IconType::LinkExternal01,
                t("oneclient.wardrobe.action.buy_now"),
                !owned && ownership_known,
                move |()| buy.call(()),
            ),
        ],
        rename: None,
        enabled: true,
        swatches,
        on_pick: Some(on_pick),
        on_select: preview,
        on_action: add,
    }
    .into_element()
}

fn bundle_card(ctx: &GridCtx, bundle: &BundleInfo) -> Element {
    let data = ctx.data;
    let view = ctx.select(Selection::Bundle(bundle.id));
    let mut status = ctx.shared.status;
    let buy = match bundle.store_product_id.clone() {
        Some(product) => ctx.run(WardrobeAction::Checkout {
            account: data.account,
            products: vec![product],
        }),
        None => {
            let message = tf("oneclient.wardrobe.not_purchasable", &[&bundle.name]);
            EventHandler::new(move |()| status.set(Some(message.clone())))
        }
    };

    WardrobeCard {
        name: bundle.name.clone(),
        detail: price_label(bundle.base_price, bundle.final_price(), bundle.discounted()),
        action_label: t("oneclient.wardrobe.action.view_bundle"),
        action_icon: IconType::ArrowRight,
        equipped: false,
        action_enabled: true,
        selected: ctx.selected() == Some(Selection::Bundle(bundle.id)),
        badge: Some(if bundle.discounted() {
            Badge::text(
                tf(
                    "oneclient.wardrobe.badge.save",
                    &[&bundle.discount_percent().unwrap_or(0)],
                ),
                BadgeStyle::Sale,
            )
        } else {
            Badge::text(t("oneclient.wardrobe.badge.bundle"), BadgeStyle::Accent)
        }),
        thumbnail: CoverThumb {
            url: bundle.asset_id.map(api::asset_url),
        }
        .into_element(),
        preview: None,
        menu: vec![
            {
                let view = view.clone();
                MenuAction::new(
                    IconType::ArrowRight,
                    t("oneclient.wardrobe.action.view_bundle"),
                    true,
                    move |()| view.call(()),
                )
            },
            MenuAction::new(
                IconType::LinkExternal01,
                t("oneclient.wardrobe.action.buy_now"),
                true,
                move |()| buy.call(()),
            ),
        ],
        rename: None,
        enabled: true,
        swatches: Vec::new(),
        on_pick: None,
        on_select: view.clone(),
        on_action: view,
    }
    .into_element()
}

fn emote_card(ctx: &GridCtx, emote: &EmoteInfo) -> Element {
    let data = ctx.data;
    let picked = Selection::Emote(emote.id);
    let cover = data.cover_for_variant(emote.id);
    // Only the store knows an emote's cover, and it doesn't list every emote
    let thumbnail = match &emote.url {
        Some(url) if cover.is_none() => LookThumb {
            uuid: data.uuid.clone(),
            skin: None,
            cape: None,
            cosmetics: Vec::new(),
            emote: Some(url.clone()),
            particle_color: None,
            yaw: FRONT_YAW,
            zoom: 1.0,
            interactive: false,
            solo: false,
        }
        .into_element(),
        _ => CoverThumb { url: cover }.into_element(),
    };

    WardrobeCard {
        name: emote.name.clone(),
        detail: detail_text(collection_label(CosmeticType::Emote)),
        action_label: t("oneclient.wardrobe.action.owned"),
        action_icon: IconType::Check,
        equipped: false,
        action_enabled: false,
        selected: ctx.selected() == Some(picked.clone()),
        badge: None,
        thumbnail,
        preview: data.preview_for_variant(emote.id),
        menu: vec![{
            let preview = ctx.select(picked.clone());
            MenuAction::new(
                IconType::Eye,
                t("oneclient.wardrobe.action.preview"),
                true,
                move |()| preview.call(()),
            )
        }],
        rename: None,
        enabled: true,
        swatches: Vec::new(),
        on_pick: None,
        on_select: ctx.select(picked),
        on_action: EventHandler::new(|()| {}),
    }
    .into_element()
}

pub(super) fn outfits_content(ctx: &GridCtx) -> Vec<Block> {
    let data = ctx.data;
    let Some(list) = &data.outfits else {
        return vec![match &data.outfits_error {
            Some(error) => Block::notice(error.clone()),
            None => Block::notice(t("oneclient.wardrobe.outfits.loading")),
        }];
    };

    let mut out = vec![Block::intro(
        tf(
            "oneclient.wardrobe.outfits.intro",
            &[&list.outfits.len(), &list.limit],
        ),
        None,
    )];

    let outfits: Vec<OutfitInfo> = data
        .outfits_in_order()
        .into_iter()
        .filter(|outfit| data.matches(&outfit.name))
        .collect();
    if list.outfits.is_empty() {
        out.push(Block::notice(t("oneclient.wardrobe.outfits.empty")));
        return out;
    }
    if outfits.is_empty() {
        out.push(Block::notice(t("oneclient.wardrobe.outfits.no_match")));
        return out;
    }

    out.push(
        ctx.grid(
            outfits
                .iter()
                .map(|outfit| Card::Outfit(outfit.id))
                .collect(),
        ),
    );
    out
}

fn outfit_card(ctx: &GridCtx, outfit: &OutfitInfo) -> Element {
    let data = ctx.data;
    let active = data.outfits.as_ref().and_then(|list| list.active_outfit_id) == Some(outfit.id);
    let (skin, cape) = data.outfit_look(outfit);
    let id = outfit.id;
    let account = data.account;
    let mut deleting = ctx.shared.deleting;
    let detail = if active {
        t("oneclient.wardrobe.outfits.active").to_string()
    } else {
        cosmetic_count_label(outfit.equipped.len())
    };
    let wear = ctx.run(WardrobeAction::ApplyOutfit {
        account,
        id,
        name: outfit.name.clone(),
    });
    let favorite = ctx.run(WardrobeAction::FavoriteOutfit {
        account,
        id,
        name: outfit.name.clone(),
        favorite: !outfit.favorite,
    });
    let delete = WardrobeAction::DeleteOutfit {
        account,
        id,
        name: outfit.name.clone(),
    };
    let rename = {
        let action = ctx.shared.action;
        let status = ctx.shared.status;
        let old = outfit.name.clone();
        EventHandler::new(move |name: String| {
            perform(
                action,
                status,
                WardrobeAction::RenameOutfit {
                    account,
                    id,
                    old: old.clone(),
                    name,
                },
            )
        })
    };

    WardrobeCard {
        name: outfit.name.clone(),
        detail: detail_text(detail),
        action_label: if active {
            t("oneclient.wardrobe.action.wearing")
        } else {
            t("oneclient.wardrobe.action.wear")
        },
        action_icon: if active {
            IconType::Check
        } else {
            IconType::Plus
        },
        equipped: active,
        action_enabled: !active,
        selected: ctx.selected() == Some(Selection::Outfit(id)),
        badge: outfit.favorite.then(Badge::favorite),
        thumbnail: LookThumb {
            solo: false,
            uuid: data.uuid.clone(),
            cosmetics: data.look_cosmetics(&outfit.equipped, Vec::new()),
            emote: None,
            particle_color: outfit.particle_color,
            skin,
            cape,
            yaw: FRONT_YAW,
            zoom: 1.0,
            interactive: false,
        }
        .into_element(),
        preview: None,
        menu: vec![
            {
                let wear = wear.clone();
                MenuAction::new(
                    IconType::Plus,
                    t("oneclient.wardrobe.action.wear"),
                    !active,
                    move |()| wear.call(()),
                )
            },
            MenuAction::new(
                if outfit.favorite {
                    IconType::XClose
                } else {
                    IconType::Check
                },
                if outfit.favorite {
                    t("oneclient.wardrobe.action.unfavourite")
                } else {
                    t("oneclient.wardrobe.action.favourite")
                },
                true,
                move |()| favorite.call(()),
            ),
            {
                let name = outfit.name.clone();
                MenuAction::danger(
                    IconType::Trash01,
                    t("oneclient.common.delete"),
                    true,
                    move |()| {
                        deleting.set(Some((Selection::Outfit(id), name.clone(), delete.clone())));
                    },
                )
            },
        ],
        rename: Some(Rename {
            current: outfit.name.clone(),
            on_save: rename,
        }),
        enabled: !data.busy,
        swatches: Vec::new(),
        on_pick: None,
        on_select: ctx.select(Selection::Outfit(id)),
        on_action: wear,
    }
    .into_element()
}

pub(super) fn skins_content(ctx: &GridCtx) -> Vec<Block> {
    let data = ctx.data;
    let Some(list) = &data.skins else {
        return vec![match &data.skins_error {
            Some(error) => Block::notice(error.clone()),
            None => Block::notice(t("oneclient.wardrobe.skins.loading")),
        }];
    };

    let mut adding_skin = ctx.shared.adding_skin;
    let mut show_cart = ctx.shared.show_cart;
    let mut status = ctx.shared.status;
    let busy = ctx.data.busy;
    let mut out = vec![Block::intro(
        tf(
            "oneclient.wardrobe.skins.intro",
            &[&list.skins.len(), &list.limit],
        ),
        Some(
            Button::new()
                .secondary()
                .on_press(move |_| {
                    show_cart.set(false);
                    if !busy {
                        status.set(None);
                    }
                    adding_skin.set(true);
                })
                .child(Icon::new(IconType::Plus).size(14.))
                .text(t("oneclient.wardrobe.skins.add"))
                .into_element(),
        ),
    )];

    let skins: Vec<SkinInfo> = favorites_first(&list.skins, |skin| skin.favorite)
        .into_iter()
        .filter(|skin| data.matches(&skin.name))
        .collect();
    if list.skins.is_empty() {
        out.push(Block::notice(t("oneclient.wardrobe.skins.empty")));
        return out;
    }
    if skins.is_empty() {
        out.push(Block::notice(t("oneclient.wardrobe.skins.no_match")));
        return out;
    }

    out.push(ctx.grid(skins.iter().map(|skin| Card::Skin(skin.id)).collect()));
    out
}

fn skin_card(ctx: &GridCtx, skin: &SkinInfo) -> Element {
    let data = ctx.data;
    let id = skin.id;
    let account = data.account;
    let slim = skin.model == SkinModel::Slim;
    let wearing =
        data.current_skin_hash().as_deref() == Some(skin.hash.as_str()) && data.slim == slim;
    let mut deleting = ctx.shared.deleting;
    let wear = ctx.run(WardrobeAction::WearSkin {
        account,
        url: skin.url.clone(),
        slim,
        name: skin.name.clone(),
    });
    let favorite = ctx.run(WardrobeAction::FavoriteSkin {
        account,
        id,
        name: skin.name.clone(),
        favorite: !skin.favorite,
    });
    let arms = ctx.run(WardrobeAction::SkinArms {
        account,
        id,
        url: skin.url.clone(),
        name: skin.name.clone(),
        slim: !slim,
    });
    let delete = WardrobeAction::DeleteSkin {
        account,
        id,
        name: skin.name.clone(),
    };
    let rename = {
        let action = ctx.shared.action;
        let status = ctx.shared.status;
        let old = skin.name.clone();
        EventHandler::new(move |name: String| {
            perform(
                action,
                status,
                WardrobeAction::RenameSkin {
                    account,
                    id,
                    old: old.clone(),
                    name,
                },
            )
        })
    };

    WardrobeCard {
        name: skin.name.clone(),
        detail: detail_text(if slim {
            t("oneclient.wardrobe.skins.slim")
        } else {
            t("oneclient.wardrobe.skins.classic")
        }),
        action_label: if wearing {
            t("oneclient.wardrobe.action.wearing")
        } else {
            t("oneclient.wardrobe.action.wear")
        },
        action_icon: if wearing {
            IconType::Check
        } else {
            IconType::Plus
        },
        equipped: wearing,
        action_enabled: !wearing,
        selected: ctx.selected() == Some(Selection::Skin(id)),
        badge: skin.favorite.then(Badge::favorite),
        thumbnail: LookThumb {
            solo: false,
            uuid: data.uuid.clone(),
            skin: Some((skin.url.clone(), slim)),
            cape: None,
            cosmetics: Vec::new(),
            emote: None,
            particle_color: None,
            yaw: FRONT_YAW,
            zoom: 1.0,
            interactive: false,
        }
        .into_element(),
        preview: None,
        menu: vec![
            {
                let wear = wear.clone();
                MenuAction::new(
                    IconType::Plus,
                    t("oneclient.wardrobe.action.wear"),
                    !wearing,
                    move |()| wear.call(()),
                )
            },
            MenuAction::new(
                if skin.favorite {
                    IconType::XClose
                } else {
                    IconType::Check
                },
                if skin.favorite {
                    t("oneclient.wardrobe.action.unfavourite")
                } else {
                    t("oneclient.wardrobe.action.favourite")
                },
                true,
                move |()| favorite.call(()),
            ),
            MenuAction::new(
                IconType::Users01,
                if slim {
                    t("oneclient.wardrobe.skins.switch_classic")
                } else {
                    t("oneclient.wardrobe.skins.switch_slim")
                },
                true,
                move |()| arms.call(()),
            ),
            {
                let name = skin.name.clone();
                MenuAction::danger(
                    IconType::Trash01,
                    t("oneclient.common.delete"),
                    true,
                    move |()| {
                        deleting.set(Some((Selection::Skin(id), name.clone(), delete.clone())));
                    },
                )
            },
        ],
        rename: Some(Rename {
            current: skin.name.clone(),
            on_save: rename,
        }),
        enabled: !data.busy,
        swatches: Vec::new(),
        on_pick: None,
        on_select: ctx.select(Selection::Skin(id)),
        on_action: wear,
    }
    .into_element()
}
