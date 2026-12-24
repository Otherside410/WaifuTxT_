//! Rendu headless de l'étape 6 : modifier, supprimer (avec confirmation), accusés de lecture,
//! indicateur de frappe, copie, liens, réponses, mentions et majuscules. Réutilise `tests/common/`.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{close_modal_and_open, open_main, rendered_rows, row_id};
use domain::{EventId, EventState, EventVm, MemberVm, ReplyVm, RoomId, TimelineUpdate};
use gpui_kit::base::Root;
use gpui_kit::test::{ClickOptions, TestQueryExt, TestWindowExt};
use gpui_kit::{point, px, AppContext, Entity, TestAppContext, Window, WindowHandle};
use ui::{MainEvent, MainView, RoomsState};

/// Ligne du dernier message de démonstration (n°199, le mien) dans la page initiale de 50.
const LAST_ROW: usize = 49;
const DEMO_ROOM: &str = "!demo-room:demo";

fn field_value(window: &Window) -> String {
    window.find_by_label("Message").value().unwrap_or_default().to_owned()
}

fn row_label(window: &Window, index: usize) -> String {
    window.find(row_id(index)).label().unwrap_or_default().to_owned()
}

#[gpui_kit::test]
fn the_edit_action_prefills_the_composer_and_applies_the_edit_in_place(cx: &mut TestAppContext) {
    let (handle, _view) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");

    let mut rows_before = 0;
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        rows_before = rendered_rows(window).len();
        // Seuls mes messages confirmés ont des actions : la ligne n°199 (la mienne), pas la 198 (Alice).
        assert!(window.try_find("edit-49").is_some());
        assert!(window.try_find("edit-48").is_none(), "pas mon message : pas d'action");

        window.click("edit-49", cx);
        window.render_frame(cx);
        assert_eq!(field_value(window), "Message de démonstration n°199", "saisie pré-remplie");
        assert!(window.try_find("edit-banner").is_some(), "mode modification signalé");

        window.press("ctrl-a", cx);
        window.input("texte corrigé", cx);
        window.press("enter", cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let label = row_label(window, LAST_ROW);
        assert!(label.contains("texte corrigé"), "texte édité affiché : {label}");
        assert!(label.contains("[modifié]"), "mention « modifié » : {label}");
        assert_eq!(rendered_rows(window).len(), rows_before, "aucune nouvelle ligne");
        assert!(window.try_find("event-50").is_none());
        assert!(window.try_find("edit-banner").is_none(), "mode modification terminé");
        assert_eq!(field_value(window), "");
    })
    .expect("fenêtre");
}

#[gpui_kit::test]
fn cancelling_an_edit_restores_nothing_and_leaves_the_message_untouched(cx: &mut TestAppContext) {
    let (handle, _view) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("edit-49", cx);
        window.render_frame(cx);
        window.click("edit-cancel", cx);
        window.render_frame(cx);
        assert!(window.try_find("edit-banner").is_none());
        assert_eq!(field_value(window), "");
        assert!(row_label(window, LAST_ROW).contains("n°199"));
        assert!(!row_label(window, LAST_ROW).contains("[modifié]"));
    })
    .expect("fenêtre");
}

#[gpui_kit::test]
fn deleting_requires_a_confirmation_then_leaves_a_placeholder_row(cx: &mut TestAppContext) {
    let (handle, _view) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");

    let mut rows_before = 0;
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        rows_before = rendered_rows(window).len();
        window.click("delete-49", cx);
        window.render_frame(cx);
        // Rien n'est supprimé tant que ce n'est pas confirmé.
        assert!(window.try_find("delete-confirm-bar").is_some(), "confirmation demandée");
        assert!(row_label(window, LAST_ROW).contains("n°199"), "message encore intact");

        window.click("delete-cancel", cx);
        window.render_frame(cx);
        assert!(window.try_find("delete-confirm-bar").is_none());
        assert!(row_label(window, LAST_ROW).contains("n°199"), "annulé : message intact");

        window.click("delete-49", cx);
        window.render_frame(cx);
        window.click("delete-confirm", cx);
        window.render_frame(cx);
        assert!(window.try_find("delete-confirm-bar").is_none());

        let label = row_label(window, LAST_ROW);
        assert!(label.contains("Message supprimé"), "espace réservé : {label}");
        assert!(!label.contains("n°199"));
        assert_eq!(rendered_rows(window).len(), rows_before, "la ligne reste (pas de trou)");
        let height = f32::from(window.find(row_id(LAST_ROW)).bounds().size.height);
        assert!((height - ui::EVENT_ROW_HEIGHT).abs() < 0.5, "hauteur constante : {height}");
        assert!(window.try_find("edit-49").is_none(), "plus d'action sur un message supprimé");
        assert!(window.try_find("delete-49").is_none());
    })
    .expect("fenêtre");
}

