//! Opérations sur les salons : création, renommage, départ, invitations, messages directs, lecture de plusieurs salons.
//! Tout s'exécute sur Tokio ; l'UI reçoit un [`RoomOutcome`] ou un message lisible.

use std::time::Duration;

use domain::{RoomCommand, RoomId, RoomOutcome, UserId};
use futures_util::StreamExt;
use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType;
use matrix_sdk::ruma::api::client::room::create_room::v3::{CreationContent, Request as CreateRoom, RoomPreset};
use matrix_sdk::ruma::api::client::room::Visibility;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::space::child::SpaceChildEventContent;
use matrix_sdk::ruma::room::RoomType;
use matrix_sdk::ruma::serde::Raw;
use matrix_sdk::ruma::{RoomId as SdkRoomId, UserId as SdkUserId};
use matrix_sdk::{Client, Room, RoomState};
use matrix_sdk_ui::timeline::RoomExt;

use crate::error::MatrixError;
use crate::rooms::room_list;

/// Attente maximale de la synchronisation d'un salon créé ou rejoint : avant elle, ni son nom ni son type ne sont connus. Passé
/// ce délai, il s'ouvre quand même.
const SYNC_WAIT: Duration = Duration::from_secs(10);
/// Salons marqués lus en même temps.
const PARALLEL_RECEIPTS: usize = 4;
/// Messages chargés pour trouver le dernier d'un salon dont rien n'est en mémoire.
const LAST_EVENTS: u16 = 10;

/// Exécute `command` et renvoie la liste des salons à jour. `Err` : message affichable.
pub async fn run_room_command(client: &Client, command: RoomCommand) -> Result<RoomOutcome, String> {
    run(client, command, SYNC_WAIT).await
}

async fn run(client: &Client, command: RoomCommand, sync_wait: Duration) -> Result<RoomOutcome, String> {
    let mut warning = None;
    let open = match command {
        RoomCommand::CreateSpace { name, public } => {
            let room = client.create_room(create_request(&name, public, true)).await.map_err(readable)?;
            Some(synced(client, &room, sync_wait).await)
        }
        RoomCommand::CreateRoom { name, public, space } => {
            let parent = joined_room(client, &space)?;
            let room = client.create_room(create_request(&name, public, false)).await.map_err(readable)?;
            // Le salon existe déjà : un échec ici ne doit pas faire croire que rien n'a été créé.
            if let Err(err) = add_to_space(client, &parent, &room).await {
                warning = Some(format!("Le salon « {name} » est créé, mais pas rattaché à l'espace : {err}"));
            }
            Some(synced(client, &room, sync_wait).await)
        }
        RoomCommand::Rename { room, name } => {
            joined_room(client, &room)?.set_name(name).await.map_err(readable)?;
            None
        }
        RoomCommand::Leave(room) => {
            joined_room(client, &room)?.leave().await.map_err(readable)?;
            None
        }
        RoomCommand::AcceptInvite(room) => {
            let room = invited_room(client, &room)?;
            room.join().await.map_err(readable)?;
            Some(synced(client, &room, sync_wait).await)
        }
        RoomCommand::DeclineInvite(room) => {
            invited_room(client, &room)?.leave().await.map_err(readable)?;
            None
        }
        RoomCommand::OpenDirect(user) => Some(open_direct(client, &user, sync_wait).await?),
        RoomCommand::MarkRead(rooms) => {
            let failed = futures_util::stream::iter(rooms)
                .map(|room| async move { mark_read(client, &room).await.is_err() })
                .buffer_unordered(PARALLEL_RECEIPTS)
                .filter(|failed| std::future::ready(*failed))
                .count()
                .await;
            if failed > 0 {
                return Err(format!("{failed} salon(s) n'ont pas pu être marqués comme lus."));
            }
            None
        }
    };
    Ok(RoomOutcome { open, rooms: room_list(client).await, warning })
}

