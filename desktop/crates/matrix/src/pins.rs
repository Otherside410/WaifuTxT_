//! Messages épinglés du salon affiché : suivi de `m.room.pinned_events` et de mon droit de le modifier, lecture des messages, écriture.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use chrono::{DateTime, Local, TimeZone};
use domain::{edit_pins, initials, EventId, EventState, EventVm, PinCommand, PinnedContent, PinnedVm, PinsUpdate, RoomId};
use futures_util::{Stream, StreamExt};
use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::room::pinned_events::RoomPinnedEventsEventContent;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::{EventId as SdkEventId, OwnedEventId, RoomId as SdkRoomId};
use matrix_sdk::{Client, Room};
use matrix_sdk_ui::timeline::{MsgLikeKind, RoomExt, Timeline, TimelineFocus};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

use crate::error::MatrixError;
use crate::media::MediaCache;
use crate::timeline::{plain_text, sender_name, snapshot, ImageFetcher};

/// Panneau ouvert. La timeline du SDK apporte les messages avec leurs modifications et suppressions, mais tait ceux qu'elle n'a pas pu
/// lire, et n'en garde qu'un nombre limité : chaque absent est donc demandé à part.
struct OpenPanel {
    timeline: Arc<Timeline>,
    changes: Pin<Box<dyn Stream<Item = ()> + Send>>,
    asked: HashMap<EventId, PinnedContent>,
}

/// Suit les épingles de `room` jusqu'à la fermeture de `commands`.
pub async fn run_pins(
    client: Client,
    room: RoomId,
    mut commands: UnboundedReceiver<PinCommand>,
    cache: Arc<MediaCache>,
    publish: impl Fn(PinsUpdate),
) {
    let sdk_room = SdkRoomId::parse(room.as_str()).ok().and_then(|id| client.get_room(&id));
    // Salon inconnu : la timeline l'annonce déjà.
    let Some(sdk_room) = sdk_room else { return };
    let failed = |message: String| publish(PinsUpdate::Failed { room: room.clone(), message });
    let (images_tx, mut images) = unbounded_channel();
    let mut fetcher = ImageFetcher::new(client.clone(), cache, images_tx);
    let (found_tx, mut found) = unbounded_channel();
    // Tout changement du salon passe par là : épingles et droits compris.
    let mut infos = sdk_room.subscribe_info();
    let mut pinned = event_ids(sdk_room.pinned_event_ids());
    let mut can_pin = can_pin_in(&sdk_room).await;
    // Liste remplacée par ma dernière écriture : la synchronisation peut la redonner tant qu'elle n'a pas vu passer la nouvelle.
    let mut superseded: Option<Vec<EventId>> = None;
    let mut panel: Option<OpenPanel> = None;
    publish(PinsUpdate::State { room: room.clone(), pinned: pinned.clone(), can_pin });

    loop {
        let (mut state_changed, mut messages_changed) = (false, false);
        tokio::select! {
            info = infos.next() => {
                if info.is_none() {
                    return;
                }
                let (synced, allowed) = (event_ids(sdk_room.pinned_event_ids()), can_pin_in(&sdk_room).await);
                if superseded.as_ref() != Some(&synced) {
                    superseded = None;
                    if synced != pinned {
                        pinned = synced;
                        (state_changed, messages_changed) = (true, true);
                    }
                }
                if allowed != can_pin {
                    can_pin = allowed;
                    state_changed = true;
                }
            }
            command = commands.recv() => match command {
                Some(PinCommand::Open) => match open(&sdk_room).await {
                    Ok(opened) => {
                        panel = Some(opened);
                        messages_changed = true;
                    }
                    Err(message) => failed(message),
                },
                Some(PinCommand::Close) => panel = None,
                Some(command) => match write(&sdk_room, &pinned, &command).await {
                    Ok(Some(written)) => {
                        superseded = Some(std::mem::replace(&mut pinned, written));
                        (state_changed, messages_changed) = (true, true);
                    }
                    Ok(None) => {}
                    Err(message) => failed(message),
                },
                None => return,
            },
            Some(()) = next_change(&mut panel) => messages_changed = true,
            Some((event_id, content)) = found.recv() => {
                if let Some(panel) = &mut panel {
                    panel.asked.insert(event_id, content);
                    messages_changed = true;
                }
            }
            Some((key, payload)) = images.recv() => publish(PinsUpdate::Media { room: room.clone(), key, payload }),
        }
        if state_changed {
            publish(PinsUpdate::State { room: room.clone(), pinned: pinned.clone(), can_pin });
        }
        if let Some(panel) = panel.as_mut().filter(|_| messages_changed) {
            let items = panel.timeline.items().await;
            let (events, requests) = snapshot(items.iter(), client.user_id());
            fetcher.request(requests);
            let messages = messages(&pinned, events, panel, &sdk_room, &found_tx);
            publish(PinsUpdate::Messages { room: room.clone(), messages });
        }
    }
}

