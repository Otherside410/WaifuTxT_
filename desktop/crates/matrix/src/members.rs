//! Membres du salon affiché, carte de profil d'un membre et message direct.
//!
//! La synchronisation n'apporte que les membres qui ont parlé récemment ou dont l'état a changé : les silencieux sont demandés au
//! serveur (`GET /rooms/{salon}/members`), une seule fois par salon, par `Room::sync_members`.

use std::sync::Arc;

use domain::{
    avatar_key, member_name, MemberCardVm, MemberRole, MembersStatus, MembersUpdate, Presence, RoomId, RoomMemberVm, UserId,
};
use matrix_sdk::media::MediaFormat;
use matrix_sdk::ruma::events::room::MediaSource;
use matrix_sdk::ruma::events::room::power_levels::UserPowerLevel;
use matrix_sdk::ruma::profile::ProfileFieldName;
use matrix_sdk::ruma::{OwnedMxcUri, OwnedUserId, RoomId as SdkRoomId};
use matrix_sdk::sync::{RoomUpdate, State};
use matrix_sdk::{Client, Room, RoomMemberships};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};

use crate::error::MatrixError;
use crate::media::{download, ImageRequest, MediaCache, Variant};
use crate::timeline::ImageFetcher;

/// Champs de profil publics du client web (`src/lib/matrix.ts`) : clé, puis valeur utile dans l'objet.
const BANNER_FIELD: (&str, &str) = ("io.waifu.banner", "url");
const STATUS_FIELD: (&str, &str) = ("io.waifu.status_msg", "text");
const BIO_FIELD: (&str, &str) = ("io.waifu.bio", "text");

/// Suit les membres de `room` : publie d'abord ceux du store, puis la liste complète, puis chaque changement. Les photos ne sont
/// téléchargées que sur demande (`avatars`, des adresses `mxc://`). Se termine quand `avatars` est fermé.
pub async fn run_members(
    client: Client,
    room: RoomId,
    mut avatars: UnboundedReceiver<Vec<String>>,
    cache: Arc<MediaCache>,
    publish: impl Fn(MembersUpdate),
) {
    let sdk_room = SdkRoomId::parse(room.as_str()).ok().and_then(|id| client.get_room(&id));
    let Some(sdk_room) = sdk_room else {
        let status = MembersStatus::Partial("Salon introuvable sur ce compte.".to_owned());
        return publish(MembersUpdate::List { room, members: Vec::new(), presences: Vec::new(), status });
    };
    let (images_tx, mut images) = unbounded_channel();
    let mut fetcher = ImageFetcher::new(client.clone(), cache, images_tx);
    // Avant la première lecture : un changement survenu entre les deux ne sera pas manqué.
    let mut changes = sdk_room.subscribe_to_updates();
    let mut status = if sdk_room.are_members_synced() { MembersStatus::Complete } else { MembersStatus::Loading };
    publish(list(&client, &room, &sdk_room, status.clone()).await);

    let mut loading = Box::pin(sdk_room.sync_members());
    loop {
        tokio::select! {
            outcome = &mut loading, if status == MembersStatus::Loading => {
                status = match outcome {
                    Ok(()) => MembersStatus::Complete,
                    Err(err) => MembersStatus::Partial(MatrixError::from(err).to_string()),
                };
                publish(list(&client, &room, &sdk_room, status.clone()).await);
            }
            change = changes.recv() => {
                let concerned = match &change {
                    Ok(update) => concerns_members(update),
                    Err(RecvError::Lagged(_)) => true,
                    Err(RecvError::Closed) => return,
                };
                // Le serveur répond de nouveau : on complète une liste restée partielle.
                let retry = matches!(status, MembersStatus::Partial(_));
                if retry {
                    status = MembersStatus::Loading;
                    loading = Box::pin(sdk_room.sync_members());
                }
                if concerned || retry {
                    publish(list(&client, &room, &sdk_room, status.clone()).await);
                }
            }
            asked = avatars.recv() => {
                let Some(asked) = asked else { return };
                fetcher.request(asked.into_iter().map(avatar_request).collect());
            }
            Some((key, payload)) = images.recv() => {
                publish(MembersUpdate::Avatar { room: room.clone(), key, payload });
            }
        }
    }
}

fn avatar_request(mxc: String) -> ImageRequest {
    ImageRequest { key: avatar_key(&mxc), source: MediaSource::Plain(OwnedMxcUri::from(mxc)), thumbnail: None, declared_size: None }
}

