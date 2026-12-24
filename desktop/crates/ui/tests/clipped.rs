//! Texte coupé (issue #86) : un long paragraphe d'un seul tenant et une légende de média longue doivent rester lisibles en entier
//! (« Voir tout »), sans bouton superflu sur un texte court. Rendu headless, aucun réseau.

mod common;

use common::open_main;
use domain::{EventId, EventState, EventVm, MediaKind, MediaStatus, MediaVm, RoomId, TimelineUpdate};
use gpui_kit::base::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{AppContext, Entity, TestAppContext, WindowHandle};
use ui::{MainView, RoomsState, EVENT_ROW_HEIGHT};

type Handle = WindowHandle<Root>;

fn msg(tag: &str, ts: u64, body: &str, media: Option<MediaVm>) -> EventVm {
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
        is_own: false,
        edited: false,
        read_by: Vec::new(),
        reply: None,
        mentions: Vec::new(),
        blocks: domain::message_blocks(body),
        media,
    }
}

fn photo() -> MediaVm {
    MediaVm {
        key: "mxc://demo/photo".into(),
        kind: MediaKind::Image,
        filename: "photo.png".into(),
        size: Some(1000),
        mime: Some("image/png".into()),
        width: Some(10),
        height: Some(10),
        encrypted: false,
        status: MediaStatus::Available,
    }
}

fn open_room(cx: &mut TestAppContext, events: Vec<EventVm>) -> Handle {
    let (handle, view) = open_main(cx, false);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx));
        window.render_frame(cx);
        window.click("room-1", cx);
        let room = RoomId::from(ui::demo::ROOM_ID);
        view.update(cx, |view: &mut MainView, cx| view.apply_timeline(TimelineUpdate::Events { room, events, at_start: Some(true) }, cx));
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
    handle
}

fn label(cx: &mut TestAppContext, handle: Handle, id: &'static str) -> Option<String> {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        window.try_find(id).map(|found| found.label().unwrap_or_default().to_owned())
    })
    .expect("fenêtre")
}

fn click(cx: &mut TestAppContext, handle: Handle, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| window.click(id, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn long() -> String {
    "mot ".repeat(400).trim_end().to_owned()
}

#[gpui_kit::test]
fn a_long_single_paragraph_can_be_read_in_full(cx: &mut TestAppContext) {
    let events = vec![msg("a", 1, "bonjour", None), msg("b", 2, &long(), None)];
    assert!(events[1].blocks.is_empty() && !events[1].body.contains('\n'), "texte brut d'un seul tenant");
    let handle = open_room(cx, events);
    assert!(label(cx, handle, "full-0").is_none(), "message court : pas de bouton");
    assert!(label(cx, handle, "full-1").is_some(), "message long : bouton");
    click(cx, handle, "full-1");
    assert_eq!(label(cx, handle, "message-reader").as_deref(), Some("Message de Alice"));
    assert!(label(cx, handle, "message-reader-text").is_some_and(|text| text == long()), "texte complet dans le lecteur");
}

#[gpui_kit::test]
fn a_long_caption_can_be_read_in_full_and_a_short_one_gets_no_button(cx: &mut TestAppContext) {
    let events = vec![msg("a", 1, "Regarde", Some(photo())), msg("b", 2, &long(), Some(photo()))];
    let handle = open_room(cx, events);
    assert!(label(cx, handle, "full-0").is_none(), "légende courte : pas de bouton");
    assert!(label(cx, handle, "full-1").is_some(), "légende longue : bouton");
    click(cx, handle, "full-1");
    let reader = label(cx, handle, "message-reader-text").unwrap_or_default();
    assert!(reader.starts_with(&long()) && reader.contains("photo.png"), "légende entière et résumé du média");
}

#[gpui_kit::test]
fn the_button_follows_the_measured_width_far_below_any_character_threshold(cx: &mut TestAppContext) {
    // Police de test à chasse fixe (≈ 7,8 px par caractère) sur ≈ 530 px de corps : soixante caractères tiennent, quatre-vingts non,
    // alors que le résumé n'est tronqué qu'à 300.
    let handle = open_room(cx, vec![msg("a", 1, &"m".repeat(60), None), msg("b", 2, &"m".repeat(80), None)]);
    assert!(label(cx, handle, "full-0").is_none(), "60 caractères tiennent");
    assert!(label(cx, handle, "full-1").is_some(), "80 caractères sont coupés par la largeur");
}

#[gpui_kit::test]
fn rows_keep_their_height(cx: &mut TestAppContext) {
    let handle = open_room(cx, vec![msg("a", 1, "bonjour", None), msg("b", 2, &long(), None), msg("c", 3, &long(), Some(photo()))]);
    label(cx, handle, "event-0");
    cx.update_window(handle.into(), |_, window, _| {
        for row in ["event-0", "event-1", "event-2"] {
            let height = f32::from(window.find(row).bounds().size.height);
            assert!((height - EVENT_ROW_HEIGHT).abs() < 0.5 || row == "event-2", "{row} : {height}");
        }
    })
    .expect("fenêtre");
}
