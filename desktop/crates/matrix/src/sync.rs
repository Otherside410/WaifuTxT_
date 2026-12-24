//! Boucle de synchronisation de fond : publie un instantané lisible par l'UI (salons + état des clés).
//! À lancer sur le runtime Tokio, jamais sur le thread UI.
//!
//! Le **premier** instantané est lu dans le store local et publié avant toute requête réseau (D5/S2) : les
//! salons déjà connus s'affichent tout de suite, même serveur arrêté. Les réponses du serveur le remplacent
//! ensuite, et une coupure est annoncée **une fois** (puis la boucle réessaie seule, le SDK espaçant les essais).

use std::sync::atomic::{AtomicBool, Ordering};

use domain::{EventId, IncomingMessage, KeyStatus, Presence, RoomId, RoomVm};
use matrix_sdk::config::SyncSettings;
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedTimelineEvent;
use matrix_sdk::ruma::events::room::message::{MessageType, OriginalSyncRoomMessageEvent, Relation, SyncRoomMessageEvent};
use matrix_sdk::ruma::events::{AnySyncMessageLikeEvent, AnySyncTimelineEvent};
use matrix_sdk::sync::SyncResponse;
use matrix_sdk::{Client, LoopCtrl};

use crate::error::MatrixError;
use crate::recovery::key_status;
use crate::rooms::room_list;

/// Ce que la boucle publie.
#[derive(Debug, Clone, PartialEq)]
pub enum SyncUpdate {
    /// Instantané des salons et des clés. `from_server` : `false` pour l'instantané initial, lu dans le store
    /// local avant toute réponse du serveur ; `true` pour un instantané issu d'une réponse de synchronisation.
    Snapshot { rooms: Vec<RoomVm>, keys: KeyStatus, from_server: bool },
    /// Le serveur ne répond pas (ou la synchronisation a échoué) : message lisible. Publié une fois par coupure ;
    /// le retour du serveur est annoncé par le prochain `Snapshot { from_server: true, .. }`.
    Failed(String),
    /// Présence d'un utilisateur (`m.presence`), reçue dans la réponse `/sync` ou lue dans le store au démarrage.
    /// Un message par utilisateur : l'UI ne met à jour que celui-là.
    Presence { user_id: String, state: Presence },
    /// Message que les règles de notification du compte signalent ; un seul par salon et par réponse (le dernier).
    Message(IncomingMessage),
}

/// Messages à signaler dans `response`. Le SDK a déjà appliqué les règles du compte : un salon en sourdine n'y figure pas. Un
/// message encore indéchiffrable, une modification et mes propres messages sont ignorés.
async fn incoming_messages(client: &Client, response: &SyncResponse) -> Vec<IncomingMessage> {
    let mut messages = Vec::new();
    for (room_id, notifications) in &response.notifications {
        let last = notifications.iter().rev().find_map(|notification| match &notification.event {
            RawAnySyncOrStrippedTimelineEvent::Sync(raw) => new_message(raw.deserialize().ok()?),
            RawAnySyncOrStrippedTimelineEvent::Stripped(_) => None,
        });
        let Some(event) = last.filter(|event| Some(&*event.sender) != client.user_id()) else {
            continue;
        };
        let member = match client.get_room(room_id) {
            Some(room) => room.get_member_no_sync(&event.sender).await.ok().flatten(),
            None => None,
        };
        messages.push(IncomingMessage {
            room: RoomId::from(room_id.as_str()),
            event_id: EventId::from(event.event_id.as_str()),
            sender: member.map_or_else(|| event.sender.localpart().to_owned(), |member| member.name().to_owned()),
            text: excerpt(&event.content.msgtype),
        });
    }
    messages
}

fn new_message(event: AnySyncTimelineEvent) -> Option<OriginalSyncRoomMessageEvent> {
    match event {
        AnySyncTimelineEvent::MessageLike(AnySyncMessageLikeEvent::RoomMessage(SyncRoomMessageEvent::Original(event)))
            if !matches!(event.content.relates_to, Some(Relation::Replacement(_))) =>
        {
            Some(event)
        }
        _ => None,
    }
}

/// Texte d'une notification : le corps du message, précédé de sa nature pour un média.
fn excerpt(message: &MessageType) -> String {
    let kind = match message {
        MessageType::Image(_) => "Image",
        MessageType::Video(_) => "Vidéo",
        MessageType::Audio(_) => "Audio",
        MessageType::File(_) => "Fichier",
        _ => return message.body().to_owned(),
    };
    format!("{kind} : {}", message.body())
}

