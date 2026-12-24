//! Sélecteur d'émojis commun aux réactions et au champ de message, et autocomplétion `:code` (GH65). Rendu headless, aucun réseau.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::open_main;
use domain::{EventId, EventState, EventVm, ReactionVm, RoomId, TimelineUpdate};
use gpui_kit::base::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{AppContext, Entity, Keystroke, TestAppContext, WindowHandle};
use ui::demo::ROOM_ID;
use ui::settings::{apply, current};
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

fn draft(cx: &mut TestAppContext, handle: Handle) -> String {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.find_by_label("Message").value().unwrap_or_default().to_owned()
    })
    .expect("fenêtre")
}

/// Salon ouvert avec un message d'Alice ; renvoie les réactions et envois demandés, en texte.
fn open_room(cx: &mut TestAppContext) -> (Handle, Entity<MainView>, Log) {
    let (handle, view) = open_main(cx, false);
    cx.update(|cx| view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx)));
    click(cx, handle, "room-1");
    let event = EventVm {
        id: "$a".into(),
        sender_name: "Alice".into(),
        sender_initials: "A".into(),
        sender_avatar: None,
        sender_id: "@alice:x".into(),
        timestamp_ms: 1,
        time_label: "12:00".into(),
        body: "bonjour".into(),
        state: EventState::Normal,
        event_id: Some("$real-a".into()),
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
    let log = Log::default();
    let sink = Rc::clone(&log);
    cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &MainEvent, _| match event {
            MainEvent::ToggleReaction { event_id, key, .. } => sink.borrow_mut().push(format!("{event_id} {key}")),
            MainEvent::SendText { body, .. } => sink.borrow_mut().push(body.clone()),
            _ => {}
        })
        .detach();
    });
    cx.run_until_parked();
    (handle, view, log)
}

#[gpui_kit::test]
fn the_same_picker_serves_reactions_and_the_composer(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_room(cx);
    for (button, wrapper) in [("react-0", "reaction-picker"), ("emoji-button", "composer-emoji-picker")] {
        click(cx, handle, button);
        assert!(label(cx, handle, wrapper).is_some(), "{wrapper}");
        for id in ["emoji-picker", "emoji-search", "emoji-group-0", "emoji-group-9", "picker-emoji-0"] {
            assert!(label(cx, handle, id).is_some(), "{wrapper} : {id}");
        }
        input(cx, handle, "wave");
        click(cx, handle, "emoji-wave");
        assert_eq!(label(cx, handle, "emoji-picker"), None, "fermé après le choix");
    }
    assert_eq!(*log.borrow(), ["$real-a 👋"], "même commande que les réactions rapides");
    assert_eq!(draft(cx, handle), "👋");
    // Les récents sont communs.
    click(cx, handle, "react-0");
    assert_eq!(label(cx, handle, "picker-recent-0").as_deref(), Some("👋"));
    assert_eq!(label(cx, handle, "picker-recent-1"), None);
    click(cx, handle, "emoji-button");
    assert_eq!(label(cx, handle, "reaction-picker"), None, "un seul sélecteur à la fois");
    assert!(label(cx, handle, "composer-emoji-picker").is_some());
}

#[gpui_kit::test]
fn a_category_tab_brings_its_emojis_into_view(cx: &mut TestAppContext) {
    let (handle, _view, _log) = open_room(cx);
    click(cx, handle, "emoji-button");
    assert_eq!(label(cx, handle, "emoji-dog"), None, "hors de vue : non rendu");
    click(cx, handle, "emoji-group-9");
    assert!(label(cx, handle, "emoji-checkered_flag").is_some());
    assert_eq!(label(cx, handle, "picker-emoji-0"), None);
    // La recherche garde le focus, et remplace les catégories.
    input(cx, handle, "drapeau france");
    assert_eq!(label(cx, handle, "emoji-group-0"), None);
    assert!(label(cx, handle, "emoji-caption").is_some_and(|text| text.contains("France")), "{:?}", label(cx, handle, "emoji-caption"));
}

#[gpui_kit::test]
fn the_keyboard_alone_is_enough(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_room(cx);
    click(cx, handle, "react-0");
    key(cx, handle, "enter");
    assert!(label(cx, handle, "emoji-picker").is_some(), "rien de visé : Entrée ne choisit rien");
    // 👍, à droite 👎, dessous (9 colonnes) ✅, puis retour.
    for keys in ["down", "right", "down"] {
        key(cx, handle, keys);
    }
    assert!(label(cx, handle, "emoji-caption").is_some_and(|text| text.contains(":check_mark")));
    for keys in ["up", "left", "left"] {
        key(cx, handle, keys);
    }
    key(cx, handle, "enter");
    assert_eq!(*log.borrow(), ["$real-a 👍"]);

    click(cx, handle, "react-0");
    input(cx, handle, "fusée");
    key(cx, handle, "enter");
    assert_eq!(log.borrow().last().map(String::as_str), Some("$real-a 🚀"), "Entrée prend le premier résultat");

    click(cx, handle, "react-0");
    input(cx, handle, "zzzz");
    assert_eq!(label(cx, handle, "emoji-caption").as_deref(), Some("Aucun émoji ne correspond."));
    key(cx, handle, "enter");
    key(cx, handle, "down");
    key(cx, handle, "escape");
    assert_eq!(label(cx, handle, "emoji-picker"), None);
    assert_eq!(log.borrow().len(), 2);
}