/// Demande de création, avec les mêmes réglages que le client web : privé = sur invitation, public = ouvert et répertorié.
fn create_request(name: &str, public: bool, space: bool) -> CreateRoom {
    let mut request = CreateRoom::new();
    request.name = Some(name.to_owned());
    request.preset = Some(if public { RoomPreset::PublicChat } else { RoomPreset::PrivateChat });
    request.visibility = if public { Visibility::Public } else { Visibility::Private };
    if space {
        let mut content = CreationContent::new();
        content.room_type = Some(RoomType::Space);
        request.creation_content = Raw::new(&content).ok();
    }
    request
}

async fn add_to_space(client: &Client, space: &Room, room: &Room) -> Result<(), String> {
    let me = client.user_id().ok_or("session sans identifiant utilisateur")?;
    let content = SpaceChildEventContent::new(vec![me.server_name().to_owned()]);
    space.send_state_event_for_key(room.room_id(), content).await.map(|_| ()).map_err(readable)
}

/// Message direct existant avec `user` ; sinon son invitation à discuter, acceptée ; sinon un nouveau, chiffré.
async fn open_direct(client: &Client, user: &UserId, sync_wait: Duration) -> Result<RoomId, String> {
    let user = SdkUserId::parse(user.as_str()).map_err(|_| "Identifiant invalide : attendu @nom:serveur.".to_owned())?;
    if let Some(room) = client.get_dm_room(&user) {
        return Ok(RoomId::from(room.room_id().as_str()));
    }
    for room in client.invited_rooms() {
        let from_user = room.invite_details().await.is_ok_and(|invite| invite.inviter_id == user);
        if from_user && room.is_direct().await.unwrap_or(false) {
            room.join().await.map_err(readable)?;
            return Ok(synced(client, &room, sync_wait).await);
        }
    }
    let room = client.create_dm(&user).await.map_err(readable)?;
    Ok(synced(client, &room, sync_wait).await)
}

/// Accusé de lecture sur le dernier événement de `room`, comme à l'ouverture du salon (`TimelineCommand::MarkRead`).
async fn mark_read(client: &Client, room: &RoomId) -> Result<(), String> {
    let timeline = joined_room(client, room)?.timeline().await.map_err(|err| err.to_string())?;
    if timeline.items().await.iter().all(|item| item.as_event().is_none()) {
        timeline.paginate_backwards(LAST_EVENTS).await.map_err(|err| err.to_string())?;
    }
    timeline.mark_as_read(ReceiptType::Read).await.map(|_| ()).map_err(|err| err.to_string())
}

/// Attend que `room` soit synchronisé (au plus `wait`) et renvoie son identifiant.
async fn synced(client: &Client, room: &Room, wait: Duration) -> RoomId {
    let _ = tokio::time::timeout(wait, client.await_room_remote_echo(room.room_id())).await;
    RoomId::from(room.room_id().as_str())
}

fn known_room(client: &Client, room: &RoomId, state: RoomState) -> Option<Room> {
    client.get_room(<&SdkRoomId>::try_from(room.as_str()).ok()?).filter(|room| room.state() == state)
}

fn joined_room(client: &Client, room: &RoomId) -> Result<Room, String> {
    known_room(client, room, RoomState::Joined).ok_or_else(|| "Tu ne fais plus partie de ce salon.".to_owned())
}

fn invited_room(client: &Client, room: &RoomId) -> Result<Room, String> {
    known_room(client, room, RoomState::Invited).ok_or_else(|| "Cette invitation n'est plus valable.".to_owned())
}