/// Présences portées par des événements `m.presence` bruts. Un événement illisible est ignoré (jamais d'erreur :
/// l'absence de pastille est le repli).
pub fn presence_updates(
    events: &[matrix_sdk::ruma::serde::Raw<matrix_sdk::ruma::events::presence::PresenceEvent>],
) -> Vec<SyncUpdate> {
    events
        .iter()
        .filter_map(|raw| raw.deserialize().ok())
        .map(|event| SyncUpdate::Presence {
            user_id: event.sender.to_string(),
            state: Presence::from_matrix(event.content.presence.as_str()),
        })
        .collect()
}

/// Présences déjà connues du store local pour les membres des salons rejoints, publiées avant la première réponse
/// du serveur (même principe que l'instantané initial : aucun accès réseau).
async fn stored_presence(client: &Client) -> Vec<SyncUpdate> {
    use matrix_sdk::RoomMemberships;
    let mut ids = std::collections::BTreeSet::new();
    for room in client.joined_rooms() {
        if let Ok(members) = room.members_no_sync(RoomMemberships::JOIN).await {
            ids.extend(members.into_iter().map(|member| member.user_id().to_owned()));
        }
    }
    let ids: Vec<_> = ids.into_iter().collect();
    match client.state_store().get_presence_events(&ids).await {
        Ok(raws) => presence_updates(&raws),
        Err(_) => Vec::new(),
    }
}

/// Instantané initial, lu dans le store local (aucun accès réseau).
pub async fn local_snapshot(client: &Client) -> SyncUpdate {
    SyncUpdate::Snapshot { rooms: room_list(client).await, keys: key_status(client), from_server: false }
}

async fn server_snapshot(client: &Client) -> SyncUpdate {
    SyncUpdate::Snapshot { rooms: room_list(client).await, keys: key_status(client), from_server: true }
}

