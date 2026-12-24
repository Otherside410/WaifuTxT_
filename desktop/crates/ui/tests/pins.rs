//! Messages épinglés (GH67) : bouton des messages selon les droits, panneau, retour au message. Rendu headless, sans réseau ; la lecture
//! et l'écriture de `m.room.pinned_events` sont testées dans `matrix`.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{close_modal_and_open, open_main, rendered_rows};
use domain::{EventId, EventState, EventVm, PinnedContent, PinnedVm, PinsUpdate, RoomId, TimelineUpdate};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Entity, TestAppContext, WindowHandle};
use ui::demo::ROOM_ID;
use ui::{MainEvent, MainView, RoomsState};

type Handle = WindowHandle<Root>;
type Log = Rc<RefCell<Vec<String>>>;

fn click(cx: &mut TestAppContext, handle: Handle, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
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

fn event(id: &str, body: &str, state: EventState) -> EventVm {
    EventVm {
        id: EventId::from(format!("local-{id}").as_str()),
        sender_name: "Bob".into(),
        sender_initials: "B".into(),
        sender_avatar: None,
        sender_id: "@bob:x".into(),
        // `$m130` date de 130 ; les autres viennent après.
        timestamp_ms: id.trim_start_matches("$m").parse().unwrap_or(1000),
        time_label: "12:00".into(),
        body: body.into(),
        state,
        event_id: Some(EventId::from(id)),
        is_own: false,
        edited: false,
        read_by: Vec::new(),
        reply: None,
        mentions: Vec::new(),
        blocks: Vec::new(),
        media: None,
    }
}

fn timeline(cx: &mut TestAppContext, view: &Entity<MainView>, ids: &[&str], at_start: bool) {
    let events = ids.iter().map(|id| event(id, id, EventState::Normal)).collect();
    let update = TimelineUpdate::Events { room: RoomId::from(ROOM_ID), events, at_start: Some(at_start) };
    cx.update(|cx| view.update(cx, |view, cx| view.apply_timeline(update, cx)));
    cx.run_until_parked();
}

fn pins(cx: &mut TestAppContext, view: &Entity<MainView>, update: PinsUpdate) {
    cx.update(|cx| view.update(cx, |view, cx| view.apply_pins(update, cx)));
    cx.run_until_parked();
}

fn state(pinned: &[&str], can_pin: bool) -> PinsUpdate {
    PinsUpdate::State { room: RoomId::from(ROOM_ID), pinned: pinned.iter().copied().map(EventId::from).collect(), can_pin }
}

fn line(id: &str, content: PinnedContent) -> PinnedVm {
    PinnedVm { event_id: id.into(), date_label: "Hier 12:00".into(), content }
}

fn found(id: &str) -> PinnedVm {
    line(id, PinnedContent::Message(Box::new(event(id, id, EventState::Normal))))
}

fn messages(messages: Vec<PinnedVm>) -> PinsUpdate {
    PinsUpdate::Messages { room: RoomId::from(ROOM_ID), messages }
}

/// Salon ouvert avec `$a` et `$b` ; renvoie les événements émis, en texte.
fn open_room(cx: &mut TestAppContext, at_start: bool) -> (Handle, Entity<MainView>, Log) {
    let (handle, view) = open_main(cx, false);
    cx.update(|cx| view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx)));
    click(cx, handle, "room-1");
    timeline(cx, &view, &["$a", "$b"], at_start);
    let log = Log::default();
    let sink = Rc::clone(&log);
    cx.update(|cx| cx.subscribe(&view, move |_, event: &MainEvent, _| sink.borrow_mut().push(format!("{event:?}"))).detach());
    cx.run_until_parked();
    (handle, view, log)
}

fn last(log: &Log) -> String {
    log.borrow().last().cloned().unwrap_or_default()
}