/// Prochain changement des messages ; attend sans fin si le panneau est fermé.
async fn next_change(panel: &mut Option<OpenPanel>) -> Option<()> {
    match panel {
        Some(panel) => panel.changes.next().await,
        None => std::future::pending().await,
    }
}

fn event_ids(ids: Option<Vec<OwnedEventId>>) -> Vec<EventId> {
    ids.unwrap_or_default().iter().map(|id| EventId::from(id.as_str())).collect()
}

/// Niveau exigé : celui de `m.room.pinned_events` s'il est fixé, sinon celui des états en général.
async fn can_pin_in(room: &Room) -> bool {
    room.power_levels_or_default().await.user_can_send_state(room.own_user_id(), StateEventType::RoomPinnedEvents)
}

async fn open(room: &Room) -> Result<OpenPanel, String> {
    let timeline = room.timeline_builder().with_focus(TimelineFocus::PinnedEvents).build().await;
    let timeline = timeline.map_err(|err| format!("Messages épinglés illisibles : {}", MatrixError::Other(err.to_string())))?;
    let (_, changes) = timeline.subscribe().await;
    Ok(OpenPanel { timeline: Arc::new(timeline), changes: Box::pin(changes.map(|_| ())), asked: HashMap::new() })
}

/// Écrit la liste modifiée par `command` ; `None` si elle l'était déjà. Part de `pinned`, qui contient mes écritures pas encore
/// revenues par la synchronisation : deux épingles posées coup sur coup restent toutes deux.
async fn write(room: &Room, pinned: &[EventId], command: &PinCommand) -> Result<Option<Vec<EventId>>, String> {
    // Liste jamais reçue, ou illisible pour le SDK (un seul identifiant invalide suffit) : écrire sans la lire effacerait les épingles
    // des autres.
    let unread = if pinned.is_empty() && room.pinned_event_ids().is_none() {
        let list = room.load_pinned_events().await;
        Some(event_ids(list.map_err(|_| "La liste des épingles de ce salon est illisible : rien n'a été modifié.".to_owned())?))
    } else {
        None
    };
    let Some(list) = edit_pins(unread.as_deref().unwrap_or(pinned), command) else {
        return Ok(None);
    };
    let ids = list.iter().filter_map(|id| SdkEventId::parse(id.as_str()).ok()).collect();
    match room.send_state_event(RoomPinnedEventsEventContent::new(ids)).await {
        Ok(_) => Ok(Some(list)),
        Err(err) => {
            let reason = match err.client_api_error_kind() {
                Some(ErrorKind::Forbidden) => "tu n'as pas le droit d'épingler dans ce salon.".to_owned(),
                _ => MatrixError::from(err).to_string(),
            };
            let action = if matches!(command, PinCommand::Pin(_)) { "Épinglage" } else { "Désépinglage" };
            Err(format!("{action} impossible : {reason}"))
        }
    }
}

