//! Liste des fils d'un salon, par `ThreadListService` du SDK : `GET /rooms/{salon}/threads`, puis mise à jour en direct des fils
//! connus. Un fil créé depuis n'y entre qu'à l'actualisation. Le contenu d'un fil est suivi par [`crate::timeline::run_thread`].

use chrono::{DateTime, Local, TimeZone};
use domain::{sort_threads, EventId, RoomId, ThreadBadge, ThreadVm, ThreadsUpdate};
use futures_util::{FutureExt, StreamExt};
use matrix_sdk::ruma::RoomId as SdkRoomId;
use matrix_sdk::Client;
use matrix_sdk_ui::timeline::thread_list_service::{
    ThreadListItem, ThreadListItemEvent, ThreadListPaginationState, ThreadListService, ThreadListServiceError,
};
use matrix_sdk_ui::timeline::RoomExt;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::error::MatrixError;
use crate::timeline::{plain_text, sender_name};

/// Demande de l'UI au suivi des fils.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadsCommand {
    /// Page suivante, de fils plus anciens.
    LoadMore,
    /// Tout relire (fil créé depuis, ou nouvelle tentative).
    Refresh,
}

/// Suit les fils de `room` jusqu'à la fermeture de `commands`.
pub async fn run_threads(client: Client, room: RoomId, mut commands: UnboundedReceiver<ThreadsCommand>, publish: impl Fn(ThreadsUpdate)) {
    let sdk_room = SdkRoomId::parse(room.as_str()).ok().and_then(|id| client.get_room(&id));
    let Some(sdk_room) = sdk_room else {
        return publish(ThreadsUpdate::Failed { room, message: "Salon introuvable sur ce compte.".to_owned() });
    };
    let service = sdk_room.thread_list_service();
    let (_, changes) = service.subscribe_to_items_updates();
    let mut changes = Box::pin(changes);
    load(&service, &room, &publish).await;
    loop {
        // Changements dus à la page que `load` vient de publier : déjà connus. Une liste vidée puis remplie ne clignote donc pas.
        while changes.next().now_or_never().flatten().is_some() {}
        tokio::select! {
            change = changes.next() => {
                if change.is_none() {
                    return;
                }
                publish(snapshot(&service, &room));
            }
            command = commands.recv() => match command {
                Some(ThreadsCommand::LoadMore) => load(&service, &room, &publish).await,
                Some(ThreadsCommand::Refresh) => {
                    service.reset().await;
                    load(&service, &room, &publish).await;
                }
                None => return,
            }
        }
    }
}

async fn load(service: &ThreadListService, room: &RoomId, publish: &impl Fn(ThreadsUpdate)) {
    publish(match service.paginate().await {
        Ok(()) => snapshot(service, room),
        Err(ThreadListServiceError::Sdk(err)) => ThreadsUpdate::Failed { room: room.clone(), message: MatrixError::from(err).to_string() },
    });
}

fn snapshot(service: &ThreadListService, room: &RoomId) -> ThreadsUpdate {
    let now = Local::now();
    let mut threads: Vec<ThreadVm> = service.items().iter().map(|item| thread_vm(item, &now)).collect();
    sort_threads(&mut threads);
    let complete = service.pagination_state() == ThreadListPaginationState::Idle { end_reached: true };
    ThreadsUpdate::List { room: room.clone(), threads, complete }
}

