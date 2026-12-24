//! Liste des salons lue sur l'état **déjà synchronisé** (aucun appel réseau).

use domain::{sort_rooms, InviteVm, RoomId, RoomKind, RoomVm};
use matrix_sdk::deserialized_responses::SyncOrStrippedState;
use matrix_sdk::ruma::events::space::child::SpaceChildEventContent;
use matrix_sdk::ruma::events::{StateEventType, SyncStateEvent};
use matrix_sdk::{Client, Room, RoomDisplayName};

/// Nom affiché quand le SDK n'a aucun nom exploitable.
const UNNAMED_ROOM: &str = "Salon sans nom";

fn display_name(name: Option<RoomDisplayName>) -> String {
    match name {
        Some(
            RoomDisplayName::Named(n)
            | RoomDisplayName::Aliased(n)
            | RoomDisplayName::Calculated(n)
            | RoomDisplayName::EmptyWas(n),
        ) if !n.trim().is_empty() => n,
        _ => UNNAMED_ROOM.to_owned(),
    }
}

async fn kind_of(room: &Room) -> RoomKind {
    if room.is_space() {
        RoomKind::Space
    } else if room.is_direct().await.unwrap_or(false) {
        RoomKind::Dm
    } else {
        RoomKind::Room
    }
}

/// Salons annoncés par l'espace `space`. Un `m.space.child` au contenu vide (enfant retiré) ne se lit pas et est ignoré.
async fn space_children(space: &Room) -> Vec<RoomId> {
    let events = space.get_state_events_static::<SpaceChildEventContent>().await.unwrap_or_default();
    events
        .iter()
        .filter_map(|raw| match raw.deserialize().ok()? {
            SyncOrStrippedState::Sync(SyncStateEvent::Original(event)) => Some(RoomId::from(event.state_key.as_str())),
            _ => None,
        })
        .collect()
}

async fn joined_vm(client: &Client, room: &Room) -> RoomVm {
    let kind = kind_of(room).await;
    let unread = u32::try_from(room.num_unread_notifications()).unwrap_or(u32::MAX);
    let mut vm = RoomVm::new(RoomId::from(room.room_id().as_str()), display_name(room.cached_display_name()), kind, unread);
    if let Some(me) = client.user_id() {
        let levels = room.power_levels_or_default().await;
        vm.can_rename = levels.user_can_send_state(me, StateEventType::RoomName);
        vm.can_add_rooms = kind == RoomKind::Space && levels.user_can_send_state(me, StateEventType::SpaceChild);
    }
    if kind == RoomKind::Space {
        vm.children = space_children(room).await;
    }
    vm
}

async fn invited_vm(room: &Room) -> RoomVm {
    // Le nom d'un salon où l'on est seulement invité n'est pas toujours calculé d'avance ; il l'est ici sur l'état local.
    let name = match room.cached_display_name() {
        Some(name) => Some(name),
        None => room.display_name().await.ok(),
    };
    let mut vm = RoomVm::new(RoomId::from(room.room_id().as_str()), display_name(name), kind_of(room).await, 0);
    let details = room.invite_details().await.ok();
    vm.invite = Some(InviteVm {
        inviter: details.map(|invite| invite.inviter.map_or_else(|| invite.inviter_id.to_string(), |member| member.name().to_owned())),
    });
    vm
}

/// Salons rejoints et invitations, triés espaces → salons → DMs. À l'intérieur d'une catégorie, l'ordre est celui du
/// nom (insensible à la casse) puis de l'identifiant : le SDK ne définit pas d'ordre, celui-ci est
/// déterministe d'une synchronisation à l'autre.
pub async fn room_list(client: &Client) -> Vec<RoomVm> {
    let mut rooms = Vec::new();
    for room in client.joined_rooms() {
        rooms.push(joined_vm(client, &room).await);
    }
    for room in client.invited_rooms() {
        rooms.push(invited_vm(&room).await);
    }
    rooms.sort_by(|a, b| {
        a.name.to_lowercase().cmp(&b.name.to_lowercase()).then_with(|| a.id.cmp(&b.id))
    });
    sort_rooms(&mut rooms);
    rooms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_name_uses_any_named_variant() {
        assert_eq!(display_name(Some(RoomDisplayName::Named("Général".into()))), "Général");
        assert_eq!(display_name(Some(RoomDisplayName::Aliased("#a:b".into()))), "#a:b");
        assert_eq!(display_name(Some(RoomDisplayName::Calculated("Alice".into()))), "Alice");
    }

    #[test]
    fn display_name_falls_back_when_empty() {
        assert_eq!(display_name(None), UNNAMED_ROOM);
        assert_eq!(display_name(Some(RoomDisplayName::Empty)), UNNAMED_ROOM);
        assert_eq!(display_name(Some(RoomDisplayName::Named("  ".into()))), UNNAMED_ROOM);
    }
}