/// Arrivée, départ, nom, photo ou droits : le reste (des messages, surtout) ne justifie pas de relire la liste.
fn concerns_members(update: &RoomUpdate) -> bool {
    let RoomUpdate::Joined { updates, .. } = update else { return true };
    let concerned = |kind: Option<String>| matches!(kind.as_deref(), Some("m.room.member" | "m.room.power_levels"));
    let (State::Before(state) | State::After(state)) = &updates.state;
    state.iter().any(|raw| concerned(raw.get_field("type").ok().flatten()))
        || updates.timeline.events.iter().any(|event| concerned(event.raw().get_field("type").ok().flatten()))
}

/// Membres présents (ni invités ni partis, comme sur le web), lus dans le store.
async fn list(client: &Client, room: &RoomId, sdk_room: &Room, status: MembersStatus) -> MembersUpdate {
    let (members, status) = match sdk_room.members_no_sync(RoomMemberships::JOIN).await {
        Ok(members) => (members, status),
        Err(err) => (Vec::new(), MembersStatus::Partial(MatrixError::from(err).to_string())),
    };
    let ids: Vec<OwnedUserId> = members.iter().map(|member| member.user_id().to_owned()).collect();
    let presences = client.state_store().get_presence_events(&ids).await.unwrap_or_default();
    let presences = presences.iter().filter_map(|raw| raw.deserialize().ok());
    MembersUpdate::List {
        room: room.clone(),
        members: members
            .iter()
            .map(|member| RoomMemberVm {
                user_id: UserId::from(member.user_id().as_str()),
                name: member_name(member.display_name(), member.name_ambiguous(), member.user_id().as_str()),
                avatar: member.avatar_url().map(ToString::to_string),
                role: MemberRole::from_power_level(match member.power_level() {
                    UserPowerLevel::Int(level) => Some(level.into()),
                    _ => None,
                }),
            })
            .collect(),
        presences: presences.map(|event| (UserId::from(event.sender.as_str()), Presence::from_matrix(event.content.presence.as_str()))).collect(),
        status,
    }
}

/// Statut, bio et bannière de `user`. Un champ absent, refusé ou inconnu du serveur est simplement vide.
pub async fn member_card(client: &Client, cache: &MediaCache, user: &UserId) -> MemberCardVm {
    let Ok(user) = OwnedUserId::try_from(user.as_str()) else {
        return MemberCardVm::default();
    };
    let field = |(name, key): (&'static str, &'static str)| {
        let user = user.clone();
        async move {
            let value = client.account().fetch_profile_field_of(user, ProfileFieldName::from(name)).await.ok()??;
            let text = value.value().get(key)?.as_str()?.trim().to_owned();
            (!text.is_empty()).then_some(text)
        }
    };
    let (banner, status, bio) = tokio::join!(field(BANNER_FIELD), field(STATUS_FIELD), field(BIO_FIELD));
    // Le statut porté par la présence prime, comme sur le web.
    let presence = client.state_store().get_presence_events(std::slice::from_ref(&user)).await.unwrap_or_default();
    let live = presence.first().and_then(|raw| raw.deserialize().ok()).and_then(|event| event.content.status_msg);
    let banner = match banner.map(OwnedMxcUri::from).filter(|uri| uri.is_valid()) {
        Some(uri) => {
            let key = avatar_key(uri.as_str());
            download(client, cache, &key, Variant::Full, MediaSource::Plain(uri), MediaFormat::File).await.ok()
        }
        None => None,
    };
    MemberCardVm { status: live.map(|text| text.trim().to_owned()).filter(|text| !text.is_empty()).or(status), bio, banner }
}