#[gpui_kit::test]
fn a_failed_edit_restores_the_text_in_edit_mode_and_can_be_retried(cx: &mut TestAppContext) {
    let (handle, view) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |view, cx| {
            view.apply_timeline(
                TimelineUpdate::EditFailed {
                    room: RoomId::from(DEMO_ROOM),
                    event_id: EventId::from("$demo-ev-0199"),
                    text: "ma nouvelle version".into(),
                    message: "Modification impossible : réseau coupé".into(),
                },
                cx,
            );
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("composer-error").label(),
            Some("Modification impossible : réseau coupé")
        );
        assert_eq!(field_value(window), "ma nouvelle version", "saisie restituée");
        assert!(window.try_find("edit-banner").is_some(), "retour en mode modification");

        window.click("composer-retry", cx);
        window.render_frame(cx);
        assert!(window.try_find("composer-error").is_none());
        assert!(row_label(window, LAST_ROW).contains("ma nouvelle version"));
        assert!(row_label(window, LAST_ROW).contains("[modifié]"));
    })
    .expect("fenêtre");
}

#[gpui_kit::test]
fn reading_the_bottom_marks_the_room_read_and_shows_who_read_the_last_message(
    cx: &mut TestAppContext,
) {
    let (handle, _view) = open_main(cx, true);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("unread-1").is_some(), "« général » a 3 messages non lus");
    })
    .expect("fenêtre");

    close_modal_and_open(cx, handle, "room-1");
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("unread-1").is_none(), "ouvert en bas : non-lus remis à zéro");
        assert!(window.try_find("unread-2").is_some(), "l'autre salon garde ses non-lus");

        // Le dernier message lu par d'autres porte « vu par … » ; aucun autre.
        assert!(row_label(window, LAST_ROW).contains("[vu par alice, bob]"));
        let with_marker = rendered_rows(window)
            .iter()
            .filter(|i| row_label(window, **i).contains("[vu par"))
            .count();
        assert_eq!(with_marker, 1);
    })
    .expect("fenêtre");
}

/// `MainEvent` reçus par un abonné, en texte (le contenu des événements n'est pas comparé finement).
fn record_events(
    cx: &mut TestAppContext,
    view: &gpui_kit::Entity<ui::MainView>,
) -> Rc<RefCell<Vec<String>>> {
    let log = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&log);
    cx.update(|cx| {
        cx.subscribe(view, move |_, event: &MainEvent, _| sink.borrow_mut().push(format!("{event:?}")))
            .detach();
    });
    log
}

fn confirmed_message(tag: &str, ts: u64) -> EventVm {
    EventVm {
        id: EventId::from(format!("${tag}").as_str()),
        sender_name: "Alice".into(),
        sender_initials: "A".into(),
        sender_avatar: None,
        sender_id: String::new(),
        timestamp_ms: ts,
        time_label: "12:00".into(),
        body: format!("message {tag}"),
        state: EventState::Normal,
        event_id: Some(EventId::from(format!("$real-{tag}").as_str())),
        is_own: false,
        edited: false,
        read_by: Vec::new(),
        blocks: Vec::new(),
        media: None,
        reply: None,
        mentions: Vec::new(),
    }
}

