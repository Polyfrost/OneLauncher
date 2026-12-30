use freya_testing::prelude::*;
use oneclient_polyplus::GroupKind;
use tokio::sync::mpsc;

use super::*;
use crate::hooks::use_provide_station;
use crate::state::AppState;

fn group(id: i32) -> ChatConversation {
    ChatConversation {
        id,
        kind: GroupKind::Group,
        name: Some(format!("group {id}")),
        members: Vec::new(),
        unread: false,
        preview: None,
        preview_sender: None,
        last_activity: None,
        special: false,
        awaiting_reply: false,
    }
}

fn friend(id: u128) -> Friend {
    Friend {
        player: Uuid::from_u128(id << 96),
        kind: oneclient_polyplus::RelationshipKind::Friend,
        since: chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z").expect("timestamp"),
        online: false,
    }
}

fn pane(start: PanelTab) -> impl IntoElement {
    let station = use_provide_station(AppState::default);
    use_hook(move || {
        let (pump, _) = mpsc::unbounded_channel();
        let (events, _) = oneclient_events::EventBus::channel();
        GlobalContexts::get().insert_context(Actions::new(station, pump, events));
    });
    let tab = use_state(|| start);
    let view = use_state(|| PanelView::List);

    rect()
        .width(Size::px(348.))
        .height(Size::px(600.))
        .child(ListPane {
            expanded: false,
            own_id: Uuid::nil(),
            conversations: (0..200).map(group).collect(),
            names: Arc::default(),
            special_target: false,
            loading: false,
            more: false,
            error: None,
            active: None,
            roster: ChatRoster {
                friends: (0x10000000..0x10000000 + 200).map(friend).collect(),
                ..ChatRoster::default()
            },
            tab,
            view,
        })
}

fn chats() -> Element {
    pane(PanelTab::Chats).into_element()
}

fn groups() -> Element {
    pane(PanelTab::Groups).into_element()
}

fn friends() -> Element {
    pane(PanelTab::Friends).into_element()
}

fn mounted(test: &TestingRunner, text: &str) -> bool {
    test.find(|_, element| Label::try_downcast(element).filter(|label| label.text.as_ref() == text))
        .is_some()
}

fn launch_test_settled(app: fn() -> Element) -> TestingRunner {
    let mut test = launch_test(app);
    for _ in 0..4 {
        test.sync_and_update();
    }
    test
}

#[test]
fn only_the_visible_chats_are_mounted() {
    let test = launch_test_settled(chats);
    assert!(mounted(&test, "group 0"));
    assert!(!mounted(&test, "group 199"));
}

#[test]
fn only_the_visible_groups_are_mounted() {
    let test = launch_test_settled(groups);
    assert!(mounted(&test, "group 0"));
    assert!(!mounted(&test, "group 199"));
}

#[test]
fn only_the_visible_friends_are_mounted() {
    let test = launch_test_settled(friends);
    assert!(mounted(&test, "10000000"));
    assert!(!mounted(&test, "100000c7"));
}

#[test]
fn a_search_matches_resolved_names_and_keeps_unknown_players() {
    let own = Uuid::from_u128(1);
    let alice = Uuid::from_u128(2);
    let stranger = Uuid::from_u128(3);
    let direct = |player: Uuid| ChatConversation {
        kind: GroupKind::Dm,
        name: None,
        members: vec![own, player],
        ..group(1)
    };
    let names = HashMap::from([(alice, "Alice".to_string())]);

    assert!(chat_matches(&direct(alice), own, &names, "ali"));
    assert!(!chat_matches(&direct(alice), own, &names, "bob"));
    assert!(chat_matches(&direct(stranger), own, &names, "bob"));
    assert!(chat_matches(&group(5), own, &names, "group 5"));
    assert!(!chat_matches(&group(5), own, &names, "bob"));
}
