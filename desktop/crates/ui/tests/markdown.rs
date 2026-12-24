//! Messages mis en forme (GH58) : résumé sur une ligne dans la timeline, message entier dans un panneau, liens. Rendu headless,
//! aucun réseau ; la lecture du HTML reçu est testée dans la crate `matrix` (`html.rs`).

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::open_main;
use domain::{EventId, EventState, EventVm, RoomId, TimelineUpdate};
use gpui_kit::base::Root;
use gpui_kit::test::{ClickOptions, TestQueryExt, TestWindowExt};
use gpui_kit::{point, px, AppContext, Entity, TestAppContext, WindowHandle};
use ui::{MainEvent, MainView, RoomsState, EVENT_ROW_HEIGHT};

type Handle = WindowHandle<Root>;

fn msg(tag: &str, ts: u64, body: &str) -> EventVm {
    EventVm {
        id: EventId::from(format!("${tag}").as_str()),
        sender_name: "Alice".into(),
        sender_initials: "A".into(),
        sender_avatar: None,
        sender_id: "@alice:x".into(),
        timestamp_ms: ts,
        time_label: "12:00".into(),
        body: body.into(),
        state: EventState::Normal,
        event_id: Some(EventId::from(format!("$real-{tag}").as_str())),
        is_own: true,
        edited: false,
        read_by: Vec::new(),
        reply: None,
        mentions: Vec::new(),
        blocks: domain::message_blocks(body),
        media: None,
    }
}

fn publish(cx: &mut TestAppContext, handle: Handle, view: &Entity<MainView>, events: Vec<EventVm>) {
    cx.update_window(handle.into(), |_, window, cx| {
        let room = RoomId::from(ui::demo::ROOM_ID);
        view.update(cx, |view, cx| view.apply_timeline(TimelineUpdate::Events { room, events, at_start: Some(true) }, cx));
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
}

fn open_room(cx: &mut TestAppContext, events: Vec<EventVm>) -> (Handle, Entity<MainView>) {
    let (handle, view) = open_main(cx, false);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx));
        window.render_frame(cx);
        window.click("room-1", cx);
    })
    .expect("fenêtre");
    publish(cx, handle, &view, events);
    (handle, view)
}

fn click(cx: &mut TestAppContext, handle: Handle, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| window.click(id, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn label(cx: &mut TestAppContext, handle: Handle, id: &'static str) -> Option<String> {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|found| found.label().unwrap_or_default().to_owned())
    })
    .expect("fenêtre")
}

const FULL: &str = "# Titre\n\n- a\n- b\n\n> cité\n\n```rust\nfn a() {}\n```\n\n| h | i |\n|---|---|\n| j | k |\n\n---\n\nfin";

#[gpui_kit::test]
fn a_formatted_message_is_summed_up_on_one_line_of_the_same_height(cx: &mut TestAppContext) {
    let (handle, _view) = open_room(cx, vec![msg("a", 1, "bonjour"), msg("b", 2, "du **gras** et `code`"), msg("c", 3, FULL)]);
    assert_eq!(label(cx, handle, "event-0").as_deref(), Some("Alice : bonjour"));
    assert_eq!(label(cx, handle, "event-1").as_deref(), Some("Alice : du gras et code"), "sans les marqueurs Markdown");
    let row = label(cx, handle, "event-2").unwrap_or_default();
    assert!(row.contains("Titre  • a  • b  │ cité  fn a() {}  h | i …  ―  fin"), "{row}");
    assert!(label(cx, handle, "full-0").is_none() && label(cx, handle, "full-1").is_none(), "tout est déjà visible");
    assert!(label(cx, handle, "full-2").is_some());
    cx.update_window(handle.into(), |_, window, _| {
        for row in ["event-0", "event-1", "event-2"] {
            let height = f32::from(window.find(row).bounds().size.height);
            assert!((height - EVENT_ROW_HEIGHT).abs() < 0.5, "{row} : {height}");
        }
    })
    .expect("fenêtre");
}

