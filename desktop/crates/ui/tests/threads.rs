//! Fils (GH66) : pastille et bouton des messages, panneau d'un fil, liste des fils. Rendu headless, sans réseau ; les requêtes et la
//! relation `m.thread` sont testées dans `matrix`.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{close_modal_and_open, open_main};
use domain::{EventId, EventState, EventVm, RoomId, ThreadBadge, ThreadVm, ThreadsUpdate, TimelineUpdate};
use gpui_kit::base::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{AppContext, Entity, Keystroke, TestAppContext, WindowHandle};
use ui::demo::ROOM_ID;
use ui::{MainEvent, MainView, RoomsState, EVENT_ROW_HEIGHT};

type Handle = WindowHandle<Root>;
type Log = Rc<RefCell<Vec<String>>>;

const ROOT: &str = "$racine";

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

/// Tape `text` dans le champ qui a le focus.
fn input(cx: &mut TestAppContext, handle: Handle, text: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input(text, cx);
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

fn draft(cx: &mut TestAppContext, handle: Handle, field: &'static str) -> String {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find_by_label(field).value().unwrap_or_default().to_owned()
    })
    .expect("fenêtre")
}

fn event(id: &str, own: bool, ts: u64, body: &str) -> EventVm {
    EventVm {
        id: EventId::from(format!("local-{id}").as_str()),
        sender_name: if own { "Moi" } else { "Bob" }.into(),
        sender_initials: "B".into(),
        sender_avatar: None,
        sender_id: if own { "@moi:x" } else { "@bob:x" }.into(),
        timestamp_ms: ts,
        time_label: "12:00".into(),
        body: body.into(),
        state: EventState::Normal,
        event_id: Some(EventId::from(id)),
        is_own: own,
        edited: false,
        read_by: Vec::new(),
        reply: None,
        mentions: Vec::new(),
        blocks: Vec::new(),
        media: None,
    }
}

fn events(events: Vec<EventVm>, at_start: Option<bool>) -> TimelineUpdate {
    TimelineUpdate::Events { room: RoomId::from(ROOM_ID), events, at_start }
}

fn apply(cx: &mut TestAppContext, view: &Entity<MainView>, update: TimelineUpdate) {
    cx.update(|cx| view.update(cx, |view, cx| view.apply_timeline(update, cx)));
    cx.run_until_parked();
}

fn apply_thread(cx: &mut TestAppContext, view: &Entity<MainView>, root: &str, update: TimelineUpdate) {
    cx.update(|cx| view.update(cx, |view, cx| view.apply_thread(&EventId::from(root), update, cx)));
    cx.run_until_parked();
}

fn badges(list: &[(&str, u32)]) -> TimelineUpdate {
    let threads = list.iter().map(|(root, replies)| (EventId::from(*root), ThreadBadge { replies: *replies, latest_sender: Some("Bob".into()) }));
    TimelineUpdate::Threads { room: RoomId::from(ROOM_ID), threads: threads.collect() }
}

/// Salon ouvert avec deux messages : `$racine` et `$autre` ; renvoie les événements émis, en texte.
fn open_room(cx: &mut TestAppContext) -> (Handle, Entity<MainView>, Log) {
    let (handle, view) = open_main(cx, false);
    cx.update(|cx| view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx)));
    click(cx, handle, "room-1");
    apply(cx, &view, events(vec![event(ROOT, false, 1, "origine"), event("$autre", false, 2, "autre")], Some(true)));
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
fn a_root_shows_its_replies_and_opens_its_thread(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    assert_eq!(label(cx, handle, "thread-0"), None);
    apply(cx, &view, badges(&[(ROOT, 2), ("$autre", 0)]));
    assert_eq!(label(cx, handle, "thread-0").as_deref(), Some("Fil : 2 réponses, dernière de Bob"));
    assert_eq!(label(cx, handle, "thread-1"), None, "toutes les réponses supprimées : plus de fil");
    let height = cx.update_window(handle.into(), |_, window, _| f32::from(window.find("event-0").bounds().size.height)).expect("fenêtre");
    assert!((height - EVENT_ROW_HEIGHT).abs() < 0.5, "la ligne garde sa hauteur : {height}");

    click(cx, handle, "thread-0");
    assert_eq!(last(&log), format!("OpenThread {{ room: RoomId(\"{ROOM_ID}\"), root: EventId(\"{ROOT}\") }}"));
    assert_eq!(label(cx, handle, "thread-root").as_deref(), Some("Bob : origine"), "déjà connue : affichée sans attendre");
    assert_eq!(label(cx, handle, "thread-status").as_deref(), Some("Chargement du fil…"));
}

