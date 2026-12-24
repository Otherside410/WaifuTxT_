//! Bureau dans la vue principale : raccourcis clavier, recherche de salon, notifications et fenêtre des réglages.

use domain::{escape_notification_markup, notification_body, should_notify, DesktopSettings, IncomingMessage};
use gpui_kit::component::switch::Switch;

use super::*;
use crate::shortcuts::{shortcut_of, Shortcut, SHORTCUTS};

const VERSION: &str = concat!("WaifuChat ", env!("CARGO_PKG_VERSION"));

impl MainView {
    /// Reçoit chaque touche avant les champs de saisie, quel que soit le focus. À garder autant que la vue.
    pub(super) fn listen_to_shortcuts(window: &mut Window, cx: &mut Context<Self>) -> Subscription {
        let (this, this_window) = (cx.weak_entity(), window.window_handle());
        cx.intercept_keystrokes(move |event, window, cx| {
            let Some(shortcut) = shortcut_of(&event.keystroke).filter(|_| window.window_handle() == this_window) else {
                return;
            };
            if this.update(cx, |this, cx| this.run_shortcut(shortcut, window, cx)).unwrap_or(false) {
                cx.stop_propagation();
            }
        })
    }

    /// Exécute `shortcut` ; `false` : rien à faire ici, la touche garde son effet habituel.
    fn run_shortcut(&mut self, shortcut: Shortcut, window: &mut Window, cx: &mut Context<Self>) -> bool {
        // Une fenêtre par-dessus gère elle-même ses touches.
        if self.modal.is_open() || self.viewer.is_some() || self.reaction_picker.is_some() {
            return false;
        }
        match shortcut {
            Shortcut::Fullscreen => return false,
            Shortcut::Settings => {
                self.desktop_open = !self.desktop_open;
                cx.notify();
            }
            Shortcut::Dismiss => return self.dismiss(window, cx),
            _ if self.desktop_open => return false,
            Shortcut::FindRoom => self.room_filter.update(cx, |state, cx| {
                state.focus(window, cx);
                state.select_all(window, cx);
            }),
            Shortcut::PreviousRoom => self.step_room(false, cx),
            Shortcut::NextRoom => self.step_room(true, cx),
            Shortcut::EditLast => return self.edit_last_message(window, cx),
        }
        true
    }