#[gpui_kit::test]
fn the_pin_button_follows_my_rights_and_the_list(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx, true);
    assert_eq!(label(cx, handle, "pin-0"), None, "droits pas encore connus");
    pins(cx, &view, state(&["$b"], false));
    assert_eq!(label(cx, handle, "pin-0"), None);
    pins(cx, &view, state(&["$b"], true));
    assert_eq!(label(cx, handle, "pin-0").as_deref(), Some("Épingler"));
    assert_eq!(label(cx, handle, "pin-1").as_deref(), Some("Désépingler"));
    click(cx, handle, "pin-0");
    assert_eq!(last(&log), r#"Pins(Pin(EventId("$a")))"#);
    assert_eq!(label(cx, handle, "pin-0").as_deref(), Some("Épingler"), "rien ne change avant l'accord du serveur");
    click(cx, handle, "pin-1");
    assert_eq!(last(&log), r#"Pins(Unpin(EventId("$b")))"#);
    pins(cx, &view, PinsUpdate::Failed { room: RoomId::from(ROOM_ID), message: "Épinglage impossible : refus.".into() });
    assert!(label(cx, handle, "composer-notice").is_some());
}

#[gpui_kit::test]
fn the_panel_lists_pins_and_greys_the_lost_ones(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx, true);
    pins(cx, &view, state(&["$b", "$perdu", "$panne"], true));
    assert_eq!(label(cx, handle, "pins-toggle").as_deref(), Some("Épinglés (3)"));
    click(cx, handle, "pins-toggle");
    assert_eq!(last(&log), "Pins(Open)");
    assert_eq!(label(cx, handle, "pins-status").as_deref(), Some("Chargement des messages épinglés…"));
    pins(cx, &view, messages(vec![found("$b"), line("$perdu", PinnedContent::Missing), line("$panne", PinnedContent::Unavailable)]));
    assert_eq!(label(cx, handle, "pins-status"), None);
    assert_eq!(label(cx, handle, "pinned-0").as_deref(), Some("Bob : $b"));
    assert_eq!(label(cx, handle, "pinned-1").as_deref(), Some("Message introuvable"));
    assert_eq!(label(cx, handle, "pinned-2").as_deref(), Some("Message non chargé : serveur injoignable"));
    let sent = log.borrow().len();
    click(cx, handle, "pinned-1");
    assert_eq!(log.borrow().len(), sent, "rien à retrouver");
    click(cx, handle, "unpin-1");
    assert_eq!(last(&log), r#"Pins(Unpin(EventId("$perdu")))"#, "un message perdu peut être désépinglé");
    pins(cx, &view, state(&["$b"], false));
    assert_eq!(label(cx, handle, "unpin-0"), None);
    pins(cx, &view, state(&[], false));
    pins(cx, &view, messages(Vec::new()));
    assert_eq!(label(cx, handle, "pins-status").as_deref(), Some("Aucun message épinglé."));
    click(cx, handle, "pins-toggle");
    assert_eq!(last(&log), "Pins(Close)");
    assert_eq!(label(cx, handle, "pins-panel"), None);
}

#[gpui_kit::test]
fn another_room_never_shows_these_pins(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx, true);
    pins(cx, &view, state(&["$b"], true));
    click(cx, handle, "pins-toggle");
    pins(cx, &view, messages(vec![found("$b")]));
    click(cx, handle, "room-2");
    assert_eq!(last(&log), "Pins(Open)", "le panneau reste ouvert, sur le nouveau salon");
    pins(cx, &view, state(&["$b"], true));
    pins(cx, &view, messages(vec![found("$b")]));
    assert_eq!(label(cx, handle, "pins-toggle").as_deref(), Some("Épinglés"));
    assert_eq!(label(cx, handle, "pinned-0"), None);
}

#[gpui_kit::test]
fn a_pin_leads_to_its_message_even_on_an_older_page(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx, false);
    let page = |numbers: std::ops::Range<u32>| numbers.map(|n| format!("$m{n}")).collect::<Vec<_>>();
    let show = |cx: &mut TestAppContext, ids: &[String], at_start| timeline(cx, &view, &ids.iter().map(String::as_str).collect::<Vec<_>>(), at_start);
    let visible = |cx: &mut TestAppContext, index: usize| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.render_frame(cx);
            rendered_rows(window).contains(&index)
        })
        .expect("fenêtre")
    };
    let older = || log.borrow().iter().filter(|event| event.starts_with("LoadOlder")).count();
    show(cx, &page(100..200), false);
    pins(cx, &view, state(&["$m130", "$m50", "$absent"], true));
    click(cx, handle, "pins-toggle");
    pins(cx, &view, messages(vec![found("$m130"), found("$m50"), found("$absent")]));
    assert!(!visible(cx, 30) && visible(cx, 101), "la conversation s'ouvre en bas");
    click(cx, handle, "pinned-0");
    assert!(visible(cx, 30));
    assert_eq!(older(), 0, "déjà chargé");
    click(cx, handle, "pinned-1");
    assert_eq!(older(), 1, "absent de la page affichée : on remonte");
    show(cx, &page(40..200), false);
    assert!(visible(cx, 10));
    assert_eq!((older(), label(cx, handle, "composer-notice")), (1, None));
    click(cx, handle, "pinned-2");
    assert_eq!(older(), 2);
    show(cx, &page(0..200), true);
    assert_eq!(older(), 2, "début atteint");
    assert!(label(cx, handle, "composer-notice").is_some(), "introuvable : on le dit");
}

#[gpui_kit::test]
fn the_demo_pins_and_unpins(cx: &mut TestAppContext) {
    let (handle, _) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");
    assert_eq!(label(cx, handle, "pins-toggle").as_deref(), Some("Épinglés (3)"));
    click(cx, handle, "pins-toggle");
    assert_eq!(label(cx, handle, "pinned-2").as_deref(), Some("Message introuvable"));
    click(cx, handle, "unpin-2");
    assert_eq!(label(cx, handle, "pins-toggle").as_deref(), Some("Épinglés (2)"));
    assert_eq!(label(cx, handle, "pinned-2"), None);
}
