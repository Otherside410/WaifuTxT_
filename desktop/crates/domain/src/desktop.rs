//! Intégration au bureau : réglages, et règles des notifications de messages.

use crate::{EventId, RoomId};

/// Longueur maximale du texte d'une notification, en caractères.
const MAX_EXCERPT_CHARS: usize = 160;

/// Réglages de bureau montrés à l'utilisateur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopSettings {
    pub notifications: bool,
    /// Lancement à l'ouverture de session ; `None` : pas pris en charge sur ce système.
    pub autostart: Option<bool>,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self { notifications: true, autostart: None }
    }
}

/// Message reçu que les règles de notification du compte (salons en sourdine compris) signalent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingMessage {
    pub room: RoomId,
    pub event_id: EventId,
    pub sender: String,
    pub text: String,
}

/// Faut-il afficher une notification pour un message de `room` ? Jamais pour le salon ouvert, ni quand la fenêtre est au
/// premier plan : la liste des salons montre déjà le non-lu.
pub fn should_notify(enabled: bool, window_active: bool, open_room: Option<&RoomId>, room: &RoomId) -> bool {
    enabled && !window_active && open_room != Some(room)
}

/// Corps d'une notification : « Bob : texte », sur une ligne, tronqué.
pub fn notification_body(message: &IncomingMessage) -> String {
    let text = message.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let excerpt = match text.char_indices().nth(MAX_EXCERPT_CHARS) {
        Some((cut, _)) => format!("{}…", text[..cut].trim_end()),
        None => text,
    };
    format!("{} : {excerpt}", message.sender)
}

/// Le corps d'une notification freedesktop est interprété comme du balisage (`<b>`, `<a>`, `<img>`) : un message reçu ne doit rien
/// pouvoir y glisser.
pub fn escape_notification_markup(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(text: &str) -> IncomingMessage {
        IncomingMessage { room: RoomId::from("!a"), event_id: EventId::from("$1"), sender: "Bob".into(), text: text.into() }
    }

    #[test]
    fn the_open_room_never_notifies() {
        let (open, other) = (RoomId::from("!ouvert"), RoomId::from("!autre"));
        for enabled in [true, false] {
            for active in [true, false] {
                assert!(!should_notify(enabled, active, Some(&open), &open), "salon ouvert, fenêtre active = {active}");
            }
        }
        assert!(should_notify(true, false, Some(&open), &other));
        assert!(should_notify(true, false, None, &other));
    }

    #[test]
    fn nothing_is_notified_in_the_foreground_or_when_disabled() {
        let room = RoomId::from("!a");
        assert!(!should_notify(true, true, None, &room));
        assert!(!should_notify(false, false, None, &room));
    }

    #[test]
    fn the_body_is_one_truncated_line_naming_the_sender() {
        assert_eq!(notification_body(&message(" salut\n\n  à tous ")), "Bob : salut à tous");
        let long = notification_body(&message(&"é".repeat(500)));
        assert_eq!(long.chars().count(), "Bob : ".len() + MAX_EXCERPT_CHARS + 1);
    }

    #[test]
    fn markup_received_in_a_message_is_neutralized() {
        assert_eq!(escape_notification_markup("<a href=\"x\">&amp;</a>"), "&lt;a href=\"x\"&gt;&amp;amp;&lt;/a&gt;");
    }
}