#[gpui_kit::test]
fn any_message_can_start_a_thread(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    click(cx, handle, "reply-thread-1");
    assert!(last(&log).contains("$autre"));
    apply_thread(cx, &view, "$autre", events(vec![event("$autre", false, 2, "autre")], Some(true)));
    assert!(label(cx, handle, "thread-status").is_some_and(|text| text.contains("créera le fil")));
    // Le champ de réponse a le focus.
    input(cx, handle, "  première  ");
    key(cx, handle, "enter");
    assert_eq!(last(&log), "Thread(Send(\"première\"))");
    assert_eq!(draft(cx, handle, "Réponse dans le fil"), "");
    assert_eq!(draft(cx, handle, "Message"), "", "rien dans le champ du salon");
    let sent = log.borrow().len();
    key(cx, handle, "enter");
    assert_eq!(log.borrow().len(), sent, "une réponse vide ne part pas");
}

#[gpui_kit::test]
fn the_panel_shows_the_root_then_the_replies_and_marks_them_read(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    click(cx, handle, "reply-thread-0");
    apply_thread(cx, &view, "$autre", events(vec![event("$x", false, 9, "autre fil")], Some(true)));
    assert_eq!(label(cx, handle, "thread-event-0"), None, "réponse d'un autre fil : ignorée");

    // L'origine arrive avec la dernière page, et datée après une réponse.
    apply_thread(cx, &view, ROOT, events(vec![event("$2", true, 20, "deux")], Some(false)));
    assert!(log.borrow().iter().any(|event| event == "Thread(LoadOlder)"), "{:?}", log.borrow());
    apply_thread(cx, &view, ROOT, events(vec![event("$1", false, 5, "un"), event(ROOT, false, 7, "origine")], Some(true)));
    assert_eq!(label(cx, handle, "thread-root").as_deref(), Some("Bob : origine"));
    assert_eq!(label(cx, handle, "thread-event-0").as_deref(), Some("Bob : un"));
    assert_eq!(label(cx, handle, "thread-event-1").as_deref(), Some("Moi : deux"));
    assert_eq!(label(cx, handle, "thread-status").as_deref(), Some("2 réponses"));
    assert!(log.borrow().iter().any(|event| event == "Thread(MarkRead)"));
}

#[gpui_kit::test]
fn my_replies_can_be_edited_or_deleted_and_escape_goes_back_one_step_at_a_time(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    click(cx, handle, "reply-thread-0");
    let list = vec![event(ROOT, false, 1, "origine"), event("$1", false, 5, "un"), event("$2", true, 6, "deux")];
    apply_thread(cx, &view, ROOT, events(list, Some(true)));
    assert_eq!(label(cx, handle, "thread-event-0-edit"), None, "pas les messages des autres");
    click(cx, handle, "thread-event-1-edit");
    assert_eq!(draft(cx, handle, "Réponse dans le fil"), "deux");
    key(cx, handle, "escape");
    assert_eq!(label(cx, handle, "thread-edit-bar"), None);
    assert_eq!(draft(cx, handle, "Réponse dans le fil"), "");
    click(cx, handle, "thread-event-1-edit");
    input(cx, handle, "!");
    key(cx, handle, "enter");
    assert_eq!(last(&log), "Thread(Edit { event_id: EventId(\"$2\"), body: \"deux!\" })");

    click(cx, handle, "thread-event-1-delete");
    let before = log.borrow().len();
    click(cx, handle, "thread-delete-cancel");
    assert_eq!(log.borrow().len(), before, "rien sans confirmation");
    click(cx, handle, "thread-event-1-delete");
    click(cx, handle, "thread-delete-confirm");
    assert_eq!(last(&log), "Thread(Delete(EventId(\"$2\")))");

    key(cx, handle, "escape");
    assert_eq!(label(cx, handle, "thread-panel"), None);
    assert_eq!(last(&log), "CloseThread");
}

#[gpui_kit::test]
fn a_failure_keeps_the_text_and_can_be_retried(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    click(cx, handle, "reply-thread-0");
    let room = RoomId::from(ROOM_ID);
    apply_thread(cx, &view, ROOT, TimelineUpdate::Failed { room: room.clone(), message: "réseau".into() });
    assert_eq!(label(cx, handle, "thread-status").as_deref(), Some("Lecture du fil impossible : réseau"));
    input(cx, handle, "gardé");
    let before = log.borrow().len();
    key(cx, handle, "enter");
    // La fenêtre de test ajoute un saut de ligne quand Entrée ne vide pas le champ.
    assert_eq!((log.borrow().len(), draft(cx, handle, "Réponse dans le fil").trim_end()), (before, "gardé"), "fil non suivi : rien ne part");
    click(cx, handle, "thread-reload");
    assert!(last(&log).starts_with("OpenThread"));

    apply_thread(cx, &view, ROOT, events(vec![event(ROOT, false, 1, "origine")], Some(true)));
    click(cx, handle, "thread-send");
    assert_eq!(last(&log), "Thread(Send(\"gardé\"))");
    apply_thread(cx, &view, ROOT, TimelineUpdate::SendFailed { room, text: "gardé".into(), message: "Envoi impossible".into() });
    assert_eq!(label(cx, handle, "thread-error").as_deref(), Some("Envoi impossible"));
    assert_eq!(draft(cx, handle, "Réponse dans le fil"), "gardé");
}