#[gpui_kit::test]
fn typing_emits_one_notice_per_window_and_stops_when_the_field_is_cleared(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_main(cx, false);
    let log = record_events(cx, &view);
    let rooms = ui::demo::demo_rooms();
    let room = rooms[1].id.clone();
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(rooms), cx));
        window.render_frame(cx);
        window.click("room-1", cx);
        window.render_frame(cx);
        view.update(cx, |view, cx| {
            view.apply_timeline(
                TimelineUpdate::Events {
                    room: room.clone(),
                    events: vec![confirmed_message("a", 1)],
                    at_start: Some(true),
                },
                cx,
            );
        });
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.click("composer", cx);
        for key in ["b", "o", "n", "j", "o", "u", "r"] {
            window.input(key, cx);
        }
    })
    .expect("fenêtre");
    cx.run_until_parked();

    let count = |needle: &str| log.borrow().iter().filter(|e| e.contains(needle)).count();
    assert_eq!(count("typing: true"), 1, "sept frappes, une seule notice : {:?}", log.borrow());
    assert_eq!(count("typing: false"), 0);

    // Champ vidé : on annonce qu'on a cessé d'écrire, une seule fois.
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("ctrl-a", cx);
        window.press("backspace", cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    assert_eq!(count("typing: false"), 1, "{:?}", log.borrow());
    assert_eq!(count("typing: true"), 1);
}

#[gpui_kit::test]
fn typing_stops_by_itself_after_the_idle_delay(cx: &mut TestAppContext) {
    let (handle, view) = open_main(cx, false);
    let log = record_events(cx, &view);
    let rooms = ui::demo::demo_rooms();
    let room = rooms[1].id.clone();
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(rooms), cx));
        window.render_frame(cx);
        window.click("room-1", cx);
        window.render_frame(cx);
        view.update(cx, |view, cx| {
            view.apply_timeline(
                TimelineUpdate::Events {
                    room: room.clone(),
                    events: vec![confirmed_message("a", 1)],
                    at_start: Some(true),
                },
                cx,
            );
        });
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("composer", cx);
        window.input("salut", cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    cx.executor().advance_clock(std::time::Duration::from_millis(domain::TYPING_IDLE_MS + 100));
    cx.run_until_parked();
    let log = log.borrow();
    assert_eq!(log.iter().filter(|e| e.contains("typing: true")).count(), 1, "{log:?}");
    assert_eq!(log.iter().filter(|e| e.contains("typing: false")).count(), 1, "{log:?}");
}

#[gpui_kit::test]
fn the_typing_indicator_names_who_is_writing(cx: &mut TestAppContext) {
    let (handle, view) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("typing-indicator").label(), Some(""), "personne n'écrit");

        let typing = |users: Vec<&str>| TimelineUpdate::Typing {
            room: RoomId::from(DEMO_ROOM),
            users: users.into_iter().map(str::to_owned).collect(),
        };
        view.update(cx, |view, cx| view.apply_timeline(typing(vec!["Alice"]), cx));
        window.render_frame(cx);
        assert_eq!(window.find("typing-indicator").label(), Some("Alice écrit…"));

        view.update(cx, |view, cx| view.apply_timeline(typing(vec!["Alice", "Bob"]), cx));
        window.render_frame(cx);
        assert_eq!(window.find("typing-indicator").label(), Some("Alice et Bob écrivent…"));

        view.update(cx, |view, cx| view.apply_timeline(typing(vec![]), cx));
        window.render_frame(cx);
        assert_eq!(window.find("typing-indicator").label(), Some(""));
    })
    .expect("fenêtre");
}

#[gpui_kit::test]
fn a_read_receipt_command_is_emitted_once_per_new_last_message(cx: &mut TestAppContext) {
    let (handle, view) = open_main(cx, false);
    let log = record_events(cx, &view);
    let rooms = ui::demo::demo_rooms();
    let room = rooms[1].id.clone();
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(rooms), cx));
        window.render_frame(cx);
        window.click("room-1", cx);
        window.render_frame(cx);
        let events = |tag: &str, ts| TimelineUpdate::Events {
            room: room.clone(),
            events: vec![confirmed_message(tag, ts)],
            at_start: Some(true),
        };
        view.update(cx, |view, cx| view.apply_timeline(events("a", 1), cx));
        window.render_frame(cx);
        // Un instantané identique ne redemande pas d'accusé.
        view.update(cx, |view, cx| view.apply_timeline(events("a", 1), cx));
        window.render_frame(cx);
        view.update(cx, |view, cx| view.apply_timeline(events("b", 2), cx));
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    let marks = log.borrow().iter().filter(|e| e.contains("MarkRead")).count();
    assert_eq!(marks, 2, "un accusé par dernier message distinct : {:?}", log.borrow());
}