#[gpui_kit::test]
fn the_full_message_shows_every_kind_of_block_and_closes_with_escape_or_its_button(cx: &mut TestAppContext) {
    let (handle, _view) = open_room(cx, vec![msg("a", 1, FULL)]);
    assert!(label(cx, handle, "message-reader").is_none());
    click(cx, handle, "full-0");
    assert_eq!(label(cx, handle, "message-reader").as_deref(), Some("Message de Alice"));
    for (id, expected) in [
        ("block-0", "Titre 1"),
        ("block-1", "Liste de 2 éléments"),
        ("block-1-1-0", "Paragraphe"),
        ("block-2", "Citation"),
        ("block-2-0", "Paragraphe"),
        ("block-3", "Code rust"),
        ("block-4", "Tableau de 1 lignes et 2 colonnes"),
        ("block-5", "Séparateur"),
        ("block-6", "Paragraphe"),
    ] {
        assert_eq!(label(cx, handle, id).as_deref(), Some(expected), "{id}");
    }
    assert!(!label(cx, handle, "event-0").unwrap_or_default().contains("[sélectionné]"), "ouvrir ne sélectionne pas la ligne");

    click(cx, handle, "block-0");
    assert!(label(cx, handle, "message-reader").is_some(), "un clic dans le panneau ne le ferme pas");
    cx.update_window(handle.into(), |_, window, cx| window.dispatch_keystroke(gpui_kit::Keystroke::parse("escape").expect("touche"), cx))
        .expect("fenêtre");
    cx.run_until_parked();
    assert!(label(cx, handle, "message-reader").is_none());

    click(cx, handle, "full-0");
    click(cx, handle, "message-reader-close");
    assert!(label(cx, handle, "message-reader").is_none());
}

#[gpui_kit::test]
fn a_script_is_shown_as_text_and_an_unsafe_link_opens_nothing(cx: &mut TestAppContext) {
    let events = vec![
        msg("a", 1, "**x** <script>alert(1)</script>"),
        msg("b", 2, "[cliquez ici maintenant](javascript:alert(1)) **x**"),
        msg("c", 3, "[cliquez ici maintenant](https://exemple.org/a) **x**"),
    ];
    let (handle, _view) = open_room(cx, events);
    assert_eq!(label(cx, handle, "event-0").as_deref(), Some("Alice : x <script>alert(1)</script>"));
    let click_text = |cx: &mut TestAppContext, row: &'static str| {
        // Abscisse : retrait de la ligne et avatar (56 px), puis quelques lettres du lien.
        cx.update_window(handle.into(), |_, window, cx| {
            window.click_with_options(row, ClickOptions::new().with_offset(point(px(90.0), px(24.0))), cx);
        })
        .expect("fenêtre");
        cx.run_until_parked();
    };
    click_text(cx, "event-1");
    assert_eq!(cx.opened_url(), None);
    click_text(cx, "event-2");
    assert_eq!(cx.opened_url().as_deref(), Some("https://exemple.org/a"));
}

#[gpui_kit::test]
fn editing_starts_from_the_markdown_source(cx: &mut TestAppContext) {
    let (handle, view) = open_room(cx, vec![msg("a", 1, "du **gras**")]);
    let log = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&log);
    cx.update(|cx| cx.subscribe(&view, move |_, event: &MainEvent, _| sink.borrow_mut().push(format!("{event:?}"))).detach());
    click(cx, handle, "edit-0");
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find_by_label("Message").value(), Some("du **gras**"));
        window.press("enter", cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    assert!(log.borrow().iter().any(|e| e.starts_with("EditText") && e.contains("du **gras**")), "{:?}", log.borrow());
}

#[gpui_kit::test]
fn the_open_message_follows_an_edit_and_closes_when_it_is_deleted(cx: &mut TestAppContext) {
    let (handle, view) = open_room(cx, vec![msg("a", 1, "# un\n\ndeux")]);
    click(cx, handle, "full-0");
    assert_eq!(label(cx, handle, "block-0").as_deref(), Some("Titre 1"));
    publish(cx, handle, &view, vec![msg("a", 1, "> un\n\ndeux")]);
    assert_eq!(label(cx, handle, "block-0").as_deref(), Some("Citation"));
    let deleted = EventVm { state: EventState::Supprime, blocks: Vec::new(), ..msg("a", 1, "Message supprimé") };
    publish(cx, handle, &view, vec![deleted]);
    assert!(label(cx, handle, "message-reader").is_none());
}
