//! Bureau (GH61) : raccourcis, recherche de salon, réglages, notifications et barre de titre. Rendu headless : la plateforme de test
//! retient les notifications sans les montrer.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{close_modal_and_open, open_main};
use domain::{DesktopSettings, EventId, IncomingMessage, RoomId};
use gpui_kit::base::Root;
use gpui_kit::test::{TestQueryExt, TestWindowExt};
use gpui_kit::{AppContext, Entity, Keystroke, TestAppContext, WindowHandle};
use ui::demo::{DM_ID, ROOM_ID};
use ui::{MainEvent, MainView, RoomsState, WindowFrame};

type Handle = WindowHandle<Root>;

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

fn click(cx: &mut TestAppContext, handle: Handle, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| window.click(id, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn shown(cx: &mut TestAppContext, handle: Handle, id: &'static str) -> bool {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).is_some()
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

fn selected(cx: &mut TestAppContext, view: &Entity<MainView>) -> Option<String> {
    cx.update(|cx| view.read(cx).selected().map(ToString::to_string))
}

/// Mode réel sans client, trois salons ; renvoie les événements émis, en texte.
fn open_real(cx: &mut TestAppContext) -> (Handle, Entity<MainView>, Rc<RefCell<Vec<String>>>) {
    let (handle, view) = open_main(cx, false);
    let log = Rc::new(RefCell::new(Vec::new()));
    let sink = Rc::clone(&log);
    cx.update(|cx| {
        cx.set_app_identity("test", "WaifuChat");
        cx.subscribe(&view, move |_, event: &MainEvent, _| sink.borrow_mut().push(format!("{event:?}"))).detach();
        view.update(cx, |view, cx| view.set_rooms(RoomsState::Ready(ui::demo::demo_rooms()), cx));
    });
    (handle, view, log)
}

fn receive(cx: &mut TestAppContext, view: &Entity<MainView>, room: &str, text: &str, window_active: bool) {
    let message = IncomingMessage { room: RoomId::from(room), event_id: EventId::from("$1"), sender: "Bob".into(), text: text.into() };
    cx.update(|cx| view.update(cx, |view, cx| view.notify_message(&message, window_active, cx)));
}

#[gpui_kit::test]
fn a_message_notifies_unless_its_room_is_open_or_the_window_is_in_front(cx: &mut TestAppContext) {
    let (handle, view, _log) = open_real(cx);
    click(cx, handle, "room-1");
    receive(cx, &view, ROOM_ID, "salon ouvert", false);
    receive(cx, &view, DM_ID, "fenêtre au premier plan", true);
    assert!(cx.shown_system_notifications().is_empty(), "le salon ouvert ne notifie jamais");

    receive(cx, &view, DM_ID, "salut\n<b>toi</b>", false);
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 1);
    assert_eq!((shown[0].title.as_ref(), shown[0].tag.as_ref()), ("Alice Demo", DM_ID));
    let expected = if cfg!(target_os = "linux") { "Bob : salut &lt;b&gt;toi&lt;/b&gt;" } else { "Bob : salut <b>toi</b>" };
    assert_eq!(shown[0].body.as_ref(), expected);

    cx.update(|cx| view.update(cx, |view, cx| {
        view.set_desktop_settings(DesktopSettings { notifications: false, autostart: None }, None, cx);
    }));
    receive(cx, &view, DM_ID, "désactivées", false);
    assert_eq!(cx.shown_system_notifications().len(), 1);
}

#[gpui_kit::test]
fn a_clicked_notification_opens_its_room_if_it_still_exists(cx: &mut TestAppContext) {
    let (_handle, view, log) = open_real(cx);
    cx.update(|cx| view.update(cx, |view, cx| view.open_notified_room("!quitte:demo", cx)));
    assert_eq!(selected(cx, &view), None);
    cx.update(|cx| view.update(cx, |view, cx| view.open_notified_room(DM_ID, cx)));
    assert_eq!(selected(cx, &view).as_deref(), Some(DM_ID));
    assert!(log.borrow().iter().any(|e| e.starts_with("SelectRoom")), "la timeline est demandée : {:?}", log.borrow());
}

#[gpui_kit::test]
fn alt_arrows_walk_through_the_listed_rooms_without_wrapping(cx: &mut TestAppContext) {
    let (handle, view, _log) = open_real(cx);
    key(cx, handle, "alt-down");
    assert_eq!(selected(cx, &view).as_deref(), Some(ROOM_ID), "l'espace est sauté");
    click(cx, handle, "composer");
    key(cx, handle, "alt-down");
    assert_eq!(selected(cx, &view).as_deref(), Some(DM_ID), "même depuis le champ de message");
    key(cx, handle, "alt-down");
    assert_eq!(selected(cx, &view).as_deref(), Some(DM_ID), "dernier salon : on y reste");
    key(cx, handle, "alt-up");
    key(cx, handle, "alt-up");
    assert_eq!(selected(cx, &view).as_deref(), Some(ROOM_ID));
}

#[gpui_kit::test]
fn ctrl_k_filters_the_rooms_and_escape_clears_the_search(cx: &mut TestAppContext) {
    let (handle, _view, _log) = open_real(cx);
    key(cx, handle, "ctrl-k");
    cx.update_window(handle.into(), |_, window, cx| window.input("GÉNÉ", cx)).expect("fenêtre");
    cx.run_until_parked();
    assert!(shown(cx, handle, "room-1") && !shown(cx, handle, "room-0") && !shown(cx, handle, "room-2"));
    cx.update_window(handle.into(), |_, window, cx| window.input("xyz", cx)).expect("fenêtre");
    cx.run_until_parked();
    assert!(shown(cx, handle, "rooms-no-match"));
    key(cx, handle, "escape");
    // L'espace (`room-0`) est dans le rail depuis la gestion des salons (GH59), plus dans la liste.
    assert!(shown(cx, handle, "room-1") && shown(cx, handle, "room-2"));
}

#[gpui_kit::test]
fn up_in_an_empty_composer_edits_my_last_message_and_escape_cancels(cx: &mut TestAppContext) {
    let (handle, _view) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");
    click(cx, handle, "composer");
    key(cx, handle, "up");
    assert!(shown(cx, handle, "edit-banner"));
    assert_eq!(draft(cx, handle), "Message de démonstration n°199");
    key(cx, handle, "escape");
    assert!(!shown(cx, handle, "edit-banner"));
    assert_eq!(draft(cx, handle), "");

    cx.update_window(handle.into(), |_, window, cx| window.input("brouillon", cx)).expect("fenêtre");
    key(cx, handle, "up");
    assert!(!shown(cx, handle, "edit-banner"), "champ rempli : la flèche déplace le curseur");
    assert_eq!(draft(cx, handle), "brouillon");
}

#[gpui_kit::test]
fn ctrl_comma_toggles_the_settings_and_the_switches_report_changes(cx: &mut TestAppContext) {
    let (handle, view, log) = open_real(cx);
    key(cx, handle, "ctrl-,");
    assert!(shown(cx, handle, "desktop-window"));
    let version = cx.update_window(handle.into(), |_, window, _| window.find("desktop-version").label().map(str::to_owned)).expect("fenêtre");
    assert_eq!(version, Some(format!("WaifuChat {}", env!("CARGO_PKG_VERSION"))));
    click(cx, handle, "setting-autostart");
    assert!(log.borrow().is_empty(), "système non pris en charge : sans effet");
    cx.update(|cx| view.update(cx, |view, cx| {
        view.set_desktop_settings(DesktopSettings { notifications: true, autostart: Some(false) }, None, cx);
    }));
    click(cx, handle, "setting-autostart");
    click(cx, handle, "setting-notifications");
    assert_eq!(*log.borrow(), ["SetAutostart(true)", "SetNotifications(false)"]);
    cx.update(|cx| view.update(cx, |view, cx| view.set_desktop_settings(DesktopSettings::default(), Some("refusé".into()), cx)));
    assert!(shown(cx, handle, "desktop-error"));
    key(cx, handle, "ctrl-,");
    assert!(!shown(cx, handle, "desktop-window"));
    click(cx, handle, "desktop-open");
    key(cx, handle, "escape");
    assert!(!shown(cx, handle, "desktop-window"));
}

#[gpui_kit::test]
fn an_open_dialog_keeps_its_own_keys(cx: &mut TestAppContext) {
    let (handle, _view) = open_main(cx, true);
    assert!(shown(cx, handle, "recovery-modal"));
    key(cx, handle, "ctrl-,");
    assert!(!shown(cx, handle, "desktop-window"));
}

#[gpui_kit::test]
fn f11_toggles_fullscreen_and_hides_the_title_bar(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let window = cx.update(|cx| {
        let (window, _) = gpui_kit::open_window(WindowFrame::window_options("WaifuChat"), cx, |window, cx| {
            let main = cx.new(|cx| MainView::new("@test:local".to_owned(), window, cx));
            cx.new(|cx| WindowFrame::new(main, window, cx))
        })
        .expect("fenêtre de test");
        window.downcast::<Root>().expect("Root")
    });
    let fullscreen = |cx: &mut TestAppContext| cx.update_window(window.into(), |_, window, _| window.is_fullscreen()).expect("fenêtre");
    let bar = shown(cx, window, "title-bar");
    assert!(shown(cx, window, "window-content"));
    key(cx, window, "f11");
    assert!(fullscreen(cx));
    assert!(!shown(cx, window, "title-bar"));
    key(cx, window, "f11");
    assert!(!fullscreen(cx));
    assert_eq!(shown(cx, window, "title-bar"), bar, "la barre revient");
}