fn thread_vm(item: &ThreadListItem, now: &DateTime<Local>) -> ThreadVm {
    let preview = |event: &ThreadListItemEvent| {
        let text = event.content.as_ref().and_then(|content| content.as_msglike()).map(|content| plain_text(&content.kind));
        text.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let name = |event: &ThreadListItemEvent| sender_name(&event.sender, &event.sender_profile);
    let (root, latest) = (&item.root_event, item.latest_event.as_ref());
    let latest_ms = u64::from(latest.unwrap_or(root).timestamp.0);
    ThreadVm {
        root: EventId::from(root.event_id.as_str()),
        sender_name: name(root),
        preview: preview(root),
        time_label: day_label(u64::from(root.timestamp.0), now),
        badge: ThreadBadge { replies: item.num_replies, latest_sender: latest.map(name) },
        latest_time_label: day_label(latest_ms, now),
        latest_preview: latest.map(preview).unwrap_or_default(),
        latest_ms,
    }
}

/// Date lisible, comme sur le web : « 14:05 » aujourd'hui, « Hier 14:05 », sinon « 24/12/2026 ». Vide si elle est hors bornes.
fn day_label<Tz: TimeZone>(timestamp_ms: u64, now: &DateTime<Tz>) -> String
where
    Tz::Offset: std::fmt::Display,
{
    let date = i64::try_from(timestamp_ms).ok().and_then(DateTime::from_timestamp_millis);
    let Some(date) = date.map(|date| date.with_timezone(&now.timezone())) else {
        return String::new();
    };
    let days = now.date_naive().signed_duration_since(date.date_naive()).num_days();
    match days {
        0 => date.format("%H:%M").to_string(),
        1 => date.format("Hier %H:%M").to_string(),
        _ => date.format("%d/%m/%Y").to_string(),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use chrono::Utc;
    use domain::{EventState, EventVm, TimelineUpdate};
    use matrix_sdk::config::SyncSettings;
    use serde_json::{json, Value};
    use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

    use super::*;
    use crate::client::resume;
    use crate::media::MediaCache;
    use crate::test_support::{fake_server, seed_store, temp_dir, Request, Requests};
    use crate::timeline::{run_thread, run_timeline, TimelineCommand};

    const ROOM: &str = "!salon:localhost";
    const ROOT: &str = "$racine";

    fn message(id: &str, sender: &str, ts: u64, body: &str) -> Value {
        json!({ "type": "m.room.message", "event_id": id, "sender": sender, "origin_server_ts": ts, "room_id": ROOM,
            "content": { "msgtype": "m.text", "body": body } })
    }

    /// Relation posée par le client web (`sendThreadReply`).
    fn in_thread(mut event: Value) -> Value {
        event["content"]["m.relates_to"] =
            json!({ "rel_type": "m.thread", "event_id": ROOT, "is_falling_back": true, "m.in_reply_to": { "event_id": ROOT } });
        event
    }

    fn undecryptable_reply() -> Value {
        in_thread(json!({ "type": "m.room.encrypted", "event_id": "$chiffre", "sender": "@bob:localhost", "origin_server_ts": 30, "room_id": ROOM,
            "content": { "algorithm": "m.megolm.v1.aes-sha2", "ciphertext": "AwgAEnAC", "session_id": "inconnue", "sender_key": "k", "device_id": "D" } }))
    }

    fn state(kind: &str, key: &str, content: Value) -> Value {
        json!({ "type": kind, "state_key": key, "sender": "@alice:localhost", "event_id": format!("${kind}{key}"), "origin_server_ts": 1, "content": content })
    }

    /// Salon où un fil vient d'un autre client : l'origine d'Alice (moi) et une réponse claire de Bob dans la synchronisation, une
    /// réponse chiffrée plus ancienne connue du seul serveur. Une seconde synchronisation apporte une réponse de plus.
    async fn synced_client(name: &str, encrypted: bool) -> (Client, Requests, PathBuf) {
        let (url, requests) = fake_server(move |request: &Request| {
            let path = request.target.split('?').next().unwrap_or_default();
            let last = path.rsplit('/').next().unwrap_or_default();
            if path.ends_with("/sync") {
                if request.target.contains("since=s1") {
                    let live = in_thread(message("$direct", "@bob:localhost", 50, "en direct"));
                    let timeline = json!({ "events": [live], "limited": false });
                    return (200, json!({ "next_batch": "s2", "rooms": { "join": { ROOM: { "timeline": timeline } } } }));
                }
                let mut states = vec![
                    state("m.room.create", "", json!({ "room_version": "10", "creator": "@alice:localhost" })),
                    state("m.room.member", "@alice:localhost", json!({ "membership": "join", "displayname": "Alice" })),
                    state("m.room.member", "@bob:localhost", json!({ "membership": "join", "displayname": "Bob" })),
                ];
                if encrypted {
                    states.push(state("m.room.encryption", "", json!({ "algorithm": "m.megolm.v1.aes-sha2" })));
                }
                let timeline = json!({ "limited": true, "prev_batch": "p1", "events": [
                    message(ROOT, "@alice:localhost", 20, "origine"),
                    in_thread(message("$reponse", "@bob:localhost", 40, "réponse")),
                    message("$apres", "@bob:localhost", 45, "hors du fil"),
                ] });
                return (200, json!({ "next_batch": "s1", "device_one_time_keys_count": { "signed_curve25519": 50 },
                    "rooms": { "join": { ROOM: { "state": { "events": states }, "timeline": timeline } } } }));
            }
            if path.contains("/relations/") {
                // Du plus récent au plus ancien, sans l'origine.
                let chunk = json!([in_thread(message("$reponse", "@bob:localhost", 40, "réponse")), undecryptable_reply()]);
                return (200, if path.contains("racine") { json!({ "chunk": chunk }) } else { json!({ "chunk": [] }) });
            }
            if path.ends_with("/threads") {
                let mut root = message(ROOT, "@alice:localhost", 20, "origine\nsur deux lignes");
                let latest = in_thread(message("$reponse", "@bob:localhost", 40, "réponse"));
                root["unsigned"] = json!({ "m.relations": { "m.thread": { "count": 2, "latest_event": latest, "current_user_participated": true } } });
                return if request.target.contains("from=page2") {
                    (200, json!({ "chunk": [message("$ancien", "@bob:localhost", 5, "vieux fil")] }))
                } else {
                    (200, json!({ "chunk": [root], "next_batch": "page2" }))
                };
            }
            if path.contains("/event/") {
                return (200, message(ROOT, "@alice:localhost", 20, "origine"));
            }
            match last {
                "messages" => (200, json!({ "chunk": [], "start": "p1" })),
                "members" => (200, json!({ "chunk": [] })),
                _ if path.contains("/state/m.room.encryption") => (404, json!({ "errcode": "M_NOT_FOUND", "error": "salon en clair" })),
                "upload" => (200, json!({ "one_time_key_counts": { "signed_curve25519": 50 } })),
                "query" => (200, json!({ "device_keys": {} })),
                _ if path.contains("/send/") => (200, json!({ "event_id": "$envoye" })),
                _ => (200, json!({})),
            }
        });
        let dir = temp_dir(name);
        seed_store(&dir, &url).await;
        let (client, _) = resume(&dir).await.expect("reprise").expect("session");
        client.sync_once(SyncSettings::default()).await.expect("synchronisation");
        (client, requests, dir)
    }

    /// Timeline du salon, ou du fil `root`, suivie comme le fait l'application.
    fn watch(client: &Client, root: Option<&str>) -> (UnboundedReceiver<TimelineUpdate>, UnboundedSender<TimelineCommand>) {
        let (tx, rx) = unbounded_channel();
        let (commands, asked) = unbounded_channel();
        let (client, room, cache) = (client.clone(), RoomId::from(ROOM), Arc::new(MediaCache::new()));
        let publish = move |update| {
            let _ = tx.send(update);
        };
        match root {
            Some(root) => tokio::spawn(run_thread(client, room, EventId::from(root), asked, cache, publish)),
            None => tokio::spawn(run_timeline(client, room, asked, cache, publish)),
        };
        (rx, commands)
    }

    /// Attend la mise à jour pour laquelle `ready` rend une valeur.
    async fn until<T>(updates: &mut UnboundedReceiver<TimelineUpdate>, mut ready: impl FnMut(&TimelineUpdate) -> Option<T>) -> T {
        let search = async {
            loop {
                let update = updates.recv().await.expect("canal ouvert");
                assert!(!matches!(update, TimelineUpdate::Failed { .. } | TimelineUpdate::SendFailed { .. }), "{update:?}");
                if let Some(found) = ready(&update) {
                    return found;
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(30), search).await.expect("mise à jour attendue")
    }

    fn bodies(update: &TimelineUpdate) -> Vec<String> {
        let TimelineUpdate::Events { events, .. } = update else { return Vec::new() };
        events.iter().map(|event| event.body.clone()).collect()
    }

    #[tokio::test]
    async fn replies_leave_the_room_timeline_and_are_counted_under_their_root() {
        let (client, _, dir) = synced_client("threads-badge", false).await;
        let (mut updates, _commands) = watch(&client, None);
        until(&mut updates, |update| (bodies(update) == ["origine", "hors du fil"]).then_some(())).await;
        let badge = |count: u32| {
            move |update: &TimelineUpdate| match update {
                TimelineUpdate::Threads { threads, .. } => {
                    threads.iter().find(|(root, badge)| root.as_str() == ROOT && badge.replies == count).map(|(_, badge)| badge.clone())
                }
                _ => None,
            }
        };
        until(&mut updates, badge(1)).await;
        client.sync_once(SyncSettings::default().token("s1")).await.expect("synchronisation");
        until(&mut updates, badge(2)).await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_thread_made_elsewhere_is_read_in_order_and_followed_live() {
        let (client, _, dir) = synced_client("threads-read", true).await;
        let (mut updates, _commands) = watch(&client, Some(ROOT));
        let events: Vec<EventVm> = until(&mut updates, |update| match update {
            TimelineUpdate::Events { events, .. } if events.len() == 3 => Some(events.clone()),
            _ => None,
        })
        .await;
        let summary: Vec<_> = events.iter().map(|event| (event.event_id.as_ref().map(|id| id.as_str()), event.state)).collect();
        assert_eq!(
            summary,
            [(Some(ROOT), EventState::Normal), (Some("$chiffre"), EventState::Indechiffrable), (Some("$reponse"), EventState::Normal)],
            "l'origine, puis les réponses ; une réponse illisible garde sa place"
        );
        assert_eq!((events[0].sender_name.as_str(), events[2].sender_name.as_str()), ("Alice", "Bob"));
        client.sync_once(SyncSettings::default().token("s1")).await.expect("synchronisation");
        until(&mut updates, |update| (bodies(update).last().map(String::as_str) == Some("en direct")).then_some(())).await;
        let _ = std::fs::remove_dir_all(dir);
    }

    async fn sent(requests: &Requests, kind: &str) -> Value {
        for _ in 0..600 {
            let found = requests.lock().expect("requêtes").iter().find(|r| r.method == "PUT" && r.target.contains(kind)).map(Request::json);
            if let Some(content) = found {
                return content;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("aucun envoi {kind}");
    }

    #[tokio::test]
    async fn an_answer_carries_the_thread_relation_and_its_fallback() {
        let (client, requests, dir) = synced_client("threads-send", false).await;
        let (mut updates, commands) = watch(&client, Some(ROOT));
        until(&mut updates, |update| matches!(update, TimelineUpdate::Events { at_start: Some(true), .. }).then_some(())).await;
        commands.send(TimelineCommand::SendText("ma réponse".into())).expect("commande");
        let content = sent(&requests, "/send/m.room.message/").await;
        assert_eq!(content["body"], "ma réponse");
        assert_eq!(
            content["m.relates_to"],
            json!({ "rel_type": "m.thread", "event_id": ROOT, "is_falling_back": true, "m.in_reply_to": { "event_id": "$reponse" } }),
            "repli sur la dernière réponse, pour les clients sans fils"
        );
        // Accusé de lecture borné au fil : il ne marque pas le salon comme lu.
        commands.send(TimelineCommand::MarkRead).expect("commande");
        for _ in 0..600 {
            let receipt = requests.lock().expect("requêtes").iter().find(|r| r.target.contains("/receipt/m.read/")).cloned();
            if let Some(receipt) = receipt {
                assert_eq!(receipt.content_type, "application/json");
                assert_eq!(receipt.json()["thread_id"], ROOT);
                let _ = std::fs::remove_dir_all(dir);
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("aucun accusé de lecture");
    }

    #[tokio::test]
    async fn in_an_encrypted_room_only_the_relation_is_in_clear() {
        let (client, requests, dir) = synced_client("threads-encrypted", true).await;
        let (mut updates, commands) = watch(&client, Some(ROOT));
        until(&mut updates, |update| matches!(update, TimelineUpdate::Events { at_start: Some(true), .. }).then_some(())).await;
        commands.send(TimelineCommand::SendText("secret".into())).expect("commande");
        let content = sent(&requests, "/send/m.room.encrypted/").await;
        assert_eq!(content["algorithm"], "m.megolm.v1.aes-sha2");
        assert_eq!((&content["m.relates_to"]["rel_type"], &content["m.relates_to"]["event_id"]), (&json!("m.thread"), &json!(ROOT)));
        assert!(!requests.lock().expect("requêtes").iter().any(|r| String::from_utf8_lossy(&r.body).contains("secret")));
        // Mon message se relit dans le fil, déchiffré.
        until(&mut updates, |update| bodies(update).contains(&"secret".to_owned()).then_some(())).await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_list_is_paged_refreshed_and_follows_new_replies() {
        let (client, _, dir) = synced_client("threads-list", false).await;
        let (tx, mut updates) = unbounded_channel();
        let (commands, asked) = unbounded_channel();
        tokio::spawn(run_threads(client.clone(), RoomId::from(ROOM), asked, move |update| {
            let _ = tx.send(update);
        }));
        async fn next(updates: &mut UnboundedReceiver<ThreadsUpdate>) -> (Vec<ThreadVm>, bool) {
            match tokio::time::timeout(Duration::from_secs(30), updates.recv()).await.expect("liste").expect("canal ouvert") {
                ThreadsUpdate::List { threads, complete, .. } => (threads, complete),
                other => panic!("{other:?}"),
            }
        }
        let (threads, complete) = next(&mut updates).await;
        assert!(!complete);
        let [thread] = threads.as_slice() else { panic!("{threads:?}") };
        assert_eq!((thread.sender_name.as_str(), thread.preview.as_str()), ("Alice", "origine sur deux lignes"));
        assert_eq!(thread.badge, ThreadBadge { replies: 2, latest_sender: Some("Bob".into()) });
        assert_eq!(thread.latest_preview, "réponse");

        commands.send(ThreadsCommand::LoadMore).expect("commande");
        let (threads, complete) = next(&mut updates).await;
        assert_eq!((threads.iter().map(|t| t.preview.as_str()).collect::<Vec<_>>(), complete), (vec!["origine sur deux lignes", "vieux fil"], true));

        client.sync_once(SyncSettings::default().token("s1")).await.expect("synchronisation");
        loop {
            let (threads, _) = next(&mut updates).await;
            if threads[0].latest_preview == "en direct" {
                break;
            }
        }
        commands.send(ThreadsCommand::Refresh).expect("commande");
        while next(&mut updates).await.0.len() != 1 {}
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dates_read_as_today_yesterday_or_a_full_date() {
        let at = |text: &str| DateTime::parse_from_rfc3339(text).expect("date").with_timezone(&Utc);
        let now = at("2026-12-24T01:00:00Z");
        let label = |text: &str| day_label(u64::try_from(at(text).timestamp_millis()).expect("après 1970"), &now);
        assert_eq!(label("2026-12-24T00:05:00Z"), "00:05");
        assert_eq!(label("2026-12-23T23:59:00Z"), "Hier 23:59", "hier, même s'il y a une heure");
        assert_eq!(label("2026-12-22T10:00:00Z"), "22/12/2026");
        assert_eq!(day_label(u64::MAX, &now), "");
    }
}
