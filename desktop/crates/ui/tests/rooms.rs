//! Gestion des salons (GH59) : rail des espaces, sections, invitations, fenêtres (confirmation, annulation, erreur) et commandes
//! émises. Rendu headless, aucun réseau ; les requêtes envoyées au serveur sont testées dans `matrix` (`room_commands.rs`).

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::open_main;
use domain::{EventId, EventState, EventVm, RoomCommand, RoomId, RoomKind, RoomOutcome, RoomVm, TimelineUpdate, UserId};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Entity, Keystroke, TestAppContext, WindowHandle};
use ui::demo::{demo_organized_rooms, ROOM_ID, SPACE_ID};
use ui::{MainEvent, MainView, RoomsState};

type Handle = WindowHandle<Root>;
type Log = Rc<RefCell<Vec<RoomCommand>>>;

/// Mode réel (sans client), avec les salons rangés de la démonstration ; renvoie les commandes de salon émises.
fn open(cx: &mut TestAppContext) -> (Handle, Entity<MainView>, Log) {
    let (handle, view) = open_main(cx, false);
    let log: Log = Rc::default();
    let sink = Rc::clone(&log);
    cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &MainEvent, _| {
            if let MainEvent::Room(command) = event {
                sink.borrow_mut().push(command.clone());
            }
        })
        .detach();
    });
    set_rooms(cx, handle, &view, demo_organized_rooms());
    (handle, view, log)
}

fn update(cx: &mut TestAppContext, handle: Handle, view: &Entity<MainView>, f: impl FnOnce(&mut MainView, &mut gpui_kit::Context<MainView>)) {
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, f);
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
}

fn set_rooms(cx: &mut TestAppContext, handle: Handle, view: &Entity<MainView>, rooms: Vec<RoomVm>) {
    update(cx, handle, view, |view, cx| view.set_rooms(RoomsState::Ready(rooms), cx));
}

fn finish(cx: &mut TestAppContext, handle: Handle, view: &Entity<MainView>, command: RoomCommand, result: Result<RoomOutcome, String>) {
    update(cx, handle, view, |view, cx| view.finish_room_command(&command, result, cx));
}

