//! Panneau des membres et carte de profil (GH64). Rendu headless, sans réseau ; le chargement est testé dans `matrix`.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{close_modal_and_open, open_main};
use domain::{
    avatar_key, EventState, EventVm, MediaPayload, MemberCardVm, MemberRole, MembersStatus, MembersUpdate, Presence, RoomId, RoomMemberVm,
    TimelineUpdate, UserId,
};
use gpui_kit::base::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{AppContext, Entity, Keystroke, TestAppContext, WindowHandle};
use ui::demo::{DM_ID, ROOM_ID};
use ui::{MainEvent, MainView, RoomsState};

type Handle = WindowHandle<Root>;
type Log = Rc<RefCell<Vec<String>>>;

const PHOTO: &str = "mxc://x/bob";

fn click(cx: &mut TestAppContext, handle: Handle, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
}

fn key(cx: &mut TestAppContext, handle: Handle, keys: &'static str) {
    let key = Keystroke::parse(keys).expect("touche");
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_keystroke(key, cx);
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
}

fn label(cx: &mut TestAppContext, handle: Handle, id: &'static str) -> Option<String> {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|found| found.label().unwrap_or_default().to_owned())
    })
    .expect("fenêtre")
}

fn draft(cx: &mut TestAppContext, handle: Handle) -> String {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find_by_label("Message").value().unwrap_or_default().to_owned()
    })
    .expect("fenêtre")
}

fn member(id: &str, name: &str, role: MemberRole) -> RoomMemberVm {
    let avatar = (id == "@bob:x").then(|| PHOTO.to_owned());
    RoomMemberVm { user_id: UserId::from(id), name: name.into(), avatar, role }
}

fn list(room: &str, status: MembersStatus) -> MembersUpdate {
    MembersUpdate::List {
        room: RoomId::from(room),
        members: vec![
            member("@test:local", "Moi", MemberRole::Admin),
            member("@bob:x", "Bob", MemberRole::Member),
            member("@carol:x", "Carol", MemberRole::Member),
        ],
        presences: vec![(UserId::from("@carol:x"), Presence::Online)],
        status,
    }
}

fn apply(cx: &mut TestAppContext, view: &Entity<MainView>, update: MembersUpdate) {
    cx.update(|cx| view.update(cx, |view, cx| view.apply_members(update, cx)));
    cx.run_until_parked();
}

/// Salon « général » ouvert, mode réel sans client ; renvoie les événements émis, en texte.
fn open_room(cx: &mut TestAppContext) -> (Handle, Entity<MainView>, Log) {
    let (handle, view) = open_main(cx, false);
    let log = Log::default();
    let sink = Rc::clone(&log);
    cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &MainEvent, _| sink.borrow_mut().push(format!("{event:?}"))).detach();
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx));
    });
    click(cx, handle, "room-1");
    let event = EventVm {
        id: "$1".into(),
        sender_name: "Bob".into(),
        sender_initials: "B".into(),
        sender_avatar: None,
        sender_id: "@bob:x".into(),
        timestamp_ms: 1,
        time_label: "00:00".into(),
        body: "salut".into(),
        state: EventState::Normal,
        event_id: None,
        is_own: false,
        edited: false,
        read_by: Vec::new(),
        reply: None,
        mentions: Vec::new(),
        blocks: Vec::new(),
        media: None,
    };
    let events = TimelineUpdate::Events { room: RoomId::from(ROOM_ID), events: vec![event], at_start: Some(true) };
    cx.update(|cx| view.update(cx, |view, cx| view.apply_timeline(events, cx)));
    cx.run_until_parked();
    (handle, view, log)
}

fn count(log: &Log, prefix: &str) -> usize {
    log.borrow().iter().filter(|event| event.starts_with(prefix)).count()
}