/// Message direct existant avec `user`, sinon un nouveau, chiffré, où cette personne est invitée.
pub async fn open_direct(client: &Client, user: &UserId) -> Result<RoomId, String> {
    let user = OwnedUserId::try_from(user.as_str()).map_err(|_| "Identifiant invalide.".to_owned())?;
    let room = match client.get_dm_room(&user) {
        Some(room) => room,
        None => client
            .create_dm(&user)
            .await
            .map_err(|err| format!("Message direct impossible : {}", MatrixError::from(err)))?,
    };
    Ok(RoomId::from(room.room_id().as_str()))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use domain::MediaPayload;
    use matrix_sdk::config::SyncSettings;
    use serde_json::{json, Value};
    use tokio::sync::mpsc::UnboundedSender;

    use super::*;
    use crate::client::resume;
    use crate::test_support::{fake_server, seed_store, temp_dir, Request, Requests};

    const ROOM: &str = "!salon:localhost";

    fn member(user: &str, name: Option<&str>, membership: &str) -> Value {
        let mut content = json!({ "membership": membership });
        if let Some(name) = name {
            content["displayname"] = json!(name);
        }
        if user == "@bob:localhost" {
            content["avatar_url"] = json!("mxc://localhost/bob");
        }
        json!({ "type": "m.room.member", "state_key": user, "sender": user, "event_id": format!("${}-{membership}", &user[1..4]),
            "origin_server_ts": 1, "room_id": ROOM, "content": content })
    }

    fn synced(batch: &str, state: Value) -> Value {
        json!({
            "next_batch": batch,
            "presence": { "events": [{ "type": "m.presence", "sender": "@bob:localhost", "content": { "presence": "online", "status_msg": "Au travail" } }] },
            "rooms": { "join": { ROOM: { "state": { "events": state }, "timeline": { "events": [], "limited": false } } } },
        })
    }

    /// Salon dont la synchronisation ne donne qu'Alice (moi) et Bob ; Carol et Dan n'ont jamais écrit, Eve est invitée, Zed parti.
    /// `down` : le serveur refuse la liste complète.
    async fn synced_client(name: &str, down: Arc<AtomicBool>) -> (Client, Requests, PathBuf) {
        let (url, requests) = fake_server(move |request: &Request| {
            let path = request.target.split('?').next().unwrap_or_default();
            if path.ends_with("/sync") {
                let state = if request.target.contains("since=s1") {
                    json!([member("@dan:localhost", Some("Dan"), "leave")])
                } else {
                    json!([
                        { "type": "m.room.create", "state_key": "", "sender": "@alice:localhost", "event_id": "$create", "origin_server_ts": 1,
                            "content": { "room_version": "10", "creator": "@alice:localhost" } },
                        { "type": "m.room.power_levels", "state_key": "", "sender": "@alice:localhost", "event_id": "$levels",
                            "origin_server_ts": 1, "content": { "users": { "@alice:localhost": 100, "@carol:localhost": 50 } } },
                        member("@alice:localhost", Some("Alice"), "join"),
                        member("@bob:localhost", Some("Bob"), "join"),
                    ])
                };
                return (200, synced(if request.target.contains("since=s1") { "s2" } else { "s1" }, state));
            }
            if path.ends_with("/members") {
                if down.load(Ordering::SeqCst) {
                    return (403, json!({ "errcode": "M_FORBIDDEN", "error": "non" }));
                }
                return (200, json!({ "chunk": [
                    member("@alice:localhost", Some("Alice"), "join"),
                    member("@bob:localhost", Some("Bob"), "join"),
                    member("@carol:localhost", Some("Bob"), "join"),
                    member("@dan:localhost", None, "join"),
                    member("@eve:localhost", Some("Eve"), "invite"),
                    member("@zed:localhost", Some("Zed"), "leave"),
                ] }));
            }
            match path.rsplit('/').next() {
                Some("createRoom") => (200, json!({ "room_id": "!nouveau:localhost" })),
                Some("io.waifu.bio") => (200, json!({ "io.waifu.bio": { "text": " Salut " } })),
                Some("io.waifu.status_msg") => (200, json!({ "io.waifu.status_msg": { "text": "Ailleurs" } })),
                Some(field) if field.starts_with("io.waifu.") => (404, json!({ "errcode": "M_NOT_FOUND", "error": "absent" })),
                _ => (200, json!({})),
            }
        });
        let dir = temp_dir(name);
        seed_store(&dir, &url).await;
        let (client, _) = resume(&dir).await.expect("reprise").expect("session");
        client.sync_once(SyncSettings::default()).await.expect("synchronisation");
        (client, requests, dir)
    }

    fn watch(client: &Client) -> (UnboundedReceiver<MembersUpdate>, UnboundedSender<Vec<String>>) {
        let (tx, rx) = unbounded_channel();
        let (avatars, asked) = unbounded_channel();
        let cache = Arc::new(MediaCache::new());
        tokio::spawn(run_members(client.clone(), RoomId::from(ROOM), asked, cache, move |update| {
            let _ = tx.send(update);
        }));
        (rx, avatars)
    }

    /// Prochaine liste : `(identifiant, nom, rôle)` par identifiant croissant, et son état.
    async fn next_list(updates: &mut UnboundedReceiver<MembersUpdate>) -> (Vec<(String, String, MemberRole)>, MembersStatus) {
        let update = tokio::time::timeout(Duration::from_secs(20), updates.recv()).await.expect("mise à jour").expect("canal ouvert");
        let MembersUpdate::List { members, presences, status, .. } = update else { panic!("liste attendue : {update:?}") };
        assert_eq!(presences, [(UserId::from("@bob:localhost"), Presence::Online)]);
        let mut members: Vec<_> = members.into_iter().map(|m| (m.user_id.to_string(), m.name, m.role)).collect();
        members.sort();
        (members, status)
    }

    fn entry(user: &str, name: &str, role: MemberRole) -> (String, String, MemberRole) {
        (user.to_owned(), name.to_owned(), role)
    }

    #[tokio::test]
    async fn known_members_come_first_then_silent_ones_then_each_change() {
        let (client, requests, dir) = synced_client("members-list", Arc::default()).await;
        let (mut updates, _avatars) = watch(&client);
        let alice = entry("@alice:localhost", "Alice", MemberRole::Admin);
        let (first, status) = next_list(&mut updates).await;
        assert_eq!(first, [alice.clone(), entry("@bob:localhost", "Bob", MemberRole::Member)]);
        assert_eq!(status, MembersStatus::Loading);

        let (all, status) = next_list(&mut updates).await;
        let twins = [
            entry("@bob:localhost", "Bob (@bob:localhost)", MemberRole::Member),
            entry("@carol:localhost", "Bob (@carol:localhost)", MemberRole::Moderator),
        ];
        let [bob, carol] = twins;
        let dan = entry("@dan:localhost", "@dan:localhost", MemberRole::Member);
        assert_eq!(all, [alice.clone(), bob.clone(), carol.clone(), dan], "ni doublon, ni invitée, ni membre parti");
        assert_eq!(status, MembersStatus::Complete);

        client.sync_once(SyncSettings::default().token("s1")).await.expect("départ de Dan");
        assert_eq!(next_list(&mut updates).await, (vec![alice, bob, carol], MembersStatus::Complete));

        // Rouvrir le panneau : tout de suite complet, sans nouvelle demande.
        let (mut again, _avatars) = watch(&client);
        assert_eq!(next_list(&mut again).await.1, MembersStatus::Complete);
        let asked = requests.lock().expect("requêtes").iter().filter(|request| request.target.contains("/members")).count();
        assert_eq!(asked, 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_refused_list_keeps_the_known_members_and_is_completed_later() {
        let down = Arc::new(AtomicBool::new(true));
        let (client, _, dir) = synced_client("members-refused", Arc::clone(&down)).await;
        let (mut updates, _avatars) = watch(&client);
        assert_eq!(next_list(&mut updates).await.0.len(), 2);
        let (kept, status) = next_list(&mut updates).await;
        assert_eq!(kept.len(), 2, "les membres connus restent");
        assert!(matches!(status, MembersStatus::Partial(message) if !message.is_empty()));

        down.store(false, Ordering::SeqCst);
        client.sync_once(SyncSettings::default().token("s1")).await.expect("synchronisation");
        assert_eq!(next_list(&mut updates).await.1, MembersStatus::Loading);
        let (all, status) = next_list(&mut updates).await;
        assert_eq!((all.len(), status), (4, MembersStatus::Complete));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn photos_are_only_downloaded_when_asked_for() {
        let (client, requests, dir) = synced_client("members-avatars", Arc::default()).await;
        let (mut updates, avatars) = watch(&client);
        next_list(&mut updates).await;
        next_list(&mut updates).await;
        let downloads = || requests.lock().expect("requêtes").iter().filter(|request| request.target.contains("/localhost/bob")).count();
        assert_eq!(downloads(), 0);
        avatars.send(vec!["mxc://localhost/bob".into()]).expect("demande");
        let update = tokio::time::timeout(Duration::from_secs(20), updates.recv()).await.expect("photo").expect("canal ouvert");
        let MembersUpdate::Avatar { key, payload: MediaPayload::Ready(_), .. } = update else { panic!("{update:?}") };
        assert_eq!(key, avatar_key("mxc://localhost/bob"));
        assert_eq!(downloads(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_card_gathers_the_public_fields_and_prefers_the_live_status() {
        let (client, _, dir) = synced_client("members-card", Arc::default()).await;
        let cache = MediaCache::new();
        let card = member_card(&client, &cache, &UserId::from("@bob:localhost")).await;
        assert_eq!((card.status.as_deref(), card.bio.as_deref(), card.banner), (Some("Au travail"), Some("Salut"), None));
        let card = member_card(&client, &cache, &UserId::from("@carol:localhost")).await;
        assert_eq!(card.status.as_deref(), Some("Ailleurs"), "sans présence : champ de profil");
        assert_eq!(member_card(&client, &cache, &UserId::from("pas un identifiant")).await, MemberCardVm::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_direct_message_is_created_encrypted_once_then_found_again() {
        let (client, requests, dir) = synced_client("members-direct", Arc::default()).await;
        let bob = UserId::from("@bob:localhost");
        assert_eq!(open_direct(&client, &bob).await, Ok(RoomId::from("!nouveau:localhost")));
        let sent: Vec<Request> = requests.lock().expect("requêtes").iter().filter(|r| r.method == "POST" && r.target.ends_with("/createRoom")).cloned().collect();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].content_type, "application/json");
        let body = sent[0].json();
        assert_eq!((&body["is_direct"], &body["invite"]), (&json!(true), &json!(["@bob:localhost"])));
        assert_eq!(body["initial_state"][0]["type"], "m.room.encryption");
        assert!(open_direct(&client, &UserId::from("bob")).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