    /// Échap : réglages, puis recherche, puis suppression ou modification en attente.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.desktop_open {
            self.desktop_open = false;
        } else if self.room_filter.read(cx).focus_handle(cx).is_focused(window) {
            self.room_filter.update(cx, |state, cx| state.set_value("", window, cx));
            self.composer.update(cx, |state, cx| state.focus(window, cx));
        } else if self.pending_delete.take().is_none() {
            if self.editing.is_none() {
                return false;
            }
            self.cancel_edit(window, cx);
        }
        cx.notify();
        true
    }

    /// Salons visibles dans la liste (espaces exclus), dans son ordre.
    fn listed_rooms(&self, cx: &App) -> Vec<RoomId> {
        let filter = self.room_filter_text(cx);
        match &self.rooms {
            RoomsState::Ready(rooms) => {
                rooms.iter().filter(|r| r.kind != RoomKind::Space && matches_filter(r, &filter)).map(|r| r.id.clone()).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Ouvre le salon suivant ou précédent, sans boucler ; sans salon ouvert, le premier.
    fn step_room(&mut self, forward: bool, cx: &mut Context<Self>) {
        let rooms = self.listed_rooms(cx);
        let current = self.timeline.room().and_then(|open| rooms.iter().position(|room| room == open));
        let next = match current {
            None => 0,
            Some(i) if forward => i + 1,
            Some(i) => i.saturating_sub(1),
        };
        if let Some(room) = rooms.get(next) {
            self.select(room.clone(), cx);
        }
    }

    /// Flèche haut dans le champ de message vide : modifie mon dernier message texte.
    fn edit_last_message(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let composer = self.composer.read(cx);
        if self.editing.is_some() || !composer.value().is_empty() || !composer.focus_handle(cx).is_focused(window) {
            return false;
        }
        let last = self.timeline.events().iter().rev().find(|event| event.can_edit_or_delete() && event.media.is_none());
        let Some((id, body)) = last.and_then(|event| Some((event.event_id.clone()?, event.body.clone()))) else {
            return false;
        };
        self.begin_edit(id, body, window, cx);
        true
    }

    pub(super) fn room_filter_text(&self, cx: &App) -> String {
        self.room_filter.read(cx).value().trim().to_lowercase()
    }

    /// Notification système pour `message`, si les règles le permettent (voir [`should_notify`]). `window_active` : la fenêtre est
    /// au premier plan. L'étiquette est le salon : une nouvelle remplace l'ancienne là où le système le permet.
    pub fn notify_message(&self, message: &IncomingMessage, window_active: bool, cx: &App) {
        if !should_notify(self.desktop_settings.notifications, window_active, self.timeline.room(), &message.room) {
            return;
        }
        let title = match &self.rooms {
            RoomsState::Ready(rooms) => rooms.iter().find(|room| room.id == message.room).map(|room| room.name.clone()),
            _ => None,
        };
        let body = notification_body(message);
        cx.show_system_notification(SystemNotification {
            tag: message.room.to_string().into(),
            title: title.unwrap_or_else(|| "WaifuChat".to_owned()).into(),
            body: if cfg!(target_os = "linux") { escape_notification_markup(&body) } else { body }.into(),
            actions: Vec::new(),
        });
    }

    /// Clic sur une notification : ouvre son salon, s'il est encore dans la liste.
    pub fn open_notified_room(&mut self, tag: &str, cx: &mut Context<Self>) {
        let room = RoomId::from(tag);
        if matches!(&self.rooms, RoomsState::Ready(rooms) if rooms.iter().any(|r| r.id == room)) {
            self.desktop_open = false;
            self.select(room, cx);
        }
    }

    /// Réglages en vigueur, avec l'erreur éventuelle du dernier changement.
    pub fn set_desktop_settings(&mut self, settings: DesktopSettings, error: Option<String>, cx: &mut Context<Self>) {
        self.desktop_settings = settings;
        self.desktop_error = error;
        cx.notify();
    }

    pub(super) fn desktop_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("desktop-open").label("Bureau").on_click(cx.listener(|this, _, _, cx| {
            this.desktop_open = true;
            cx.notify();
        }))
    }

    pub(super) fn desktop_window(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.desktop_open {
            return None;
        }
        let p = Palette::of(cx);
        let row = |name: &'static str, detail: &'static str, switch: Switch| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().text_color(p.text).child(name))
                        .child(div().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(detail)),
                )
                .child(switch)
        };
        let notifications = Switch::new("setting-notifications").checked(self.desktop_settings.notifications).on_click(cx.listener(
            |this, enabled: &bool, _, cx| {
                this.desktop_settings.notifications = *enabled;
                cx.emit(MainEvent::SetNotifications(*enabled));
                cx.notify();
            },
        ));
        let autostart = Switch::new("setting-autostart")
            .checked(self.desktop_settings.autostart.unwrap_or(false))
            .disabled(self.desktop_settings.autostart.is_none())
            // L'interrupteur ne bouge qu'une fois le changement fait (voir `set_desktop_settings`).
            .on_click(cx.listener(|_, enabled: &bool, _, cx| cx.emit(MainEvent::SetAutostart(*enabled))));
        let shortcuts = SHORTCUTS.iter().map(|(keys, action)| {
            div()
                .flex()
                .gap_3()
                .text_size(px(BODY_TEXT_SIZE))
                .child(div().w(px(130.0)).flex_none().text_color(p.text).child(*keys))
                .child(div().text_color(p.text_secondary).child(*action))
        });
        Some(
            div()
                .id("desktop-window")
                .absolute()
                .size_full()
                .occlude()
                .bg(p.scrim)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(460.0))
                        .flex()
                        .flex_col()
                        .gap_4()
                        .p_4()
                        .rounded_lg()
                        .bg(p.panel)
                        .border_1()
                        .border_color(p.border)
                        .child(div().text_lg().text_color(p.text).child("Réglages"))
                        .child(row(
                            "Notifications de bureau",
                            "Pour les messages des autres salons, quand la fenêtre n'est pas au premier plan.",
                            notifications,
                        ))
                        .child(row(
                            "Lancer au démarrage",
                            if self.desktop_settings.autostart.is_some() { "À l'ouverture de ta session." } else { "Non disponible ici." },
                            autostart,
                        ))
                        .children(self.desktop_error.clone().map(|message| {
                            let label = SharedString::from(message.clone());
                            div().id("desktop-error").text_sm().text_color(p.error).child(message).test_support().aria_label(label)
                        }))
                        .child(div().flex().flex_col().gap_1().children(shortcuts))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .id("desktop-version")
                                        .flex_1()
                                        .text_size(px(META_TEXT_SIZE))
                                        .text_color(p.text_secondary)
                                        .child(VERSION)
                                        .test_support()
                                        .aria_label(VERSION),
                                )
                                .child(Button::new("desktop-close").label("Fermer").on_click(cx.listener(|this, _, _, cx| {
                                    this.desktop_open = false;
                                    cx.notify();
                                }))),
                        ),
                )
                .test_support()
                .aria_label("Réglages")
                .into_any_element(),
        )
    }
}

/// Le nom de `room` contient-il `filter` (déjà en minuscules) ?
pub(super) fn matches_filter(room: &RoomVm, filter: &str) -> bool {
    room.name.to_lowercase().contains(filter)
}