/// Synchronise en continu jusqu'à interruption (la tâche est abandonnée au logout).
/// `publish` est appelé pour l'instantané initial puis après chaque réponse ; il doit être non bloquant.
pub async fn run_sync(client: Client, publish: impl Fn(SyncUpdate)) {
    // Le cache d'événements doit être abonné avant la première synchronisation (D-W05-1). C'est déjà fait par
    // `login` / `restore` ; ce second appel est idempotent et couvre un client connecté par un autre chemin.
    if let Err(err) = crate::client::enable_event_cache(&client).await {
        publish(SyncUpdate::Failed(err.to_string()));
        return;
    }
    crate::profile::restore_presence(&client).await;
    // Point d'émission initial : AVANT le premier appel réseau.
    publish(local_snapshot(&client).await);
    for update in stored_presence(&client).await {
        publish(update);
    }

    let offline = AtomicBool::new(false);
    let status_announced = AtomicBool::new(false);
    // La première réponse rattrape ce qui s'est passé application fermée : rien n'y est annoncé.
    let caught_up = AtomicBool::new(false);
    let result = client
        .sync_with_result_callback(SyncSettings::default(), |response| {
            let client = client.clone();
            let publish = &publish;
            let (offline, status_announced, caught_up) = (&offline, &status_announced, &caught_up);
            async move {
                match response {
                    Ok(response) => {
                        offline.store(false, Ordering::SeqCst);
                        // Présence : événements de la réponse `/sync` (un message par utilisateur).
                        for update in presence_updates(&response.presence) {
                            publish(update);
                        }
                        publish(server_snapshot(&client).await);
                        // Après l'instantané : le nom d'un salon tout juste rejoint est alors connu de l'UI.
                        if caught_up.swap(true, Ordering::SeqCst) {
                            for message in incoming_messages(&client, &response).await {
                                publish(SyncUpdate::Message(message));
                            }
                        }
                        if !status_announced.swap(true, Ordering::SeqCst) {
                            // À part : une requête lente ne doit pas retarder les messages.
                            tokio::spawn(async move { crate::profile::announce_status(&client).await });
                        }
                    }
                    Err(err) => {
                        // Une seule annonce par coupure : le SDK réessaie en boucle, on ne spamme pas l'UI.
                        if !offline.swap(true, Ordering::SeqCst) {
                            publish(SyncUpdate::Failed(MatrixError::from(err).to_string()));
                        }
                    }
                }
                Ok(LoopCtrl::Continue)
            }
        })
        .await;

    // La boucle ne se termine que sur erreur fatale : on l'annonce plutôt que de rester muet.
    let message = match result {
        Ok(()) => "Synchronisation interrompue.".to_owned(),
        Err(err) => MatrixError::from(err).to_string(),
    };
    publish(SyncUpdate::Failed(message));
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::client::resume;
    use crate::test_support::{seed_store, temp_dir, DEAD_HOMESERVER};

    async fn offline_client(name: &str) -> (Client, std::path::PathBuf) {
        let dir = temp_dir(name);
        seed_store(&dir, DEAD_HOMESERVER).await;
        let (client, _) = resume(&dir).await.expect("reprise hors ligne").expect("session");
        (client, dir)
    }

    /// D5/S2 : le premier instantané est publié AVANT toute réponse du serveur (ici : il n'y en aura jamais).
    /// Échoue si l'émission initiale de `run_sync` est retirée : le premier message serait alors `Failed`.
    fn raw_presence(user: &str, state: &str) -> matrix_sdk::ruma::serde::Raw<matrix_sdk::ruma::events::presence::PresenceEvent> {
        matrix_sdk::ruma::serde::Raw::from_json_string(format!(
            r#"{{"type":"m.presence","sender":"{user}","content":{{"presence":"{state}","currently_active":true}}}}"#
        ))
        .expect("json")
    }

    /// Réception réelle impossible sans homeserver : le chemin est prouvé en injectant des événements `m.presence`
    /// bruts (la forme exacte de `/sync`) dans la fonction que la boucle appelle sur `response.presence`.
    #[test]
    fn raw_presence_events_become_one_update_per_user_and_garbage_is_ignored() {
        let garbage = matrix_sdk::ruma::serde::Raw::from_json_string(r#"{"type":"m.presence","content":{}}"#.to_owned()).expect("json");
        let updates = presence_updates(&[
            raw_presence("@a:x", "online"),
            raw_presence("@b:x", "unavailable"),
            raw_presence("@c:x", "offline"),
            garbage,
        ]);
        assert_eq!(
            updates,
            vec![
                SyncUpdate::Presence { user_id: "@a:x".into(), state: Presence::Online },
                SyncUpdate::Presence { user_id: "@b:x".into(), state: Presence::Unavailable },
                SyncUpdate::Presence { user_id: "@c:x".into(), state: Presence::Offline },
            ]
        );
    }

    #[tokio::test]
    async fn the_first_snapshot_comes_from_the_local_store_before_any_server_answer() {
        let (client, dir) = offline_client("sync-first").await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(run_sync(client, move |update| {
            let _ = tx.send(update);
        }));

        let first = tokio::time::timeout(Duration::from_millis(1500), rx.recv())
            .await
            .expect("un premier instantané doit arriver sans attendre le serveur")
            .expect("canal ouvert");
        match first {
            SyncUpdate::Snapshot { rooms, from_server, .. } => {
                assert!(!from_server, "l'instantané initial vient du store, pas du serveur");
                assert_eq!(rooms.len(), 2, "les salons déjà connus sont publiés tout de suite");
            }
            other => panic!("le premier message doit être l'instantané local, pas {other:?}"),
        }
        task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// La coupure est annoncée **une seule fois** (la boucle réessaie seule, sans inonder l'UI), après l'instantané.
    #[tokio::test]
    async fn an_unreachable_server_is_announced_once_after_the_local_snapshot() {
        let (client, dir) = offline_client("sync-once").await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(run_sync(client, move |update| {
            let _ = tx.send(update);
        }));

        let first = rx.recv().await.expect("premier message");
        assert!(matches!(first, SyncUpdate::Snapshot { from_server: false, .. }));
        let second = tokio::time::timeout(Duration::from_secs(15), rx.recv())
            .await
            .expect("la coupure doit être annoncée")
            .expect("canal ouvert");
        match second {
            SyncUpdate::Failed(message) => assert!(!message.is_empty(), "message lisible"),
            other => panic!("attendu une annonce de coupure, obtenu {other:?}"),
        }
        // Plusieurs tentatives ont lieu pendant ce temps : aucune nouvelle annonce.
        let extra = tokio::time::timeout(Duration::from_secs(4), rx.recv()).await;
        assert!(extra.is_err(), "la coupure ne doit pas être répétée : {extra:?}");
        task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Faux homeserver sur la boucle locale : sert `syncs` l'une après l'autre, puis des réponses vides. Rien ne sort de la machine.
    fn scripted_server(syncs: Vec<serde_json::Value>) -> String {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port local");
        let url = format!("http://{}", listener.local_addr().expect("adresse"));
        let syncs = std::sync::Arc::new(std::sync::Mutex::new(syncs.into_iter()));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let syncs = std::sync::Arc::clone(&syncs);
                std::thread::spawn(move || {
                    let mut reader = BufReader::new(&stream);
                    let (mut request, mut length) = (String::new(), 0);
                    let _ = reader.read_line(&mut request);
                    for line in reader.by_ref().lines().map_while(Result::ok).take_while(|line| !line.is_empty()) {
                        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            length = value.trim().parse().unwrap_or(0);
                        }
                    }
                    let _ = reader.read_exact(&mut vec![0; length]);
                    let body = if request.contains("/sync") {
                        syncs.lock().expect("réponses").next().unwrap_or_else(|| {
                            std::thread::sleep(Duration::from_millis(200));
                            serde_json::json!({ "next_batch": "fin" })
                        })
                    } else if request.contains("/versions") {
                        serde_json::json!({ "versions": ["v1.1", "v1.11"] })
                    } else {
                        serde_json::json!({ "one_time_key_counts": { "signed_curve25519": 50 } })
                    };
                    let body = body.to_string();
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close", body.len());
                    let _ = (&stream).write_all(format!("{head}\r\n\r\n{body}").as_bytes());
                });
            }
        });
        url
    }

    /// Règles du compte, propres messages, modifications, messages chiffrés illisibles : tout ce qui ne doit rien annoncer, et ce
    /// qui le doit, à travers une vraie synchronisation du SDK.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_new_readable_messages_allowed_by_the_account_rules_are_announced() {
        use serde_json::{json, Value};
        let event = |id: &str, sender: &str, content: Value| {
            json!({ "type": "m.room.message", "event_id": id, "sender": sender, "origin_server_ts": 1, "content": content })
        };
        let text = |id: &str, sender: &str, body: &str| event(id, sender, json!({ "msgtype": "m.text", "body": body }));
        let room = |events: Vec<Value>| {
            let member = |user: &str, name: &str| json!({
                "type": "m.room.member", "state_key": user, "sender": user, "event_id": format!("$m{name}"), "origin_server_ts": 1,
                "content": { "membership": "join", "displayname": name },
            });
            json!({
                "state": { "events": [member("@alice:localhost", "Alice"), member("@bob:localhost", "Bob"), member("@carol:localhost", "Carol")] },
                "timeline": { "events": events, "limited": false },
            })
        };
        let mute = json!({ "global": {
            "override": [{ "rule_id": "!muet:localhost", "default": false, "enabled": true, "actions": [],
                "conditions": [{ "kind": "event_match", "key": "room_id", "pattern": "!muet:localhost" }] }],
            "underride": [{ "rule_id": ".m.rule.message", "default": true, "enabled": true, "actions": ["notify"],
                "conditions": [{ "kind": "event_match", "key": "type", "pattern": "m.room.message" }] },
                { "rule_id": ".m.rule.encrypted", "default": true, "enabled": true, "actions": ["notify"],
                "conditions": [{ "kind": "event_match", "key": "type", "pattern": "m.room.encrypted" }] }],
        } });
        let edit = json!({ "msgtype": "m.text", "body": "* corrigé", "m.new_content": { "msgtype": "m.text", "body": "corrigé" },
            "m.relates_to": { "rel_type": "m.replace", "event_id": "$un" } });
        let encrypted = json!({ "type": "m.room.encrypted", "event_id": "$secret", "sender": "@bob:localhost", "origin_server_ts": 1,
            "content": { "algorithm": "m.megolm.v1.aes-sha2", "ciphertext": "AwgAEnAC", "session_id": "inconnue", "sender_key": "k", "device_id": "D" } });
        let url = scripted_server(vec![
            json!({ "next_batch": "s1", "account_data": { "events": [{ "type": "m.push_rules", "content": mute }] },
                "rooms": { "join": { "!un:localhost": room(vec![text("$ancien", "@bob:localhost", "reçu application fermée")]) } } }),
            json!({ "next_batch": "s2", "rooms": { "join": {
                "!un:localhost": room(vec![text("$un", "@bob:localhost", "un"), text("$deux", "@carol:localhost", "deux"), event("$edit", "@bob:localhost", edit)]),
                "!deux:localhost": room(vec![text("$moi", "@alice:localhost", "de moi")]),
                "!muet:localhost": room(vec![text("$muet", "@bob:localhost", "en sourdine")]),
                "!chiffre:localhost": room(vec![encrypted]),
            } } }),
            json!({ "next_batch": "s3", "rooms": { "join": {
                "!deux:localhost": room(vec![event("$image", "@bob:localhost", json!({ "msgtype": "m.image", "body": "chat.png", "url": "mxc://localhost/a" }))]),
            } } }),
        ]);
        let dir = temp_dir("sync-notify");
        seed_store(&dir, &url).await;
        let (client, _) = resume(&dir).await.expect("reprise").expect("session");
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let task = tokio::spawn(run_sync(client, move |update| {
            let _ = tx.send(update);
        }));
        let mut announced = Vec::new();
        while announced.last().is_none_or(|m: &IncomingMessage| m.event_id.as_str() != "$image") {
            let update = tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.expect("annonce attendue").expect("canal ouvert");
            if let SyncUpdate::Message(message) = update {
                announced.push(message);
            }
        }
        task.abort();
        let message = |room: &str, id: &str, sender: &str, text: &str| IncomingMessage {
            room: RoomId::from(room), event_id: EventId::from(id), sender: sender.into(), text: text.into(),
        };
        assert_eq!(
            announced,
            [message("!un:localhost", "$deux", "Carol", "deux"), message("!deux:localhost", "$image", "Bob", "Image : chat.png")],
            "un seul par salon, le dernier nouveau message"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