#[gpui_kit::test]
fn a_stale_unread_count_from_a_sync_never_overwrites_the_local_zero_of_the_open_room(
    cx: &mut TestAppContext,
) {
    let (handle, view) = open_main(cx, false);
    let rooms = ui::demo::demo_rooms();
    let room = rooms[1].id.clone();
    // Salon « général » : 3 non-lus ; le DM garde son propre compteur.
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx));
        window.render_frame(cx);
        assert!(window.try_find("unread-1").is_some());
        window.click("room-1", cx);
        window.render_frame(cx);
        // Un message arrive dans le salon ouvert, lu en bas : accusé + remise à zéro.
        view.update(cx, |view, cx| {
            view.apply_timeline(
                TimelineUpdate::Events {
                    room: room.clone(),
                    events: vec![confirmed_message("recu", 1)],
                    at_start: Some(true),
                },
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("unread-1").is_none(), "pastille à 0 dès l'arrivée du message");

        // La synchronisation suivante republie l'ANCIEN compteur (3) : il ne doit pas écraser le 0 local.
        for _ in 0..3 {
            view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx));
            window.render_frame(cx);
            assert!(window.try_find("unread-1").is_none(), "compteur périmé réaffiché");
        }
        // Les autres salons gardent leur compteur.
        assert!(window.try_find("unread-2").is_some());

        // Un message plus récent arrive : l'accusé est redemandé, la pastille reste à 0.
        view.update(cx, |view, cx| {
            view.apply_timeline(
                TimelineUpdate::Events {
                    room: room.clone(),
                    events: vec![confirmed_message("recent", 2)],
                    at_start: None,
                },
                cx,
            );
            view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("unread-1").is_none());
    })
    .expect("fenêtre");
}