/// Message d'erreur d'une opération sur un salon. `MatrixError` lit un refus (`M_FORBIDDEN`) comme un mot de passe erroné, ce
/// qui n'a de sens qu'à la connexion.
fn readable(err: impl Into<matrix_sdk::Error>) -> String {
    let err = err.into();
    match err.client_api_error_kind() {
        Some(ErrorKind::Forbidden) => "Le serveur refuse : tu n'as pas les droits nécessaires.".to_owned(),
        Some(ErrorKind::NotFound) => "Introuvable sur le serveur (salon ou personne).".to_owned(),
        _ => MatrixError::from(err).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use domain::{RoomKind, RoomVm};
    use matrix_sdk::config::SyncSettings;
    use serde_json::{json, Value};

    use super::*;
    use crate::client::resume;
    use crate::test_support::{seed_store, temp_dir, FakeServer};

    const ME: &str = "@alice:localhost";
    const NO_WAIT: Duration = Duration::from_millis(50);

    fn state(kind: &str, key: &str, sender: &str, content: Value) -> Value {
        json!({
            "type": kind, "state_key": key, "sender": sender, "content": content,
            "event_id": format!("${kind}{}", key.replace(['!', '@', ':'], "_")), "origin_server_ts": 1,
        })
    }

    fn joined(events: Vec<Value>) -> Value {
        let mut state_events = vec![state("m.room.member", ME, ME, json!({ "membership": "join" }))];
        state_events.extend(events);
        json!({
            "state": { "events": state_events },
            "timeline": { "events": [{
                "type": "m.room.message", "sender": "@bob:localhost", "event_id": "$dernier", "origin_server_ts": 2,
                "content": { "msgtype": "m.text", "body": "salut" },
            }], "limited": false },
        })
    }

    fn invited(room_name: &str, direct: bool) -> Value {
        json!({ "invite_state": { "events": [
            { "type": "m.room.member", "state_key": "@bob:localhost", "sender": "@bob:localhost", "content": { "membership": "join", "displayname": "Bob" } },
            { "type": "m.room.name", "state_key": "", "sender": "@bob:localhost", "content": { "name": room_name } },
            { "type": "m.room.member", "state_key": ME, "sender": "@bob:localhost", "content": { "membership": "invite", "is_direct": direct } },
        ] } })
    }

    /// Un espace où j'ai tous les droits, un salon où je n'en ai aucun, un DM avec Bob, deux invitations.
    fn sync_response() -> Value {
        let create = |kind: Option<&str>| {
            let mut content = json!({ "creator": ME, "room_version": "10" });
            if let Some(kind) = kind {
                content["type"] = kind.into();
            }
            state("m.room.create", "", ME, content)
        };
        let levels = |mine: i64| state("m.room.power_levels", "", ME, json!({ "users": { ME: mine }, "state_default": 50 }));
        json!({
            "next_batch": "s1",
            "account_data": { "events": [{ "type": "m.direct", "content": { "@bob:localhost": ["!dm:localhost"] } }] },
            "rooms": {
                "join": {
                    "!espace:localhost": joined(vec![
                        create(Some("m.space")), levels(100),
                        state("m.room.name", "", ME, json!({ "name": "Équipe" })),
                        state("m.space.child", "!un:localhost", ME, json!({ "via": ["localhost"] })),
                        state("m.space.child", "!retire:localhost", ME, json!({})),
                    ]),
                    "!un:localhost": joined(vec![create(None), levels(0), state("m.room.name", "", ME, json!({ "name": "général" }))]),
                    "!dm:localhost": joined(vec![create(None), levels(100)]),
                },
                "invite": { "!projet:localhost": invited("Projet", false), "!prive:localhost": invited("Privé", true) },
            },
        })
    }

    /// Client synchronisé une fois avec un faux serveur sur la boucle locale (aucun accès à un vrai réseau).
    async fn synced_client(name: &str) -> (Client, FakeServer, std::path::PathBuf) {
        let server = FakeServer::start(|method, path| {
            let path = path.split('?').next().unwrap_or_default();
            Some(match (method, path.trim_start_matches("/_matrix/client/")) {
                ("GET", "versions") => json!({ "versions": ["v1.1", "v1.5", "v1.11"] }),
                ("GET", "v3/sync") => sync_response(),
                ("POST", "v3/keys/upload") => json!({ "one_time_key_counts": { "signed_curve25519": 50 } }),
                ("POST", "v3/createRoom") => json!({ "room_id": "!neuf:localhost" }),
                ("POST", path) if path.starts_with("v3/join/") || path.ends_with("/join") => json!({ "room_id": "!projet:localhost" }),
                ("PUT", path) if path.contains("/state/") => json!({ "event_id": "$etat" }),
                ("PUT", path) if path.contains("/account_data/") => json!({}),
                ("POST", path) if ["/leave", "/forget"].iter().any(|end| path.ends_with(end)) || path.contains("/receipt/") => json!({}),
                _ => return None,
            })
        });
        let dir = temp_dir(name);
        seed_store(&dir, server.url()).await;
        let (client, _) = resume(&dir).await.expect("reprise").expect("session");
        client.sync_once(SyncSettings::default()).await.expect("synchronisation simulée");
        server.clear();
        (client, server, dir)
    }

    fn find<'a>(rooms: &'a [RoomVm], id: &str) -> &'a RoomVm {
        rooms.iter().find(|room| room.id.as_str() == id).unwrap_or_else(|| panic!("{id} absent"))
    }

    #[tokio::test]
    async fn the_room_list_carries_spaces_rights_and_invitations() {
        let (client, _server, dir) = synced_client("rooms-list").await;
        let rooms = room_list(&client).await;
        let space = find(&rooms, "!espace:localhost");
        assert_eq!((space.kind, space.name.as_str()), (RoomKind::Space, "Équipe"));
        assert_eq!(space.children, [RoomId::from("!un:localhost")], "un enfant retiré (contenu vide) n'en est plus un");
        assert!(space.can_rename && space.can_add_rooms);
        let room = find(&rooms, "!un:localhost");
        assert!(!room.can_rename && !room.can_add_rooms, "niveau 0 : aucun droit");
        assert_eq!(find(&rooms, "!dm:localhost").kind, RoomKind::Dm);
        let invite = find(&rooms, "!projet:localhost");
        assert_eq!((invite.name.as_str(), invite.kind), ("Projet", RoomKind::Room));
        assert_eq!(invite.invite.as_ref().and_then(|i| i.inviter.as_deref()), Some("Bob"));
        assert_eq!(find(&rooms, "!prive:localhost").kind, RoomKind::Dm);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_room_is_created_then_attached_to_its_space() {
        let (client, server, dir) = synced_client("rooms-create").await;
        let command = RoomCommand::CreateRoom { name: "Dessins".into(), public: false, space: RoomId::from("!espace:localhost") };
        let outcome = run(&client, command, NO_WAIT).await.expect("création");
        assert_eq!((outcome.open, outcome.warning), (Some(RoomId::from("!neuf:localhost")), None));
        assert_eq!(
            server.body("POST", "/createRoom"),
            json!({ "name": "Dessins", "preset": "private_chat" }),
            "privé est la valeur par défaut de `visibility`, donc non envoyée"
        );
        assert_eq!(server.body("PUT", "/rooms/!espace:localhost/state/m.space.child/!neuf:localhost"), json!({ "via": ["localhost"] }));

        let error = run(&client, RoomCommand::CreateRoom { name: "x".into(), public: false, space: RoomId::from("!absent:localhost") }, NO_WAIT).await;
        assert!(error.is_err(), "sans l'espace, rien n'est créé");
        assert_eq!(server.count("POST", "/createRoom"), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_room_that_cannot_be_attached_is_still_opened_with_a_warning() {
        let (client, server, dir) = synced_client("rooms-warning").await;
        server.refuse("/state/m.space.child/");
        let command = RoomCommand::CreateRoom { name: "Dessins".into(), public: true, space: RoomId::from("!espace:localhost") };
        let outcome = run(&client, command, NO_WAIT).await.expect("le salon existe");
        assert_eq!(outcome.open, Some(RoomId::from("!neuf:localhost")));
        let warning = outcome.warning.expect("avertissement");
        assert!(warning.contains("pas rattaché") && warning.contains("droits"), "{warning}");
        assert_eq!(server.body("POST", "/createRoom")["visibility"], "public");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_space_is_created_with_its_type() {
        let (client, server, dir) = synced_client("rooms-space").await;
        run(&client, RoomCommand::CreateSpace { name: "Club".into(), public: true }, NO_WAIT).await.expect("création");
        assert_eq!(
            server.body("POST", "/createRoom"),
            json!({ "name": "Club", "preset": "public_chat", "visibility": "public", "creation_content": { "type": "m.space" } })
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn renaming_and_leaving_send_one_request_and_a_refusal_is_readable() {
        let (client, server, dir) = synced_client("rooms-rename").await;
        let room = RoomId::from("!un:localhost");
        run(&client, RoomCommand::Rename { room: room.clone(), name: "accueil".into() }, NO_WAIT).await.expect("renommage");
        assert_eq!(server.body("PUT", "/rooms/!un:localhost/state/m.room.name"), json!({ "name": "accueil" }));

        server.refuse("/state/m.room.name");
        let error = run(&client, RoomCommand::Rename { room: room.clone(), name: "x".into() }, NO_WAIT).await.expect_err("refus");
        assert!(error.contains("droits") && !error.contains("mot de passe"), "{error}");

        let outcome = run(&client, RoomCommand::Leave(room.clone()), NO_WAIT).await.expect("départ");
        assert_eq!(server.count("POST", "/rooms/!un:localhost/leave"), 1);
        assert!(outcome.rooms.iter().all(|r| r.id != room), "le salon quitté disparaît tout de suite");
        assert!(run(&client, RoomCommand::Leave(room), NO_WAIT).await.is_err(), "déjà quitté");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_invitation_is_accepted_or_declined() {
        let (client, server, dir) = synced_client("rooms-invites").await;
        let outcome = run(&client, RoomCommand::AcceptInvite(RoomId::from("!projet:localhost")), NO_WAIT).await.expect("acceptée");
        assert_eq!(outcome.open, Some(RoomId::from("!projet:localhost")));
        assert!(find(&outcome.rooms, "!projet:localhost").invite.is_none(), "devenue un salon rejoint");
        assert_eq!(server.count("POST", "!projet:localhost/join"), 1);

        let outcome = run(&client, RoomCommand::DeclineInvite(RoomId::from("!prive:localhost")), NO_WAIT).await.expect("refusée");
        assert_eq!(server.count("POST", "/rooms/!prive:localhost/leave"), 1);
        assert!(outcome.rooms.iter().all(|r| r.id.as_str() != "!prive:localhost"));
        assert!(run(&client, RoomCommand::AcceptInvite(RoomId::from("!prive:localhost")), NO_WAIT).await.is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn a_direct_message_is_found_again_or_created_encrypted() {
        let (client, server, dir) = synced_client("rooms-direct").await;
        let outcome = run(&client, RoomCommand::OpenDirect(UserId::from("@bob:localhost")), NO_WAIT).await.expect("retrouvé");
        assert_eq!(outcome.open, Some(RoomId::from("!dm:localhost")));
        assert_eq!(server.count("POST", "/createRoom"), 0, "aucun doublon");

        run(&client, RoomCommand::OpenDirect(UserId::from("@carol:localhost")), NO_WAIT).await.expect("créé");
        let request = server.body("POST", "/createRoom");
        assert_eq!((&request["is_direct"], &request["invite"]), (&json!(true), &json!(["@carol:localhost"])));
        assert_eq!(request["initial_state"][0]["type"], "m.room.encryption");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_invitation_to_talk_is_accepted_instead_of_creating_a_second_room() {
        let (client, server, dir) = synced_client("rooms-direct-invite").await;
        run(&client, RoomCommand::Leave(RoomId::from("!dm:localhost")), NO_WAIT).await.expect("départ du DM");
        let outcome = run(&client, RoomCommand::OpenDirect(UserId::from("@bob:localhost")), NO_WAIT).await.expect("invitation acceptée");
        assert_eq!(outcome.open, Some(RoomId::from("!prive:localhost")));
        assert_eq!(server.count("POST", "/createRoom"), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn several_rooms_are_marked_read_and_a_failure_is_counted() {
        let (client, server, dir) = synced_client("rooms-read").await;
        let rooms = ["!un:localhost", "!dm:localhost"].map(RoomId::from).to_vec();
        run(&client, RoomCommand::MarkRead(rooms.clone()), NO_WAIT).await.expect("lus");
        for room in ["!un:localhost", "!dm:localhost"] {
            assert_eq!(server.count("POST", &format!("/rooms/{room}/receipt/m.read/$dernier")), 1, "{room}");
        }
        let error = run(&client, RoomCommand::MarkRead(vec![RoomId::from("!absent:localhost")]), NO_WAIT).await.expect_err("échec");
        assert!(error.starts_with("1 salon"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