#[gpui_kit::test]
fn the_panel_follows_the_open_room_and_is_toggled_by_its_button_or_the_keyboard(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    let watched = |room: &str| format!("WatchMembers(Some(RoomId(\"{room}\")))");
    assert_eq!(count(&log, &watched(ROOM_ID)), 1, "ouvert d'office sur une grande fenêtre : {:?}", log.borrow());
    apply(cx, &view, list(ROOM_ID, MembersStatus::Complete));
    assert_eq!(label(cx, handle, "members-panel").as_deref(), Some("Membres — 3"));

    click(cx, handle, "members-toggle");
    assert_eq!(label(cx, handle, "members-panel"), None);
    assert_eq!(log.borrow().last().map(String::as_str), Some("WatchMembers(None)"), "plus rien à suivre");
    click(cx, handle, "composer");
    key(cx, handle, "ctrl-shift-m");
    assert_eq!(count(&log, &watched(ROOM_ID)), 2, "même depuis le champ de message");
    assert_eq!(draft(cx, handle), "");

    click(cx, handle, "room-2");
    assert_eq!(count(&log, &watched(DM_ID)), 1);
    apply(cx, &view, list(ROOM_ID, MembersStatus::Complete));
    assert_eq!(label(cx, handle, "members-panel").as_deref(), Some("Membres — 0"), "une réponse de l'ancien salon est ignorée");
}

#[gpui_kit::test]
fn rows_are_sorted_and_follow_presence(cx: &mut TestAppContext) {
    let (handle, view, _log) = open_room(cx);
    apply(cx, &view, list(ROOM_ID, MembersStatus::Complete));
    let rows = |cx: &mut TestAppContext| {
        ["member-0", "member-1", "member-2", "member-3", "member-4"].map(|id| label(cx, handle, id).unwrap_or_default())
    };
    assert_eq!(rows(cx), ["Admins — 1", "Moi", "Membres — 1 en ligne", "Carol (en ligne)", "Bob"]);
    cx.update(|cx| view.update(cx, |view, cx| {
        view.apply_presence("@bob:x", Presence::Online, cx);
        view.apply_presence("@carol:x", Presence::Offline, cx);
    }));
    assert_eq!(rows(cx)[3..], ["Bob (en ligne)", "Carol (hors ligne)"]);
    // La liste relit une présence plus ancienne dans le store : celle reçue en direct reste.
    apply(cx, &view, list(ROOM_ID, MembersStatus::Complete));
    assert_eq!(rows(cx)[4], "Carol (hors ligne)");
}

#[gpui_kit::test]
fn loading_and_errors_are_announced_above_the_known_members(cx: &mut TestAppContext) {
    let (handle, view, _log) = open_room(cx);
    apply(cx, &view, list(ROOM_ID, MembersStatus::Loading));
    assert_eq!(label(cx, handle, "members-status").as_deref(), Some("Chargement de la liste complète…"));
    apply(cx, &view, list(ROOM_ID, MembersStatus::Partial("Serveur injoignable.".into())));
    assert_eq!(label(cx, handle, "members-status").as_deref(), Some("Liste peut-être incomplète. Serveur injoignable."));
    assert!(label(cx, handle, "member-1").is_some());
    apply(cx, &view, list(ROOM_ID, MembersStatus::Complete));
    assert_eq!(label(cx, handle, "members-status"), None);
}

#[gpui_kit::test]
fn photos_of_visible_members_are_asked_for_once(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    apply(cx, &view, list(ROOM_ID, MembersStatus::Loading));
    label(cx, handle, "member-1");
    apply(cx, &view, list(ROOM_ID, MembersStatus::Complete));
    label(cx, handle, "member-1");
    assert_eq!(count(&log, &format!("LoadMemberAvatars([\"{PHOTO}\"])")), 1);
    let (_, payload) = ui::demo::demo_avatar_payload();
    apply(cx, &view, MembersUpdate::Avatar { room: RoomId::from(ROOM_ID), key: avatar_key(PHOTO), payload });
    apply(cx, &view, MembersUpdate::Avatar { room: RoomId::from(ROOM_ID), key: "autre".into(), payload: MediaPayload::Failed("x".into()) });
    assert!(label(cx, handle, "member-1").is_some());
}

