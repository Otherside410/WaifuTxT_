//! Messages épinglés d'un salon (`m.room.pinned_events`).

use crate::{EventId, EventState, EventVm, MediaPayload, RoomId};

/// Ce que l'on sait d'un message épinglé, désigné par son seul identifiant dans l'état du salon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinnedContent {
    Loading,
    /// Lu ; un message supprimé reste épinglé, avec son texte de remplacement.
    Message(Box<EventVm>),
    /// Le serveur ne le connaît pas, ou ne nous le montre pas.
    Missing,
    /// Serveur injoignable : on n'en sait rien pour l'instant.
    Unavailable,
}

/// Ligne du panneau des messages épinglés.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedVm {
    pub event_id: EventId,
    /// Date déjà formatée ; vide tant que le message n'est pas lu.
    pub date_label: String,
    pub content: PinnedContent,
}

/// Demande de l'UI au suivi des épingles du salon affiché.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinCommand {
    /// Panneau ouvert : lire les messages. Fermé, seuls leurs identifiants sont suivis.
    Open,
    Close,
    Pin(EventId),
    Unpin(EventId),
}

/// Ce que publie le suivi des épingles.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PinsUpdate {
    /// Épingles dans l'ordre où elles ont été posées, et mon droit d'en changer.
    State { room: RoomId, pinned: Vec<EventId>, can_pin: bool },
    Messages { room: RoomId, messages: Vec<PinnedVm> },
    /// Photo ou image d'un message épinglé.
    Media { room: RoomId, key: String, payload: MediaPayload },
    /// Une épingle n'a pas pu être posée ou retirée.
    Failed { room: RoomId, message: String },
}

impl PinsUpdate {
    pub fn room(&self) -> &RoomId {
        match self {
            Self::State { room, .. } | Self::Messages { room, .. } | Self::Media { room, .. } | Self::Failed { room, .. } => room,
        }
    }
}

/// Action proposée sur un message de la timeline : l'épingler ou le désépingler. `None` sans le droit, ou pour un message qui n'est
/// pas confirmé et lisible (écho local, supprimé, indéchiffrable).
pub fn pin_action(event: &EventVm, pinned: &[EventId], can_pin: bool) -> Option<PinCommand> {
    let event_id = event.event_id.clone().filter(|_| can_pin && event.state == EventState::Normal)?;
    Some(if pinned.contains(&event_id) { PinCommand::Unpin(event_id) } else { PinCommand::Pin(event_id) })
}

/// Liste à écrire pour `command`, ou `None` si elle ne change rien. Une nouvelle épingle va à la fin, comme sur le web.
pub fn edit_pins(pinned: &[EventId], command: &PinCommand) -> Option<Vec<EventId>> {
    match command {
        PinCommand::Pin(event_id) if !pinned.contains(event_id) => Some(pinned.iter().chain([event_id]).cloned().collect()),
        PinCommand::Unpin(event_id) if pinned.contains(event_id) => Some(pinned.iter().filter(|id| *id != event_id).cloned().collect()),
        _ => None,
    }
}

/// Libellé du bouton d'en-tête : « Épinglés », « Épinglés (2) ».
pub fn pins_label(count: usize) -> String {
    if count == 0 { "Épinglés".to_owned() } else { format!("Épinglés ({count})") }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(id: Option<&str>, state: EventState) -> EventVm {
        EventVm {
            id: EventId::from("local"),
            sender_name: "Bob".into(),
            sender_initials: "B".into(),
            sender_avatar: None,
            sender_id: "@bob:x".into(),
            timestamp_ms: 1,
            time_label: String::new(),
            body: String::new(),
            state,
            event_id: id.map(EventId::from),
            is_own: false,
            edited: false,
            read_by: Vec::new(),
            reply: None,
            mentions: Vec::new(),
            blocks: Vec::new(),
            media: None,
        }
    }

    #[test]
    fn pinning_is_offered_only_with_the_right_and_on_a_readable_message() {
        let pinned = [EventId::from("$a")];
        let action = |id, state, can_pin| pin_action(&event(id, state), &pinned, can_pin);
        assert_eq!(action(Some("$a"), EventState::Normal, true), Some(PinCommand::Unpin("$a".into())));
        assert_eq!(action(Some("$b"), EventState::Normal, true), Some(PinCommand::Pin("$b".into())));
        assert_eq!(action(Some("$b"), EventState::Normal, false), None);
        assert_eq!(action(None, EventState::Local, true), None);
        for state in [EventState::Supprime, EventState::Indechiffrable, EventState::EchecEnvoi] {
            assert_eq!(action(Some("$b"), state, true), None, "{state:?}");
        }
    }

    #[test]
    fn a_new_pin_goes_last_and_useless_changes_are_not_written() {
        let ids = |list: &[&str]| list.iter().copied().map(EventId::from).collect::<Vec<_>>();
        let pinned = ids(&["$b", "$a"]);
        assert_eq!(edit_pins(&pinned, &PinCommand::Pin("$c".into())), Some(ids(&["$b", "$a", "$c"])));
        assert_eq!(edit_pins(&pinned, &PinCommand::Unpin("$b".into())), Some(ids(&["$a"])));
        for command in [PinCommand::Pin("$a".into()), PinCommand::Unpin("$c".into()), PinCommand::Open, PinCommand::Close] {
            assert_eq!(edit_pins(&pinned, &command), None, "{command:?}");
        }
    }

    #[test]
    fn the_button_counts_the_pins() {
        assert_eq!([0, 1, 12].map(pins_label), ["Épinglés", "Épinglés (1)", "Épinglés (12)"]);
    }
}
