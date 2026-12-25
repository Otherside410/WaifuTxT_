//! Texte coupé (issue #86) : un long paragraphe d'un seul tenant et une légende de média longue doivent rester lisibles en entier
//! (« Voir tout »), sans bouton superflu sur un texte court. Rendu headless, aucun réseau.

mod common;

use common::open_main_wide;
use domain::{EventId, EventState, EventVm, MediaKind, MediaPayload, MediaStatus, MediaVm, RoomId, TimelineUpdate};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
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
    open_room_wide(cx, events, 1200.0).0
}

fn open_room_wide(cx: &mut TestAppContext, events: Vec<EventVm>, width: f32) -> (Handle, Entity<MainView>) {
    let (handle, view) = open_main_wide(cx, false, width);
    cx.update_window(handle.into(), |_, window, cx| {
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx));
        window.render_frame(cx);
        window.click("room-1", cx);
    })
    .expect("fenêtre");
    show(cx, handle, &view, events);
    (handle, view)
}

fn show(cx: &mut TestAppContext, handle: Handle, view: &Entity<MainView>, events: Vec<EventVm>) {
    cx.update_window(handle.into(), |_, window, cx| {
        let room = RoomId::from(ui::demo::ROOM_ID);
        view.update(cx, |view: &mut MainView, cx| view.apply_timeline(TimelineUpdate::Events { room, events, at_start: Some(true) }, cx));
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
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
fn a_failed_message_and_the_caption_of_an_unavailable_media_can_be_read_in_full(cx: &mut TestAppContext) {
    let failed = EventVm { state: EventState::EchecEnvoi, event_id: None, is_own: true, ..msg("a", 1, &long(), None) };
    let (handle, view) = open_room_wide(cx, vec![failed, msg("b", 2, &long(), Some(photo()))], 1200.0);
    let update = TimelineUpdate::Media { room: RoomId::from(ui::demo::ROOM_ID), key: photo().key, payload: MediaPayload::Failed("404".into()) };
    cx.update_window(handle.into(), |_, _, cx| view.update(cx, |view: &mut MainView, cx| view.apply_timeline(update, cx))).expect("fenêtre");
    let body = label(cx, handle, "body-1").unwrap_or_default();
    assert!(body.contains(domain::MEDIA_UNAVAILABLE), "{body}");
    assert!(label(cx, handle, "full-0").is_some(), "envoi échoué : bouton");
    assert!(label(cx, handle, "full-1").is_some(), "média indisponible : bouton");
    click(cx, handle, "full-1");
    assert!(label(cx, handle, "message-reader-text").is_some_and(|text| text.starts_with(&long())), "légende entière");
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
            assert!((height - EVENT_ROW_HEIGHT).abs() < 0.5, "{row} : {height}");
        }
    })
    .expect("fenêtre");
}

/// Largeur d'un caractère de la police des tests (chasse fixe).
const CHAR_WIDTH: f32 = 7.8;

/// Place réelle du corps de la ligne 1 (largeur de l'élément rendu) en caractères entiers.
fn body_capacity(cx: &mut TestAppContext, handle: Handle) -> usize {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        (f32::from(window.find("body-1").bounds().size.width) / CHAR_WIDTH).floor() as usize
    })
    .expect("fenêtre")
}

/// Pour la ligne 1 construite par `build(n)` (corps affiché de `n` caractères) : le bouton doit apparaître exactement quand le corps
/// dépasse la place réellement laissée par la ligne, à un caractère près (7,8 px) de chaque côté.
fn the_button_appears_where_the_text_stops_fitting(cx: &mut TestAppContext, width: f32, build: &dyn Fn(usize, usize) -> Vec<EventVm>) {
    let (handle, _view) = open_room_wide(cx, build(0, 10), width);
    assert!(label(cx, handle, "full-1").is_none(), "texte très court");
    let capacity = body_capacity(cx, handle);
    assert!(capacity > 20, "{capacity}");
    for (chars, expected) in [(capacity - 1, false), (capacity + 2, true)] {
        let (handle, _view) = open_room_wide(cx, build(0, chars), width);
        assert_eq!(label(cx, handle, "full-1").is_some(), expected, "{chars} caractères pour une place de {capacity}");
    }
}

fn anchor(version: usize) -> EventVm {
    msg(&format!("anchor{version}"), 1, "bonjour", None)
}

#[gpui_kit::test]
fn the_available_width_matches_the_real_body_of_a_plain_row(cx: &mut TestAppContext) {
    the_button_appears_where_the_text_stops_fitting(cx, 1200.0, &|version, chars| {
        vec![anchor(version), msg(&format!("t{version}"), 2, &"m".repeat(chars), None)]
    });
}

#[gpui_kit::test]
fn the_available_width_matches_the_real_body_of_a_media_row(cx: &mut TestAppContext) {
    // Texte affiché : « légende — résumé » ; la vignette (44 px) et son espace (12 px) ne sont pas à la disposition du corps.
    let summary = photo().summary().chars().count();
    the_button_appears_where_the_text_stops_fitting(cx, 1200.0, &|version, chars| {
        let caption = "m".repeat(chars.saturating_sub(summary + 3).max(1));
        vec![anchor(version), msg(&format!("t{version}"), 2, &caption, Some(photo()))]
    });
}

#[gpui_kit::test]
fn the_available_width_matches_the_real_body_of_a_group_row_with_a_status(cx: &mut TestAppContext) {
    // « modifié » s'affiche à droite du corps d'une suite de groupe : sa largeur mesurée n'est pas à la disposition du corps.
    the_button_appears_where_the_text_stops_fitting(cx, 1200.0, &|version, chars| {
        let edited = EventVm { edited: true, ..msg(&format!("t{version}"), 2, &"m".repeat(chars), None) };
        vec![anchor(version), edited]
    });
}

#[gpui_kit::test]
fn a_summary_cut_at_300_characters_gets_the_button_even_when_the_window_is_wide_enough_for_them(cx: &mut TestAppContext) {
    // 301 caractères mis en forme : 300 + « … » ≈ 2 350 px, qui tiennent dans une fenêtre de 3 600 px.
    let formatted = |count: usize| format!("**{}**", "m".repeat(count));
    let handle = open_room_wide(cx, vec![msg("a", 1, &formatted(300), None), msg("b", 2, &formatted(301), None)], 3600.0).0;
    let body = cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        f32::from(window.find("body-1").bounds().size.width)
    });
    assert!(body.expect("fenêtre") > 301.0 * CHAR_WIDTH, "le résumé tient sur la ligne : seule la troncature justifie le bouton");
    assert!(label(cx, handle, "full-0").is_none(), "300 caractères : résumé complet");
    assert!(label(cx, handle, "full-1").is_some(), "301 caractères : résumé tronqué à 300");
}