#[gpui_kit::test]
fn a_card_shows_the_member_and_closes_with_escape(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    apply(cx, &view, list(ROOM_ID, MembersStatus::Complete));
    click(cx, handle, "member-3");
    assert_eq!(label(cx, handle, "member-card").as_deref(), Some("Carol @carol:x Membre · en ligne"));
    assert_eq!(count(&log, "LoadMemberCard(UserId(\"@carol:x\"))"), 1);
    let MediaPayload::Ready(banner) = ui::demo::demo_avatar_payload().1 else { panic!("image") };
    let details = MemberCardVm { status: Some("Pause".into()), bio: Some("Salut".into()), banner: Some(banner) };
    let send = |cx: &mut TestAppContext, user: &str, details: &MemberCardVm| {
        cx.update(|cx| view.update(cx, |view, cx| view.apply_member_card(&UserId::from(user), details.clone(), cx)));
    };
    send(cx, "@bob:x", &details);
    assert_eq!(label(cx, handle, "member-card-bio"), None, "réponse pour une autre carte");
    send(cx, "@carol:x", &details);
    assert_eq!(label(cx, handle, "member-card-bio").as_deref(), Some("Salut"));
    assert_eq!(label(cx, handle, "member-card-status").as_deref(), Some("Pause"));
    assert!(label(cx, handle, "member-card-banner").is_some());
    key(cx, handle, "escape");
    assert_eq!(label(cx, handle, "member-card"), None);

    click(cx, handle, "member-1");
    assert!(label(cx, handle, "member-mention").is_some());
    assert_eq!(label(cx, handle, "member-direct"), None, "pas de message à soi-même");
}

#[gpui_kit::test]
fn a_private_message_is_requested_once_and_opens_its_room(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    apply(cx, &view, list(ROOM_ID, MembersStatus::Complete));
    let carol = UserId::from("@carol:x");
    let finish = |cx: &mut TestAppContext, result: Result<RoomId, String>| {
        cx.update(|cx| view.update(cx, |view, cx| view.finish_direct(&carol, result, cx)));
        cx.run_until_parked();
        cx.update(|cx| view.read(cx).selected().map(ToString::to_string)).expect("salon")
    };
    click(cx, handle, "member-3");
    click(cx, handle, "member-direct");
    click(cx, handle, "member-direct");
    assert_eq!(count(&log, "OpenDirect(UserId(\"@carol:x\"))"), 1);
    assert_eq!(finish(cx, Err("Serveur injoignable.".into())), ROOM_ID);
    assert_eq!(label(cx, handle, "member-card-error").as_deref(), Some("Serveur injoignable."));

    click(cx, handle, "member-direct");
    key(cx, handle, "escape");
    assert_eq!(finish(cx, Ok(RoomId::from(DM_ID))), ROOM_ID, "carte fermée : on reste où l'on est");
    click(cx, handle, "member-3");
    click(cx, handle, "member-direct");
    assert_eq!(finish(cx, Ok(RoomId::from(DM_ID))), DM_ID);
    assert_eq!(label(cx, handle, "member-card"), None);
}

#[gpui_kit::test]
fn a_mention_goes_where_the_cursor_is(cx: &mut TestAppContext) {
    let (handle, view, _log) = open_room(cx);
    apply(cx, &view, list(ROOM_ID, MembersStatus::Complete));
    click(cx, handle, "composer");
    cx.update_window(handle.into(), |_, window, cx| window.input("salut ça va", cx)).expect("fenêtre");
    for _ in 0.." ça va".chars().count() {
        key(cx, handle, "left");
    }
    click(cx, handle, "member-3");
    click(cx, handle, "member-mention");
    assert_eq!(draft(cx, handle), "salut @carol:x  ça va");
    assert_eq!(label(cx, handle, "member-card"), None);
    // Le champ a repris le focus, curseur après la mention.
    cx.update_window(handle.into(), |_, window, cx| window.input("!", cx)).expect("fenêtre");
    assert_eq!(draft(cx, handle), "salut @carol:x ! ça va");
}

#[gpui_kit::test]
fn the_demonstration_contacts_nobody(cx: &mut TestAppContext) {
    let (handle, view) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");
    assert_eq!(label(cx, handle, "members-panel").as_deref(), Some("Membres — 4"));
    click(cx, handle, "member-3");
    click(cx, handle, "member-direct");
    assert!(label(cx, handle, "member-card-error").is_some_and(|text| text.contains("démonstration")));
    key(cx, handle, "escape");
    click(cx, handle, "member-1");
    click(cx, handle, "member-direct");
    assert_eq!(cx.update(|cx| view.read(cx).selected().map(ToString::to_string)).as_deref(), Some(DM_ID));
}