/// Une ligne par épingle, dans l'ordre de la liste. Un message que la timeline n'a pas est demandé une fois au serveur.
fn messages(
    pinned: &[EventId],
    mut events: Vec<EventVm>,
    panel: &mut OpenPanel,
    room: &Room,
    found: &UnboundedSender<(EventId, PinnedContent)>,
) -> Vec<PinnedVm> {
    let now = Local::now();
    let mut line = |event_id: &EventId| {
        let content = match events.iter().position(|event| event.event_id.as_ref() == Some(event_id)) {
            Some(index) => PinnedContent::Message(Box::new(events.swap_remove(index))),
            None => panel.asked.get(event_id).cloned().unwrap_or_else(|| {
                panel.asked.insert(event_id.clone(), PinnedContent::Loading);
                let (event_id, room, found) = (event_id.clone(), room.clone(), found.clone());
                let timeline = Arc::clone(&panel.timeline);
                tokio::spawn(async move {
                    let content = fetch(&room, &timeline, &event_id).await;
                    let _ = found.send((event_id, content));
                });
                PinnedContent::Loading
            }),
        };
        let date_label = match &content {
            PinnedContent::Message(event) => day_label(event.timestamp_ms, &now),
            _ => String::new(),
        };
        PinnedVm { event_id: event_id.clone(), date_label, content }
    };
    pinned.iter().map(&mut line).collect()
}

/// Lit un seul message, dans le cache ou sur le serveur.
async fn fetch(room: &Room, timeline: &Timeline, event_id: &EventId) -> PinnedContent {
    let Ok(id) = SdkEventId::parse(event_id.as_str()) else {
        return PinnedContent::Missing;
    };
    let event = match room.load_or_fetch_event(&id, Some(RequestConfig::short_retry())).await {
        Ok(event) => event,
        // Une réponse du serveur, quelle qu'elle soit, est un refus ; sans réponse, on n'en sait rien.
        Err(err) if err.client_api_error_kind().is_some() => return PinnedContent::Missing,
        Err(_) => return PinnedContent::Unavailable,
    };
    let Ok(Some(event)) = timeline.make_replied_to(event).await else {
        return PinnedContent::Missing;
    };
    let Some(content) = event.content.as_msglike() else {
        return PinnedContent::Missing;
    };
    let sender_name = sender_name(&event.sender, &event.sender_profile);
    PinnedContent::Message(Box::new(EventVm {
        id: event_id.clone(),
        sender_initials: initials(&sender_name),
        sender_name,
        sender_avatar: None,
        sender_id: event.sender.to_string(),
        timestamp_ms: u64::from(event.timestamp.0),
        time_label: String::new(),
        body: plain_text(&content.kind),
        state: match content.kind {
            MsgLikeKind::Redacted => EventState::Supprime,
            MsgLikeKind::UnableToDecrypt(_) => EventState::Indechiffrable,
            _ => EventState::Normal,
        },
        event_id: Some(event_id.clone()),
        is_own: event.sender == room.own_user_id(),
        edited: false,
        read_by: Vec::new(),
        reply: None,
        mentions: Vec::new(),
        blocks: Vec::new(),
        media: None,
    }))
}

