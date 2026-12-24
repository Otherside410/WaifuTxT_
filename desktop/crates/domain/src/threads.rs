//! Fils de discussion (`m.thread`) : pastille sous le message d'origine, liste des fils d'un salon, ordre des messages d'un fil.

use crate::{EventId, EventVm, RoomId};

/// Ce que montre la pastille d'un fil sous son message d'origine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadBadge {
    /// Réponses, message d'origine non compris.
    pub replies: u32,
    /// Auteur de la dernière réponse, s'il est connu.
    pub latest_sender: Option<String>,
}

/// « 1 réponse », « 4 réponses ».
pub fn replies_label(replies: u32) -> String {
    format!("{replies} réponse{}", if replies > 1 { "s" } else { "" })
}

/// Fil d'un salon, dans la liste des fils.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadVm {
    /// Message d'origine.
    pub root: EventId,
    pub sender_name: String,
    /// Texte du message d'origine, sur une ligne.
    pub preview: String,
    /// Date du message d'origine, déjà formatée.
    pub time_label: String,
    pub badge: ThreadBadge,
    /// Date de la dernière réponse, et son texte.
    pub latest_time_label: String,
    pub latest_preview: String,
    /// Dernière activité, en millisecondes Unix.
    pub latest_ms: u64,
}

/// Ce que publie le suivi des fils d'un salon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadsUpdate {
    /// Fils déjà chargés ; `complete` : il n'y en a pas de plus anciens.
    List { room: RoomId, threads: Vec<ThreadVm>, complete: bool },
    Failed { room: RoomId, message: String },
}

impl ThreadsUpdate {
    pub fn room(&self) -> &RoomId {
        match self {
            Self::List { room, .. } | Self::Failed { room, .. } => room,
        }
    }
}

/// Fils du plus récemment actif au plus ancien. À activité égale, l'ordre du serveur.
pub fn sort_threads(threads: &mut [ThreadVm]) {
    threads.sort_by_key(|thread| std::cmp::Reverse(thread.latest_ms));
}

/// Sépare le message d'origine `root` des réponses, gardées dans l'ordre. L'origine passe toujours en tête, même si l'horloge
/// d'un autre serveur la date après une réponse. `None` : elle n'est pas encore chargée.
pub fn split_thread<'a>(events: &'a [EventVm], root: &EventId) -> (Option<&'a EventVm>, Vec<&'a EventVm>) {
    let is_root = |event: &&EventVm| event.event_id.as_ref() == Some(root);
    (events.iter().find(is_root), events.iter().filter(|event| !is_root(event)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EventState;

    fn event(id: &str, ts: u64) -> EventVm {
        EventVm {
            id: EventId::from(format!("local-{id}").as_str()),
            sender_name: "Bob".into(),
            sender_initials: "B".into(),
            sender_avatar: None,
            sender_id: "@bob:x".into(),
            timestamp_ms: ts,
            time_label: String::new(),
            body: id.into(),
            state: EventState::Normal,
            event_id: Some(EventId::from(id)),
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
    fn the_root_comes_first_whatever_its_date_and_replies_keep_their_order() {
        let root = EventId::from("$racine");
        // Horloge en avance : l'origine est datée après la première réponse.
        let events = [event("$1", 10), event("$racine", 20), event("$2", 30)];
        let (first, replies) = split_thread(&events, &root);
        assert_eq!(first.map(|e| e.body.as_str()), Some("$racine"));
        assert_eq!(replies.iter().map(|e| e.body.as_str()).collect::<Vec<_>>(), ["$1", "$2"]);

        let (first, replies) = split_thread(&events[2..], &root);
        assert!(first.is_none(), "origine pas encore chargée");
        assert_eq!(replies.len(), 1);
    }

    #[test]
    fn replies_are_counted_in_french() {
        assert_eq!([0, 1, 2].map(replies_label), ["0 réponse", "1 réponse", "2 réponses"]);
    }

    #[test]
    fn threads_are_sorted_by_latest_activity() {
        let thread = |root: &str, latest_ms| ThreadVm {
            root: EventId::from(root),
            sender_name: String::new(),
            preview: String::new(),
            time_label: String::new(),
            badge: ThreadBadge { replies: 1, latest_sender: None },
            latest_time_label: String::new(),
            latest_preview: String::new(),
            latest_ms,
        };
        let mut threads = [thread("$a", 5), thread("$b", 9), thread("$c", 5)];
        sort_threads(&mut threads);
        assert_eq!(threads.each_ref().map(|t| t.root.as_str()), ["$b", "$a", "$c"]);
    }
}