#[gpui_kit::test]
fn an_emoji_goes_where_the_cursor_is_and_the_composer_takes_the_focus_back(cx: &mut TestAppContext) {
    let (handle, _view, _log) = open_room(cx);
    click(cx, handle, "composer");
    input(cx, handle, "ab");
    key(cx, handle, "left");
    click(cx, handle, "emoji-button");
    click(cx, handle, "picker-emoji-6");
    input(cx, handle, "!");
    assert_eq!(draft(cx, handle), "a🎉!b");
    // Échap rend aussi le focus.
    click(cx, handle, "emoji-button");
    key(cx, handle, "escape");
    input(cx, handle, "?");
    assert_eq!(draft(cx, handle), "a🎉!?b");
    // Le bouton referme ce qu'il a ouvert.
    click(cx, handle, "emoji-button");
    click(cx, handle, "emoji-button");
    assert_eq!(label(cx, handle, "emoji-picker"), None);
}

#[gpui_kit::test]
fn a_typed_code_is_completed_with_enter_or_tab(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_room(cx);
    click(cx, handle, "composer");
    input(cx, handle, "salut :wav");
    assert_eq!(label(cx, handle, "emoji-suggestion-0").as_deref(), Some("👋 :wave: [sélectionné]"));
    key(cx, handle, "enter");
    assert_eq!(draft(cx, handle), "salut 👋 ");
    assert!(log.borrow().is_empty(), "le message n'est pas parti");
    assert_eq!(label(cx, handle, "emoji-popup"), None);

    input(cx, handle, ":coeur");
    key(cx, handle, "down");
    assert!(label(cx, handle, "emoji-suggestion-1").is_some_and(|text| text.ends_with("[sélectionné]")));
    key(cx, handle, "up");
    let first = label(cx, handle, "emoji-suggestion-0").expect("proposition");
    key(cx, handle, "tab");
    assert!(draft(cx, handle).starts_with(&format!("salut 👋 {}", first.split(' ').next().expect("émoji"))));
    key(cx, handle, "enter");
    assert_eq!(log.borrow().len(), 1, "autocomplétion fermée : Entrée envoie");

    input(cx, handle, ":tad");
    click(cx, handle, "emoji-suggestion-0");
    assert_eq!(draft(cx, handle), "🎉 ");
}

#[gpui_kit::test]
fn completion_stays_out_of_the_way(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_room(cx);
    click(cx, handle, "composer");
    for text in ["http://ex", "@alice:serv", "12:30", ":D", ":wave:", ":zzzzzz"] {
        key(cx, handle, "ctrl-a");
        input(cx, handle, text);
        assert_eq!(label(cx, handle, "emoji-popup"), None, "{text}");
    }
    key(cx, handle, "ctrl-a");
    input(cx, handle, ":wave");
    assert!(label(cx, handle, "emoji-popup").is_some());
    key(cx, handle, "escape");
    assert_eq!(label(cx, handle, "emoji-popup"), None);
    assert_eq!(draft(cx, handle), ":wave");
    key(cx, handle, "enter");
    // Code jamais complété mais bien fermé : remplacé à l'envoi, comme sur le web.
    input(cx, handle, "bravo :tada: http://x:8080/ ");
    key(cx, handle, "enter");
    assert_eq!(*log.borrow(), [":wave", "bravo 🎉 http://x:8080/"]);
}

#[gpui_kit::test]
fn reacting_joins_the_chip_that_only_differs_by_its_variation_selector(cx: &mut TestAppContext) {
    let (handle, view, log) = open_room(cx);
    let chip = ReactionVm { key: "👍\u{fe0f}".into(), count: 1, reacted_by_me: false, senders: vec!["bob".into()] };
    let update = TimelineUpdate::Reactions { room: RoomId::from(ROOM_ID), reactions: vec![(EventId::from("$real-a"), vec![chip])] };
    cx.update(|cx| view.update(cx, |view, cx| view.apply_timeline(update, cx)));
    click(cx, handle, "react-0");
    click(cx, handle, "picker-emoji-0");
    assert_eq!(*log.borrow(), ["$real-a 👍\u{fe0f}"]);
}

#[gpui_kit::test]
fn recent_emojis_are_read_from_and_written_to_the_settings(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    cx.update(|cx| apply(domain::Settings { recent_emojis: vec!["🔥".to_owned()], ..Default::default() }, cx));
    let (handle, _view, _log) = open_room(cx);
    click(cx, handle, "react-0");
    assert_eq!(label(cx, handle, "picker-recent-0").as_deref(), Some("🔥"), "relus au démarrage");
    input(cx, handle, "wave");
    click(cx, handle, "emoji-wave");
    let recent = cx.update(|cx| current(cx).recent_emojis);
    assert_eq!(recent, ["👋", "🔥"], "le choix passe par les réglages, que l'application enregistre");
}