fn click(cx: &mut TestAppContext, handle: Handle, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| window.click(id, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn type_text(cx: &mut TestAppContext, handle: Handle, text: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| window.input(text, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn key(cx: &mut TestAppContext, handle: Handle, key: &'static str) {
    let key = Keystroke::parse(key).expect("touche");
    cx.update_window(handle.into(), |_, window, cx| window.dispatch_keystroke(key, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn label(cx: &mut TestAppContext, handle: Handle, id: &'static str) -> Option<String> {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|found| found.label().unwrap_or_default().to_owned())
    })
    .expect("fenêtre")
}

fn shown(cx: &mut TestAppContext, handle: Handle, id: &'static str) -> bool {
    label(cx, handle, id).is_some()
}

fn room(id: &str) -> RoomId {
    RoomId::from(id)
}

/// Positions dans `demo_organized_rooms` : 0 espace, 1 général, 2 DM, 3 sous-espace, 4 design, 5 voisins, 6 et 7 invitations.
#[gpui_kit::test]
fn the_rail_switches_between_home_and_a_space(cx: &mut TestAppContext) {
    let (handle, _view, _log) = open(cx);
    assert_eq!(label(cx, handle, "rail-home").as_deref(), Some("Messages directs, 1 non lus, 1 invitation(s) [sélectionné]"));
    assert_eq!(label(cx, handle, "space-0").as_deref(), Some("Démo Serveur, 15 non lus, 1 invitation(s)"));
    assert!(!shown(cx, handle, "space-3"), "un sous-espace n'est pas dans le rail");
    for (id, visible) in [("room-1", false), ("room-2", true), ("room-4", false), ("room-5", true), ("invite-6", false), ("invite-7", true)] {
        assert_eq!(shown(cx, handle, id), visible, "accueil : {id}");
    }

    click(cx, handle, "space-0");
    assert_eq!(label(cx, handle, "space-heading").as_deref(), Some("Démo Serveur"));
    for (id, visible) in [("room-1", true), ("room-2", false), ("room-4", true), ("room-5", false), ("invite-6", true), ("invite-7", false)] {
        assert_eq!(shown(cx, handle, id), visible, "espace : {id}");
    }
    click(cx, handle, "rail-home");
    assert!(shown(cx, handle, "room-5"));
}

#[gpui_kit::test]
fn a_space_that_disappears_brings_back_the_home_list(cx: &mut TestAppContext) {
    let (handle, view, _log) = open(cx);
    click(cx, handle, "space-0");
    set_rooms(cx, handle, &view, demo_organized_rooms().split_off(1));
    assert_eq!(label(cx, handle, "space-heading").as_deref(), Some("Messages"));
}

#[gpui_kit::test]
fn a_room_is_created_in_the_selected_space_only_with_the_right_to(cx: &mut TestAppContext) {
    let (handle, view, log) = open(cx);
    assert!(!shown(cx, handle, "room-create"), "pas d'espace choisi");
    click(cx, handle, "space-0");
    click(cx, handle, "room-create");
    assert!(label(cx, handle, "room-dialog").unwrap_or_default().contains("« Démo Serveur »"));
    click(cx, handle, "room-dialog-confirm");
    assert_eq!(label(cx, handle, "room-dialog-error").as_deref(), Some("Le nom est requis."));
    assert!(log.borrow().is_empty());

    click(cx, handle, "room-dialog-input");
    type_text(cx, handle, "dessins");
    click(cx, handle, "room-dialog-public");
    click(cx, handle, "room-dialog-confirm");
    let command = RoomCommand::CreateRoom { name: "dessins".into(), public: true, space: room(SPACE_ID) };
    assert_eq!(log.borrow().as_slice(), std::slice::from_ref(&command));
    key(cx, handle, "escape");
    assert!(shown(cx, handle, "room-dialog"), "la fenêtre reste ouverte pendant la création");

    let mut rooms = demo_organized_rooms();
    rooms.push(RoomVm::new(room("!neuf:demo"), "dessins", RoomKind::Room, 0));
    let outcome = RoomOutcome { open: Some(room("!neuf:demo")), rooms, warning: Some("pas rattaché".into()) };
    finish(cx, handle, &view, command, Ok(outcome));
    assert!(!shown(cx, handle, "room-dialog"));
    assert_eq!(label(cx, handle, "timeline-header").as_deref(), Some("dessins"), "le salon créé est ouvert");
    assert_eq!(label(cx, handle, "composer-notice").as_deref(), Some("pas rattaché"));

    let mut rooms = demo_organized_rooms();
    rooms[0].can_add_rooms = false;
    set_rooms(cx, handle, &view, rooms);
    assert!(!shown(cx, handle, "room-create"), "sans le droit, pas de bouton");
}

#[gpui_kit::test]
fn a_created_space_becomes_the_selected_one(cx: &mut TestAppContext) {
    let (handle, view, log) = open(cx);
    click(cx, handle, "space-create");
    type_text(cx, handle, "Club");
    key(cx, handle, "enter");
    let command = RoomCommand::CreateSpace { name: "Club".into(), public: false };
    assert_eq!(log.borrow().as_slice(), std::slice::from_ref(&command), "Entrée valide ; privé par défaut");
    let mut rooms = demo_organized_rooms();
    rooms.push(RoomVm::new(room("!club:demo"), "Club", RoomKind::Space, 0));
    finish(cx, handle, &view, command, Ok(RoomOutcome { open: Some(room("!club:demo")), rooms, warning: None }));
    assert_eq!(label(cx, handle, "space-heading").as_deref(), Some("Club"));
    assert!(!shown(cx, handle, "timeline-header"), "un espace ne s'ouvre pas comme un salon");
}

#[gpui_kit::test]
fn leaving_a_room_requires_a_confirmation(cx: &mut TestAppContext) {
    let (handle, view, log) = open(cx);
    click(cx, handle, "space-0");
    click(cx, handle, "room-1");
    click(cx, handle, "room-leave");
    assert!(label(cx, handle, "room-dialog").unwrap_or_default().contains("Quitter « général » ?"));
    assert!(!shown(cx, handle, "room-dialog-input"));
    click(cx, handle, "room-dialog-cancel");
    assert!(!shown(cx, handle, "room-dialog"));
    click(cx, handle, "room-leave");
    key(cx, handle, "escape");
    assert!(!shown(cx, handle, "room-dialog"), "Échap annule aussi");
    assert!(log.borrow().is_empty(), "rien n'est envoyé sans confirmation");

    click(cx, handle, "room-leave");
    click(cx, handle, "room-dialog-confirm");
    let command = RoomCommand::Leave(room(ROOM_ID));
    assert_eq!(log.borrow().as_slice(), std::slice::from_ref(&command));
    let mut rooms = demo_organized_rooms();
    rooms.remove(1);
    finish(cx, handle, &view, command, Ok(RoomOutcome { rooms, ..RoomOutcome::default() }));
    assert!(!shown(cx, handle, "room-dialog"));
    assert!(shown(cx, handle, "timeline-placeholder"), "le salon quitté n'est plus affiché");
}

#[gpui_kit::test]
fn renaming_starts_from_the_current_name_and_a_refusal_keeps_the_text(cx: &mut TestAppContext) {
    let (handle, view, log) = open(cx);
    click(cx, handle, "room-2");
    assert!(!shown(cx, handle, "room-rename"), "pas le droit de renommer ce salon");
    click(cx, handle, "space-0");
    click(cx, handle, "room-1");
    click(cx, handle, "room-rename");
    click(cx, handle, "room-dialog-confirm");
    assert_eq!(label(cx, handle, "room-dialog-error").as_deref(), Some("C'est déjà son nom."));
    key(cx, handle, "ctrl-a");
    type_text(cx, handle, "accueil");
    click(cx, handle, "room-dialog-confirm");
    let command = RoomCommand::Rename { room: room(ROOM_ID), name: "accueil".into() };
    assert_eq!(log.borrow().as_slice(), std::slice::from_ref(&command));

    finish(cx, handle, &view, command.clone(), Err("pas les droits".into()));
    assert_eq!(label(cx, handle, "room-dialog-error").as_deref(), Some("pas les droits"));
    click(cx, handle, "room-dialog-confirm");
    assert_eq!(*log.borrow(), [command.clone(), command], "la saisie est gardée : on peut réessayer");
}

#[gpui_kit::test]
fn an_invitation_is_answered_once_and_an_accepted_room_is_opened(cx: &mut TestAppContext) {
    let (handle, view, log) = open(cx);
    assert_eq!(label(cx, handle, "invite-7").as_deref(), Some("Bob Demo (Message direct · invité par Bob Demo)"));
    click(cx, handle, "invite-accept-7");
    click(cx, handle, "invite-accept-7");
    click(cx, handle, "invite-decline-7");
    let command = RoomCommand::AcceptInvite(room("!demo-invite-dm:demo"));
    assert_eq!(log.borrow().as_slice(), std::slice::from_ref(&command), "boutons désactivés pendant la réponse");

    finish(cx, handle, &view, command.clone(), Err("réseau coupé".into()));
    assert_eq!(label(cx, handle, "composer-notice").as_deref(), Some("réseau coupé"));
    click(cx, handle, "invite-accept-7");
    let mut rooms = demo_organized_rooms();
    rooms[7].invite = None;
    finish(cx, handle, &view, command, Ok(RoomOutcome { open: Some(room("!demo-invite-dm:demo")), rooms, warning: None }));
    assert!(!shown(cx, handle, "invite-7") && shown(cx, handle, "room-7"));
    assert_eq!(label(cx, handle, "timeline-header").as_deref(), Some("Bob Demo"));

    click(cx, handle, "space-0");
    click(cx, handle, "invite-decline-6");
    assert_eq!(log.borrow().last(), Some(&RoomCommand::DeclineInvite(room("!demo-invite:demo"))));
}

#[gpui_kit::test]
fn marking_all_read_clears_the_badges_until_newer_messages_arrive(cx: &mut TestAppContext) {
    let (handle, view, log) = open(cx);
    click(cx, handle, "space-0");
    click(cx, handle, "mark-all-read");
    let command = RoomCommand::MarkRead(vec![room(ROOM_ID), room("!demo-design:demo")]);
    assert_eq!(log.borrow().as_slice(), std::slice::from_ref(&command), "seulement les non-lus de cet espace");
    assert!(!shown(cx, handle, "unread-1") && !shown(cx, handle, "unread-4") && !shown(cx, handle, "mark-all-read"));

    set_rooms(cx, handle, &view, demo_organized_rooms());
    assert!(!shown(cx, handle, "unread-1"), "un compteur d'avant l'accusé ne fait pas revenir la pastille");
    let mut rooms = demo_organized_rooms();
    rooms[1].unread = 1;
    set_rooms(cx, handle, &view, rooms);
    assert!(shown(cx, handle, "unread-1") && !shown(cx, handle, "unread-4"), "un nouveau message, si");

    finish(cx, handle, &view, command, Err("échec".into()));
    set_rooms(cx, handle, &view, demo_organized_rooms());
    assert!(shown(cx, handle, "unread-4"), "après un échec, le vrai compteur revient");
}

#[gpui_kit::test]
fn a_direct_message_starts_from_an_id_or_from_someone_in_the_open_room(cx: &mut TestAppContext) {
    let (handle, view, log) = open(cx);
    click(cx, handle, "room-5");
    let message = EventVm {
        id: EventId::from("$a"),
        sender_name: "Zoé".into(),
        sender_initials: "Z".into(),
        sender_avatar: None,
        sender_id: "@zoe:x.org".into(),
        timestamp_ms: 1,
        time_label: "12:00".into(),
        body: "salut".into(),
        state: EventState::Normal,
        event_id: Some(EventId::from("$real-a")),
        is_own: false,
        edited: false,
        read_by: Vec::new(),
        reply: None,
        mentions: Vec::new(),
        blocks: Vec::new(),
        media: None,
    };
    let events = TimelineUpdate::Events { room: room("!demo-alone:demo"), events: vec![message], at_start: Some(true) };
    update(cx, handle, &view, |view, cx| view.apply_timeline(events, cx));

    click(cx, handle, "direct-new");
    type_text(cx, handle, "@test:local");
    click(cx, handle, "room-dialog-confirm");
    assert_eq!(label(cx, handle, "room-dialog-error").as_deref(), Some("C'est ton propre identifiant."));
    key(cx, handle, "ctrl-a");
    type_text(cx, handle, "alice");
    click(cx, handle, "room-dialog-confirm");
    assert_eq!(*log.borrow(), [RoomCommand::OpenDirect(UserId::from("@alice:local"))], "complété par mon serveur");
    finish(cx, handle, &view, log.borrow()[0].clone(), Err("introuvable".into()));

    click(cx, handle, "contact-0");
    let command = RoomCommand::OpenDirect(UserId::from("@zoe:x.org"));
    assert_eq!(log.borrow().last(), Some(&command));
    click_result_opens_home(cx, handle, &view, command);
}

/// Une conversation retrouvée s'ouvre et ramène à l'accueil, où sont les messages directs.
fn click_result_opens_home(cx: &mut TestAppContext, handle: Handle, view: &Entity<MainView>, command: RoomCommand) {
    let outcome = RoomOutcome { open: Some(room(ui::demo::DM_ID)), rooms: demo_organized_rooms(), warning: None };
    finish(cx, handle, view, command, Ok(outcome));
    assert_eq!(label(cx, handle, "timeline-header").as_deref(), Some("Alice Demo"));
    assert_eq!(label(cx, handle, "space-heading").as_deref(), Some("Messages"));
}

#[gpui_kit::test]
fn the_demonstration_never_sends_a_room_command(cx: &mut TestAppContext) {
    let (handle, _view) = open_main(cx, true);
    click(cx, handle, "recovery-cancel");
    click(cx, handle, "space-create");
    type_text(cx, handle, "Club");
    click(cx, handle, "room-dialog-confirm");
    assert_eq!(label(cx, handle, "room-dialog-error").as_deref(), Some("Mode démonstration : aucune connexion."));
}