/// Date lisible, comme sur le web : « 14:05 » aujourd'hui, « Hier 14:05 », sinon « 24/12/2026 14:05 ». Vide si elle est hors bornes.
fn day_label<Tz: TimeZone>(timestamp_ms: u64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let date = i64::try_from(timestamp_ms).ok().and_then(DateTime::from_timestamp_millis);
    let Some(date) = date.map(|date| date.with_timezone(&now.timezone())) else {
        return String::new();
    };
    let days = now.date_naive().signed_duration_since(date.date_naive()).num_days();
    let format = match days {
        0 => "%H:%M",
        1 => "Hier %H:%M",
        _ => "%d/%m/%Y %H:%M",
    };
    date.format(format).to_string()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;
    use std::time::Duration;

    use chrono::Utc;
    use matrix_sdk::config::SyncSettings;
    use serde_json::{json, Value};

    use super::*;
    use crate::client::resume;
    use crate::test_support::{fake_server, seed_store, temp_dir, Request, Requests};

    const ROOM: &str = "!salon:localhost";

    fn message(id: &str, sender: &str, ts: u64, body: &str) -> Value {
        json!({ "type": "m.room.message", "event_id": id, "sender": sender, "origin_server_ts": ts, "room_id": ROOM,
            "content": { "msgtype": "m.text", "body": body } })
    }

    fn state(kind: &str, key: &str, id: &str, content: Value) -> Value {
        json!({ "type": kind, "state_key": key, "sender": "@bob:localhost", "event_id": id, "origin_server_ts": 1, "content": content })
    }

    /// Droits du salon : moi à 50, et `rules` en plus.
    fn levels(id: &str, rules: Value) -> Value {
        let mut content = json!({ "users": { "@bob:localhost": 100, "@alice:localhost": 50 } });
        content.as_object_mut().expect("objet").extend(rules.as_object().expect("objet").clone());
        state("m.room.power_levels", "", id, content)
    }

    /// Liste abîmée par un autre client.
    fn broken_list() -> Value {
        json!({ "pinned": ["$recent", "sans-dollar"] })
    }

    /// Salon où un autre client a épinglé `$recent`, `$ancien` puis `$disparu`. Seul le premier est dans la synchronisation ; le
    /// deuxième se lit par `/event`, le troisième n'existe pas. Mon niveau est 50. Chaque synchronisation
    /// suivante rend un événement de `later`. `write` répond à l'écriture de la liste.
    async fn synced_client(name: &str, later: Vec<Value>, write: (u16, Value)) -> (Client, Requests, PathBuf) {
        let later = Mutex::new(later.into_iter().enumerate());
        let (url, requests) = fake_server(move |request: &Request| {
            let path = request.target.split('?').next().unwrap_or_default().replace("%24", "$");
            if path.ends_with("/sync") {
                // La reprise annonce déjà un jeton local, `s_local_1`.
                if request.target.contains("since=t") {
                    let (index, event) = later.lock().expect("suite").next().expect("synchronisation prévue");
                    let timeline = json!({ "events": [event], "limited": false });
                    // Un jeton déjà vu ferait ignorer la réponse par le SDK.
                    return (200, json!({ "next_batch": format!("t{}", index + 1), "rooms": { "join": { ROOM: { "timeline": timeline } } } }));
                }
                let states = [
                    state("m.room.create", "", "$create", json!({ "room_version": "10", "creator": "@bob:localhost" })),
                    state("m.room.member", "@alice:localhost", "$alice", json!({ "membership": "join", "displayname": "Alice" })),
                    state("m.room.member", "@bob:localhost", "$bob", json!({ "membership": "join", "displayname": "Bob" })),
                    levels("$levels", json!({})),
                    state("m.room.pinned_events", "", "$pins1", json!({ "pinned": ["$recent", "$ancien", "$disparu"] })),
                ];
                let timeline = json!({ "limited": true, "prev_batch": "p1", "events": [message("$recent", "@bob:localhost", 90, "récent")] });
                return (200, json!({ "next_batch": "t0", "device_one_time_keys_count": { "signed_curve25519": 50 },
                    "rooms": { "join": { ROOM: { "state": { "events": states }, "timeline": timeline } } } }));
            }
            if path.contains("/state/m.room.pinned_events") {
                return if request.method == "PUT" { write.clone() } else { (200, broken_list()) };
            }
            if path.ends_with("/event/$ancien") {
                return (200, message("$ancien", "@alice:localhost", 10, "ancien"));
            }
            if path.contains("/event/") || path.contains("/state/m.room.encryption") {
                return (404, json!({ "errcode": "M_NOT_FOUND", "error": "inconnu" }));
            }
            match path.rsplit('/').next().unwrap_or_default() {
                "messages" => (200, json!({ "chunk": [], "start": "p1" })),
                "members" => (200, json!({ "chunk": [] })),
                "upload" => (200, json!({ "one_time_key_counts": { "signed_curve25519": 50 } })),
                "query" => (200, json!({ "device_keys": {} })),
                _ if path.contains("/relations/") => (200, json!({ "chunk": [] })),
                _ => (200, json!({})),
            }
        });
        let dir = temp_dir(name);
        seed_store(&dir, &url).await;
        let (client, _) = resume(&dir).await.expect("reprise").expect("session");
        client.sync_once(SyncSettings::default()).await.expect("synchronisation");
        (client, requests, dir)
    }

    fn watch(client: &Client) -> (UnboundedReceiver<PinsUpdate>, UnboundedSender<PinCommand>) {
        let (tx, rx) = unbounded_channel();
        let (commands, asked) = unbounded_channel();
        tokio::spawn(run_pins(client.clone(), RoomId::from(ROOM), asked, Arc::new(MediaCache::new()), move |update| {
            let _ = tx.send(update);
        }));
        (rx, commands)
    }

    async fn until<T>(updates: &mut UnboundedReceiver<PinsUpdate>, mut ready: impl FnMut(&PinsUpdate) -> Option<T>) -> T {
        let search = async {
            loop {
                if let Some(found) = ready(&updates.recv().await.expect("canal ouvert")) {
                    return found;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), search).await.expect("mise à jour attendue")
    }

    async fn next_state(updates: &mut UnboundedReceiver<PinsUpdate>) -> (Vec<String>, bool) {
        until(updates, |update| match update {
            PinsUpdate::State { pinned, can_pin, .. } => Some((pinned.iter().map(EventId::to_string).collect(), *can_pin)),
            _ => None,
        })
        .await
    }

    fn written(requests: &Requests) -> Vec<Request> {
        requests.lock().expect("requêtes").iter().filter(|r| r.method == "PUT" && r.target.contains("/state/")).cloned().collect()
    }

    fn accepted() -> (u16, Value) {
        (200, json!({ "event_id": "$ecrit" }))
    }

    #[tokio::test]
    async fn pins_made_elsewhere_are_read_in_their_order_and_a_lost_one_is_told() {
        let (client, _, dir) = synced_client("pins-read", Vec::new(), accepted()).await;
        let (mut updates, commands) = watch(&client);
        assert_eq!(next_state(&mut updates).await.0, ["$recent", "$ancien", "$disparu"]);
        commands.send(PinCommand::Open).expect("commande");
        let messages = until(&mut updates, |update| match update {
            PinsUpdate::Messages { messages, .. } if messages.iter().all(|m| m.content != PinnedContent::Loading) => Some(messages.clone()),
            _ => None,
        })
        .await;
        let lines: Vec<_> = messages
            .iter()
            .map(|line| match &line.content {
                PinnedContent::Message(event) => (line.event_id.as_str(), event.sender_name.as_str(), event.body.as_str()),
                content => {
                    assert_eq!((content, line.date_label.as_str()), (&PinnedContent::Missing, ""));
                    (line.event_id.as_str(), "", "introuvable")
                }
            })
            .collect();
        assert_eq!(lines, [("$recent", "Bob", "récent"), ("$ancien", "Alice", "ancien"), ("$disparu", "", "introuvable")]);
        assert!(messages[0].date_label.ends_with(|c: char| c.is_ascii_digit()), "{}", messages[0].date_label);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn changes_of_the_list_and_of_the_required_level_are_followed_live() {
        let pins = "m.room.pinned_events";
        let later = vec![
            state(pins, "", "$pins2", json!({ "pinned": ["$recent"] })),
            levels("$levels2", json!({ "state_default": 60 })),
            levels("$levels3", json!({ "state_default": 60, "events": { pins: 50 } })),
            levels("$levels4", json!({ "events": { pins: 51 } })),
        ];
        let (client, _, dir) = synced_client("pins-live", later, accepted()).await;
        let (mut updates, _commands) = watch(&client);
        assert!(next_state(&mut updates).await.1, "50 exigé par défaut");
        let expected = [(true, "liste seule"), (false, "niveau des états"), (true, "celui des épingles l'emporte"), (false, "51 exigé")];
        for (index, (allowed, why)) in expected.into_iter().enumerate() {
            client.sync_once(SyncSettings::default().token(format!("t{index}"))).await.expect("synchronisation");
            assert_eq!(next_state(&mut updates).await, (vec!["$recent".to_owned()], allowed), "{why}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn quick_changes_each_write_the_whole_list() {
        let (client, requests, dir) = synced_client("pins-write", Vec::new(), accepted()).await;
        let (mut updates, commands) = watch(&client);
        next_state(&mut updates).await;
        // Aucune synchronisation entre les deux : la seconde liste contient quand même la première épingle.
        commands.send(PinCommand::Pin("$nouveau".into())).expect("commande");
        commands.send(PinCommand::Pin("$nouveau".into())).expect("commande");
        commands.send(PinCommand::Unpin("$disparu".into())).expect("commande");
        assert_eq!(next_state(&mut updates).await.0, ["$recent", "$ancien", "$disparu", "$nouveau"]);
        assert_eq!(next_state(&mut updates).await.0, ["$recent", "$ancien", "$nouveau"]);
        let written = written(&requests);
        let bodies: Vec<_> = written.iter().map(Request::json).collect();
        assert_eq!(
            bodies,
            [json!({ "pinned": ["$recent", "$ancien", "$disparu", "$nouveau"] }), json!({ "pinned": ["$recent", "$ancien", "$nouveau"] })],
            "une épingle déjà posée n'est pas réécrite"
        );
        for request in &written {
            assert!(request.target.trim_end_matches('/').ends_with("/state/m.room.pinned_events"), "clé d'état vide : {}", request.target);
            assert_eq!(request.content_type, "application/json");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_refusal_is_explained_and_leaves_the_list_alone() {
        let refusal = (403, json!({ "errcode": "M_FORBIDDEN", "error": "niveau insuffisant" }));
        let (client, requests, dir) = synced_client("pins-refused", Vec::new(), refusal).await;
        let (mut updates, commands) = watch(&client);
        next_state(&mut updates).await;
        let mut failure = async |command: PinCommand| {
            commands.send(command).expect("commande");
            until(&mut updates, |update| match update {
                PinsUpdate::Failed { message, .. } => Some(message.clone()),
                other => panic!("{other:?}"),
            })
            .await
        };
        assert_eq!(failure(PinCommand::Pin("$x".into())).await, "Épinglage impossible : tu n'as pas le droit d'épingler dans ce salon.");
        assert_eq!(
            failure(PinCommand::Unpin("$recent".into())).await,
            "Désépinglage impossible : tu n'as pas le droit d'épingler dans ce salon."
        );
        assert_eq!(written(&requests)[1].json(), json!({ "pinned": ["$ancien", "$disparu"] }), "le premier refus n'a rien ajouté");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_unreadable_list_is_never_overwritten() {
        let later = vec![state("m.room.pinned_events", "", "$pins2", broken_list())];
        let (client, requests, dir) = synced_client("pins-broken", later, accepted()).await;
        client.sync_once(SyncSettings::default().token("t0")).await.expect("synchronisation");
        let (mut updates, commands) = watch(&client);
        assert!(next_state(&mut updates).await.0.is_empty());
        commands.send(PinCommand::Pin("$x".into())).expect("commande");
        let message = until(&mut updates, |update| match update {
            PinsUpdate::Failed { message, .. } => Some(message.clone()),
            other => panic!("{other:?}"),
        })
        .await;
        assert_eq!(message, "La liste des épingles de ce salon est illisible : rien n'a été modifié.");
        assert!(written(&requests).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dates_are_short_for_recent_days() {
        let at = |day, hour| Utc.with_ymd_and_hms(2026, 12, day, hour, 5, 0).single().expect("date");
        let label = |date: DateTime<Utc>| day_label(date.timestamp_millis() as u64, &at(24, 1));
        assert_eq!([label(at(24, 0)), label(at(23, 23)), label(at(22, 23))], ["00:05", "Hier 23:05", "22/12/2026 23:05"]);
        assert_eq!(day_label(u64::MAX, &at(24, 1)), "");
    }
}
