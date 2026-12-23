use super::*;

#[test]
fn grid_columns_stay_between_min_and_max() {
    assert_eq!(grid_columns(0.), (DEFAULT_COLUMNS, CARD_WIDTH));
    assert_eq!(grid_columns(376.), (2, 182.));
    assert_eq!(grid_columns(534.), (3, MIN_CARD_WIDTH));
    assert_eq!(grid_columns(716.), (4, MIN_CARD_WIDTH));
    for pane in 376..=1440 {
        assert!(grid_columns(pane as f32).1 >= MIN_CARD_WIDTH);
    }
    assert_eq!(grid_columns(300.).0, MIN_COLUMNS);
    let (columns, width) = grid_columns(5000.);
    assert_eq!(columns, MAX_COLUMNS);
    let used = width * columns as f32 + GRID_GAP * (columns as f32 - 1.);
    assert!((used - 5000.).abs() < 0.01);
}

#[test]
fn glove_variants_equip_to_their_own_hand() {
    let variant = |id, slots: Vec<BodySlot>| CosmeticVariant {
        id,
        name: id.to_string(),
        model: None,
        allowed_slots: slots,
        url: None,
        cover_url: None,
        variant_key: None,
        hash: String::new(),
    };
    let both = vec![BodySlot::LeftHand, BodySlot::RightHand];
    let group = CosmeticGroup {
        id: 1,
        grouped: true,
        kind: CosmeticType::Glove,
        name: "Glove".into(),
        allowed_slots: both.clone(),
        variants: Vec::new(),
    };
    let slot = |v: &CosmeticVariant| equip_slot(&group, v);
    assert_eq!(
        slot(&variant(1, vec![BodySlot::LeftHand])),
        Some(BodySlot::LeftHand)
    );
    assert_eq!(
        slot(&variant(2, vec![BodySlot::RightHand])),
        Some(BodySlot::RightHand)
    );
    assert_eq!(slot(&variant(3, both)), Some(BodySlot::RightHand));
    assert_eq!(slot(&variant(4, Vec::new())), Some(BodySlot::RightHand));
}

#[test]
fn effects_equip_to_the_slot_they_allow() {
    let variant = |slots| CosmeticVariant {
        id: 1,
        name: "Spark".into(),
        model: None,
        allowed_slots: slots,
        url: None,
        cover_url: None,
        variant_key: None,
        hash: String::new(),
    };
    let group = CosmeticGroup {
        id: 1,
        grouped: false,
        kind: CosmeticType::Effect,
        name: "Spark".into(),
        allowed_slots: Vec::new(),
        variants: Vec::new(),
    };
    let slot = |slots| equip_slot(&group, &variant(slots));
    assert_eq!(slot(vec![BodySlot::EffectA]), Some(BodySlot::EffectA));
    assert_eq!(slot(vec![BodySlot::EffectB]), Some(BodySlot::EffectB));
}

#[test]
fn variant_options_match_poly_plus_chips() {
    let variant = |id, name: &str, slot| CosmeticVariant {
        id,
        name: name.into(),
        model: None,
        allowed_slots: vec![slot],
        url: None,
        cover_url: None,
        variant_key: None,
        hash: String::new(),
    };
    let group = |variants| CosmeticGroup {
        id: 1,
        grouped: true,
        kind: CosmeticType::Glove,
        name: "Glove".into(),
        allowed_slots: Vec::new(),
        variants,
    };
    let labels = |group: &CosmeticGroup| -> Vec<(String, Pick)> { variant_options(group) };

    let nature = group(vec![
        variant(1, "Right", BodySlot::RightHand),
        variant(2, "Left", BodySlot::LeftHand),
    ]);
    let chips = labels(&nature);
    assert_eq!(chips.len(), 3);
    assert_eq!(chips[0], ("Left".into(), vec![(BodySlot::LeftHand, 2)]));
    assert_eq!(chips[1], ("Right".into(), vec![(BodySlot::RightHand, 1)]));
    assert_eq!(
        chips[2].1,
        vec![(BodySlot::LeftHand, 2), (BodySlot::RightHand, 1)]
    );

    // Same name on both hands stays two chips plus a Both
    let gauntlet = group(vec![
        variant(1, "Silver", BodySlot::RightHand),
        variant(2, "Silver", BodySlot::LeftHand),
        variant(3, "Gold", BodySlot::RightHand),
    ]);
    let chips = labels(&gauntlet);
    let names: Vec<&str> = chips.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names[..2], ["Left Silver", "Right Silver"]);
    assert_eq!(
        chips[2].1,
        vec![(BodySlot::LeftHand, 2), (BodySlot::RightHand, 1)]
    );
    assert_eq!(names[3], "Gold");
    assert_eq!(chips.len(), 4);
}