fn thread(root: &str, preview: &str, replies: u32) -> ThreadVm {
    ThreadVm {
        root: EventId::from(root),
        sender_name: "Bob".into(),
        preview: preview.into(),
        time_label: "12:00".into(),
        badge: ThreadBadge { replies, latest_sender: Some("Alice".into()) },
        latest_time_label: "12:05".into(),
        latest_preview: "oui".into(),
        latest_ms: 1,
    }
}

fn apply_threads(cx: &mut TestAppContext, view: &Entity<MainView>, threads: Vec<ThreadVm>, complete: bool) {
    let update = ThreadsUpdate::List { room: RoomId::from(ROOM_ID), threads, complete };
    cx.update(|cx| view.update(cx, |view, cx| view.apply_threads(update, cx)));
    cx.run_until_parked();
}

#[gpui_kit::test]
fn the_list_of_threads_is_loaded_paged_refreshed_and_closed_with_the_room(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    click(cx, handle, "threads-toggle");
    assert_eq!(last(&log), format!("WatchThreads(Some(RoomId(\"{ROOM_ID}\")))"));
    assert_eq!(label(cx, handle, "threads-status").as_deref(), Some("Chargement des fils…"));
    apply_threads(cx, &view, vec![thread(ROOT, "origine", 2)], false);
    assert_eq!(label(cx, handle, "thread-row-0").as_deref(), Some("Bob : origine — 2 réponses"));
    click(cx, handle, "threads-more");
    assert_eq!(last(&log), "MoreThreads");
    apply_threads(cx, &view, vec![thread(ROOT, "origine", 2), thread("$vieux", "vieux", 1)], true);
    assert_eq!(label(cx, handle, "threads-more"), None);

    // Un fil naît pendant que la liste est ouverte : relue une fois.
    apply(cx, &view, badges(&[(ROOT, 2), ("$autre", 1)]));
    apply(cx, &view, badges(&[(ROOT, 2), ("$autre", 1)]));
    assert_eq!(log.borrow().iter().filter(|event| *event == "RefreshThreads").count(), 1);

    // Le fil prend la place de la liste, qui revient à sa fermeture.
    click(cx, handle, "thread-row-1");
    assert!(last(&log).contains("$vieux"));
    assert_eq!(label(cx, handle, "threads-list"), None);
    key(cx, handle, "escape");
    assert!(label(cx, handle, "threads-list").is_some());

    click(cx, handle, "thread-row-1");
    click(cx, handle, "room-2");
    assert_eq!((label(cx, handle, "thread-panel"), label(cx, handle, "threads-list")), (None, None));
    let log = log.borrow();
    assert!(log.iter().any(|event| event == "CloseThread") && log.iter().any(|event| event == "WatchThreads(None)"), "{log:?}");
}

#[gpui_kit::test]
fn an_empty_or_failed_list_says_so(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    click(cx, handle, "threads-toggle");
    apply_threads(cx, &view, Vec::new(), true);
    assert_eq!(label(cx, handle, "threads-status").as_deref(), Some("Aucun fil dans ce salon."));
    let failed = ThreadsUpdate::Failed { room: RoomId::from(ROOM_ID), message: "Serveur injoignable.".into() };
    cx.update(|cx| view.update(cx, |view, cx| view.apply_threads(failed, cx)));
    assert_eq!(label(cx, handle, "threads-status").as_deref(), Some("Impossible de charger les fils. Serveur injoignable."));
    click(cx, handle, "threads-more");
    assert_eq!(last(&log), "RefreshThreads");
    click(cx, handle, "threads-toggle");
    assert_eq!(label(cx, handle, "threads-list"), None);
}

#[gpui_kit::test]
fn the_demonstration_answers_on_the_spot(cx: &mut TestAppContext) {
    let (handle, _view) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");
    click(cx, handle, "threads-toggle");
    click(cx, handle, "thread-row-0");
    assert_eq!(label(cx, handle, "thread-status").as_deref(), Some("3 réponses"));
    input(cx, handle, "vu");
    key(cx, handle, "enter");
    assert_eq!(label(cx, handle, "thread-event-3").as_deref(), Some("Moi (démo) : vu"));
}