#[gpui_kit::test]
fn emptying_the_composer_sends_exactly_one_typing_stop_per_transition(cx: &mut TestAppContext) {
    let (handle, view) = open_main(cx, false);
    let log = record_events(cx, &view);
    let rooms = ui::demo::demo_rooms();
    let room = rooms[1].id.clone();
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(rooms), cx));
        window.render_frame(cx);
        window.click("room-1", cx);
        window.render_frame(cx);
        view.update(cx, |view, cx| {
            view.apply_timeline(
                TimelineUpdate::Events {
                    room: room.clone(),
                    events: vec![confirmed_message("a", 1)],
                    at_start: Some(true),
                },
                cx,
            );
        });
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();

    let count = |needle: &str| log.borrow().iter().filter(|e| e.contains(needle)).count();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("composer", cx);
        window.input("bonjour", cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    assert_eq!((count("typing: true"), count("typing: false")), (1, 0));

    // Non vide → vide : un seul arrêt.
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("ctrl-a", cx);
        window.press("backspace", cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    assert_eq!((count("typing: true"), count("typing: false")), (1, 1), "{:?}", log.borrow());

    // Déjà vide : d'autres touches sur un champ vide n'ajoutent aucun arrêt.
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("backspace", cx);
        window.press("ctrl-a", cx);
        window.press("backspace", cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    assert_eq!(count("typing: false"), 1, "arrêt répété sur un champ vide : {:?}", log.borrow());

    // Nouvelle transition vide → non vide → vide : une notice et un arrêt de plus.
    cx.update_window(handle.into(), |_, window, cx| {
        window.input("x", cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("backspace", cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    assert_eq!((count("typing: true"), count("typing: false")), (2, 2), "{:?}", log.borrow());
}

// ───────────────────────────── copier, liens, réponses, mentions, majuscules (GH57) ─────────────────────────────

type Log = Rc<RefCell<Vec<String>>>;

fn member(user_id: &str, name: &str) -> MemberVm {
    MemberVm { user_id: user_id.into(), name: name.into() }
}

fn with_body(tag: &str, ts: u64, body: &str) -> EventVm {
    EventVm { body: body.into(), ..confirmed_message(tag, ts) }
}

/// Salon « général » ouvert en mode réel (sans client), avec trois membres et `events` ; renvoie les commandes émises.
fn open_room(cx: &mut TestAppContext, events: Vec<EventVm>) -> (WindowHandle<Root>, Entity<MainView>, Log) {
    let (handle, view) = open_main(cx, false);
    let log = record_events(cx, &view);
    let rooms = ui::demo::demo_rooms();
    let room = rooms[1].id.clone();
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(rooms), cx));
        window.render_frame(cx);
        window.click("room-1", cx);
        window.render_frame(cx);
        view.update(cx, |view, cx| {
            let members = vec![member("@alice:x.org", "Alice"), member("@alix:x.org", "Alix"), member("@bob:x.org", "Bob")];
            view.apply_timeline(TimelineUpdate::Members { room: room.clone(), members }, cx);
            view.apply_timeline(TimelineUpdate::Events { room, events, at_start: Some(true) }, cx);
        });
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    (handle, view, log)
}

/// Tape `text` comme au clavier : un événement par caractère, traité avant le suivant.
fn type_text(cx: &mut TestAppContext, handle: WindowHandle<Root>, text: &str) {
    for key in text.chars() {
        cx.update_window(handle.into(), |_, window, cx| window.input(&key.to_string(), cx)).expect("fenêtre");
        cx.run_until_parked();
    }
}

fn press(cx: &mut TestAppContext, handle: WindowHandle<Root>, key: &str) {
    cx.update_window(handle.into(), |_, window, cx| window.press(key, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn click(cx: &mut TestAppContext, handle: WindowHandle<Root>, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| window.click(id, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn typed(cx: &mut TestAppContext, handle: WindowHandle<Root>) -> String {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        field_value(window)
    })
    .expect("fenêtre")
}

/// Libellé d'accessibilité de `id`, ou `None` s'il n'est pas affiché.
fn label(cx: &mut TestAppContext, handle: WindowHandle<Root>, id: &'static str) -> Option<String> {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|found| found.label().unwrap_or_default().to_owned())
    })
    .expect("fenêtre")
}

fn sent(log: &Log) -> Vec<String> {
    log.borrow().iter().filter(|e| e.starts_with("SendText") || e.starts_with("Reply") || e.starts_with("EditText")).cloned().collect()
}

#[gpui_kit::test]
fn the_copy_button_puts_the_message_text_in_the_clipboard(cx: &mut TestAppContext) {
    let deleted = EventVm { state: EventState::Supprime, ..confirmed_message("b", 2) };
    let (handle, _view, _log) = open_room(cx, vec![with_body("a", 1, "Voir @alice:x.org\nligne 2"), deleted]);
    assert!(label(cx, handle, "copy-1").is_none(), "rien à copier sur un message supprimé");
    click(cx, handle, "copy-0");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some("Voir @alice:x.org\nligne 2"), "texte d'origine, sans raccourci d'affichage");
}

#[gpui_kit::test]
fn clicking_a_web_link_opens_it_and_clicking_elsewhere_does_not(cx: &mut TestAppContext) {
    let events = vec![
        with_body("a", 1, "file:///etc/passwd javascript:alert(1)"),
        with_body("b", 2, "abc https://exemple.org/page."),
    ];
    let (handle, _view, _log) = open_room(cx, events);
    let click_body = |cx: &mut TestAppContext, id: &'static str, x: f32| {
        cx.update_window(handle.into(), |_, window, cx| {
            window.click_with_options(id, ClickOptions::new().with_offset(point(px(x), px(8.0))), cx);
        })
        .expect("fenêtre");
        cx.run_until_parked();
    };
    for x in [5.0, 40.0, 150.0] {
        click_body(cx, "body-0", x);
    }
    click_body(cx, "body-1", 3.0);
    assert_eq!(cx.opened_url(), None, "ni autre schéma, ni texte ordinaire");
    click_body(cx, "body-1", 80.0);
    assert_eq!(cx.opened_url().as_deref(), Some("https://exemple.org/page"), "sans le point final");
}

#[gpui_kit::test]
fn an_action_button_over_a_long_link_does_not_open_the_link(cx: &mut TestAppContext) {
    let url = format!("https://exemple.org/{}", "a".repeat(400));
    let (handle, _view, _log) = open_room(cx, vec![with_body("a", 1, &url)]);
    click(cx, handle, "copy-0");
    assert!(cx.read_from_clipboard().is_some(), "le bouton a bien reçu le clic");
    assert_eq!(cx.opened_url(), None);
}

#[gpui_kit::test]
fn replying_shows_the_quoted_message_and_sends_its_id_once(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_room(cx, vec![with_body("a", 1, "Une   question\nde @bob:x.org")]);
    click(cx, handle, "reply-0");
    assert_eq!(label(cx, handle, "reply-banner").as_deref(), Some("Réponse à Alice : Une question de @bob"));

    type_text(cx, handle, "oui");
    press(cx, handle, "enter");
    let commands = sent(&log);
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert!(commands[0].starts_with("Reply") && commands[0].contains("$real-a") && commands[0].contains("Oui"), "{commands:?}");
    assert!(label(cx, handle, "reply-banner").is_none(), "aperçu fermé après l'envoi");

    type_text(cx, handle, "seul");
    press(cx, handle, "enter");
    assert!(sent(&log)[1].starts_with("SendText"), "le message suivant n'est plus une réponse : {:?}", sent(&log));
}

#[gpui_kit::test]
fn closing_the_reply_preview_keeps_the_draft_and_sends_an_ordinary_message(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_room(cx, vec![confirmed_message("a", 1)]);
    click(cx, handle, "composer");
    type_text(cx, handle, "brouillon");
    click(cx, handle, "reply-0");
    assert_eq!(typed(cx, handle), "Brouillon", "répondre ne vide pas le champ");
    click(cx, handle, "reply-cancel");
    assert!(label(cx, handle, "reply-banner").is_none());
    assert_eq!(typed(cx, handle), "Brouillon");
    click(cx, handle, "send-button");
    assert!(sent(&log)[0].starts_with("SendText"), "{:?}", sent(&log));
}

#[gpui_kit::test]
fn a_failed_reply_restores_its_draft_and_its_target_then_can_be_retried(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx, vec![confirmed_message("a", 1)]);
    cx.update_window(handle.into(), |_, window, cx| {
        let update = TimelineUpdate::ReplyFailed {
            room: RoomId::from(DEMO_ROOM),
            event_id: EventId::from("$real-a"),
            text: "ma réponse".into(),
            message: "Réponse impossible : réseau coupé".into(),
        };
        view.update(cx, |view, cx| view.apply_timeline(update, cx));
        window.render_frame(cx);
    })
    .expect("fenêtre");
    assert_eq!(typed(cx, handle), "ma réponse");
    assert_eq!(label(cx, handle, "composer-error").as_deref(), Some("Réponse impossible : réseau coupé"));
    assert!(label(cx, handle, "reply-banner").is_some(), "la cible est restituée");
    click(cx, handle, "composer-retry");
    let commands = sent(&log);
    assert!(commands[0].starts_with("Reply") && commands[0].contains("$real-a") && commands[0].contains("ma réponse"), "{commands:?}");
    assert!(label(cx, handle, "reply-banner").is_none() && label(cx, handle, "composer-error").is_none());
}

#[gpui_kit::test]
fn a_received_reply_shows_the_quoted_message_without_growing_the_row(cx: &mut TestAppContext) {
    let reply = |tag: &str, ts, target: &str, sender: Option<&str>, body: Option<&str>| EventVm {
        reply: Some(ReplyVm {
            event_id: EventId::from(target),
            sender_name: sender.map(str::to_owned),
            body: body.map(str::to_owned),
        }),
        ..confirmed_message(tag, ts)
    };
    let (handle, _view, _log) = open_room(
        cx,
        vec![
            with_body("a", 1, "la question"),
            reply("b", 2, "$real-a", None, None),
            reply("c", 3, "$ancien", Some("Bob"), Some("vieux message")),
            reply("d", 4, "$introuvable", None, None),
        ],
    );
    assert!(label(cx, handle, "quote-0").is_none());
    assert_eq!(label(cx, handle, "quote-1").as_deref(), Some("Réponse à Alice : la question"), "message cité chargé");
    assert_eq!(label(cx, handle, "quote-2").as_deref(), Some("Réponse à Bob : vieux message"), "message cité hors de la page");
    assert_eq!(label(cx, handle, "quote-3").as_deref(), Some("Réponse à un message"), "message cité introuvable");
    let row = label(cx, handle, "event-1").unwrap_or_default();
    assert!(row.contains("message b") && row.contains("[Réponse à Alice : la question]"), "{row}");
    cx.update_window(handle.into(), |_, window, _| {
        let height = f32::from(window.find("event-1").bounds().size.height);
        assert!((height - ui::EVENT_ROW_HEIGHT).abs() < 0.5, "hauteur constante : {height}");
    })
    .expect("fenêtre");
}

#[gpui_kit::test]
fn typing_an_at_sign_suggests_members_and_enter_inserts_the_chosen_one(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_room(cx, vec![confirmed_message("a", 1)]);
    click(cx, handle, "composer");
    type_text(cx, handle, "salut @al");
    assert_eq!(label(cx, handle, "mention-0").as_deref(), Some("Alice @alice:x.org [sélectionné]"));
    assert_eq!(label(cx, handle, "mention-1").as_deref(), Some("Alix @alix:x.org"));
    assert!(label(cx, handle, "mention-2").is_none(), "Bob ne correspond pas");

    press(cx, handle, "down");
    assert_eq!(label(cx, handle, "mention-1").as_deref(), Some("Alix @alix:x.org [sélectionné]"));
    press(cx, handle, "enter");
    assert_eq!(typed(cx, handle), "Salut @alix ");
    assert!(sent(&log).is_empty(), "Entrée a choisi le membre, sans envoyer : {:?}", sent(&log));
    assert!(label(cx, handle, "mention-popup").is_none());

    press(cx, handle, "enter");
    assert!(sent(&log)[0].contains("Salut @alix"), "{:?}", sent(&log));
}

#[gpui_kit::test]
fn a_suggestion_can_be_clicked_and_escape_closes_the_list(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_room(cx, vec![confirmed_message("a", 1)]);
    click(cx, handle, "composer");
    type_text(cx, handle, "@");
    assert!(label(cx, handle, "mention-2").is_some(), "« @ » seul propose tous les membres");
    click(cx, handle, "mention-2");
    assert_eq!(typed(cx, handle), "@bob ");

    type_text(cx, handle, "@a");
    press(cx, handle, "escape");
    assert!(label(cx, handle, "mention-popup").is_none());
    press(cx, handle, "enter");
    assert!(sent(&log)[0].contains("@bob @a"), "liste fermée : Entrée envoie : {:?}", sent(&log));
}

#[gpui_kit::test]
fn a_received_mention_is_shown_by_its_short_name(cx: &mut TestAppContext) {
    let (handle, _view, _log) = open_room(cx, vec![with_body("a", 1, "Merci @bob:x.org !")]);
    assert_eq!(label(cx, handle, "body-0").as_deref(), Some("Merci @bob !"));
}

#[gpui_kit::test]
fn sentences_are_capitalized_while_typing_but_an_undo_is_respected(cx: &mut TestAppContext) {
    let (handle, _view, _log) = open_room(cx, vec![confirmed_message("a", 1)]);
    click(cx, handle, "composer");
    type_text(cx, handle, "été. oui ! va sur exemple.org? non");
    assert_eq!(typed(cx, handle), "Été. Oui ! Va sur exemple.org? Non");

    press(cx, handle, "ctrl-a");
    press(cx, handle, "backspace");
    type_text(cx, handle, "a");
    assert_eq!(typed(cx, handle), "A");
    press(cx, handle, "ctrl-z");
    assert_eq!(typed(cx, handle), "a", "Ctrl+Z rend la minuscule, sans nouvelle correction");
    type_text(cx, handle, "bc");
    assert_eq!(typed(cx, handle), "abc");
}
