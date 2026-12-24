//! Vue d'un salon pour l'UI : l'UI ne voit jamais un identifiant ou un type `matrix-sdk` brut.

use std::collections::{HashMap, HashSet};

use crate::{RoomId, UserId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoomKind {
    Space,
    Room,
    Dm,
}

impl RoomKind {
    /// Rang d'affichage : espaces, puis salons, puis messages directs.
    fn rank(self) -> u8 {
        match self {
            Self::Space => 0,
            Self::Room => 1,
            Self::Dm => 2,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomVm {
    pub id: RoomId,
    pub name: String,
    pub kind: RoomKind,
    pub unread: u32,
    pub avatar_initials: String,
    /// Salons et sous-espaces annoncés par un espace (`m.space.child`), y compris ceux que je n'ai pas rejoints.
    pub children: Vec<RoomId>,
    /// Ai-je le droit de renommer ce salon, et (pour un espace) d'y ajouter un salon ?
    pub can_rename: bool,
    pub can_add_rooms: bool,
    /// Invitation en attente de ma réponse ; `None` : salon rejoint.
    pub invite: Option<InviteVm>,
}

/// Invitation reçue.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct InviteVm {
    /// Nom de la personne qui invite, si elle est connue.
    pub inviter: Option<String>,
}

impl RoomVm {
    pub fn new(id: RoomId, name: impl Into<String>, kind: RoomKind, unread: u32) -> Self {
        let name = name.into();
        let avatar_initials = initials(&name);
        Self {
            id,
            name,
            kind,
            unread,
            avatar_initials,
            children: Vec::new(),
            can_rename: false,
            can_add_rooms: false,
            invite: None,
        }
    }
}

/// Jusqu'à deux initiales (première lettre des deux premiers mots), en majuscules ; `?` si le nom
/// ne contient aucun caractère alphanumérique. Les `#`, `@` et autres préfixes sont ignorés.
pub fn initials(name: &str) -> String {
    let letters: String = name
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .filter_map(|word| word.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "?".to_owned()
    } else {
        letters
    }
}

/// Tri d'affichage **stable** : espaces, puis salons, puis DMs. À l'intérieur d'une catégorie,
/// l'ordre d'entrée (celui que fournit la couche Matrix) est conservé.
pub fn sort_rooms(rooms: &mut [RoomVm]) {
    rooms.sort_by_key(|room| room.kind.rank());
}

/// Titre d'une section de la liste des salons.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SectionTitle {
    Invitations,
    Rooms,
    Directs,
    /// Sous-espace, par son nom (une « catégorie » du client web).
    Space(String),
}

/// Section de la liste des salons : positions dans la liste complète.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: SectionTitle,
    pub rooms: Vec<usize>,
}

/// Ce qu'une icône du rail signale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Badge {
    pub unread: u32,
    pub invites: usize,
}

fn is_joined_space(room: &RoomVm) -> bool {
    room.kind == RoomKind::Space && room.invite.is_none()
}

fn positions(rooms: &[RoomVm]) -> HashMap<&RoomId, usize> {
    rooms.iter().enumerate().map(|(i, room)| (&room.id, i)).collect()
}

/// `space` puis ses sous-espaces rejoints, en profondeur ; chacun une seule fois, même si des espaces se contiennent l'un l'autre.
fn space_tree(rooms: &[RoomVm], space: usize) -> Vec<usize> {
    let positions = positions(rooms);
    let (mut found, mut pending, mut seen) = (Vec::new(), vec![space], HashSet::new());
    while let Some(i) = pending.pop() {
        if seen.insert(i) {
            found.push(i);
            let children = rooms[i].children.iter().rev().filter_map(|id| positions.get(id).copied());
            pending.extend(children.filter(|i| is_joined_space(&rooms[*i])));
        }
    }
    found
}

/// Espaces du rail : ceux qu'aucun autre espace rejoint ne contient. Des espaces qui se contiennent en boucle seraient tous
/// écartés : le premier de la boucle est alors gardé.
pub fn top_spaces(rooms: &[RoomVm]) -> Vec<usize> {
    let contained: HashSet<&RoomId> = rooms
        .iter()
        .filter(|room| is_joined_space(room))
        .flat_map(|space| space.children.iter().filter(|child| **child != space.id))
        .collect();
    let spaces = || (0..rooms.len()).filter(|i| is_joined_space(&rooms[*i]));
    let mut top: Vec<usize> = spaces().filter(|i| !contained.contains(&rooms[*i].id)).collect();
    let mut reached: HashSet<usize> = top.iter().flat_map(|i| space_tree(rooms, *i)).collect();
    for i in spaces() {
        if !reached.contains(&i) {
            reached.extend(space_tree(rooms, i));
            top.push(i);
        }
    }
    top.sort_unstable();
    top
}

/// Sections à afficher pour l'espace `space`, ou pour l'accueil (`None` : messages directs et salons hors de tout espace). Une
/// section vide n'est pas renvoyée. Même répartition que le client web.
pub fn sections(rooms: &[RoomVm], space: Option<&RoomId>) -> Vec<Section> {
    let positions = positions(rooms);
    let mut sections = Vec::new();
    let mut add = |title: SectionTitle, rooms: Vec<usize>| {
        if !rooms.is_empty() {
            sections.push(Section { title, rooms });
        }
    };
    match space {
        None => {
            let in_a_space: HashSet<&RoomId> =
                rooms.iter().filter(|room| is_joined_space(room)).flat_map(|space| &space.children).collect();
            let select = |keep: &dyn Fn(&RoomVm) -> bool| (0..rooms.len()).filter(|i| keep(&rooms[*i])).collect();
            add(SectionTitle::Invitations, select(&|r| r.invite.is_some() && !in_a_space.contains(&r.id)));
            add(SectionTitle::Rooms, select(&|r| r.invite.is_none() && r.kind == RoomKind::Room && !in_a_space.contains(&r.id)));
            add(SectionTitle::Directs, select(&|r| r.invite.is_none() && r.kind == RoomKind::Dm));
        }
        Some(space) => {
            let Some(&root) = positions.get(space) else {
                return sections;
            };
            let tree = space_tree(rooms, root);
            let children = |space: usize| -> Vec<usize> {
                let known: HashSet<usize> = rooms[space].children.iter().filter_map(|id| positions.get(id).copied()).collect();
                (0..rooms.len()).filter(|i| known.contains(i)).collect()
            };
            let mut invited: Vec<usize> =
                tree.iter().flat_map(|space| children(*space)).filter(|i| rooms[*i].invite.is_some()).collect();
            invited.sort_unstable();
            invited.dedup();
            add(SectionTitle::Invitations, invited);
            for space in tree {
                let title = if space == root { SectionTitle::Rooms } else { SectionTitle::Space(rooms[space].name.clone()) };
                add(title, children(space).into_iter().filter(|i| rooms[*i].invite.is_none() && rooms[*i].kind != RoomKind::Space).collect());
            }
        }
    }
    sections
}

/// Salons rejoints et non lus de l'espace `space` (ou de l'accueil), sans doublon.
pub fn unread_rooms(rooms: &[RoomVm], space: Option<&RoomId>) -> Vec<RoomId> {
    let mut unread: Vec<usize> = sections(rooms, space)
        .into_iter()
        .flat_map(|section| section.rooms)
        .filter(|i| rooms[*i].invite.is_none() && rooms[*i].unread > 0)
        .collect();
    unread.sort_unstable();
    unread.dedup();
    unread.into_iter().map(|i| rooms[i].id.clone()).collect()
}

/// Pastille de l'espace `space` (ou de l'accueil) dans le rail.
pub fn space_badge(rooms: &[RoomVm], space: Option<&RoomId>) -> Badge {
    let unread = unread_rooms(rooms, space);
    let total = rooms.iter().filter(|room| unread.contains(&room.id)).fold(0u32, |sum, room| sum.saturating_add(room.unread));
    let invites = sections(rooms, space).iter().filter(|s| s.title == SectionTitle::Invitations).map(|s| s.rooms.len()).sum();
    Badge { unread: total, invites }
}

/// Opération sur les salons demandée par l'utilisateur, exécutée par la couche Matrix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoomCommand {
    CreateSpace { name: String, public: bool },
    /// Créer un salon et le rattacher à l'espace `space` (`m.space.child`).
    CreateRoom { name: String, public: bool, space: RoomId },
    Rename { room: RoomId, name: String },
    Leave(RoomId),
    AcceptInvite(RoomId),
    DeclineInvite(RoomId),
    /// Ouvrir le message direct avec cette personne, en le créant s'il n'existe pas.
    OpenDirect(UserId),
    MarkRead(Vec<RoomId>),
}

/// Résultat d'une [`RoomCommand`] réussie.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RoomOutcome {
    /// Salon ou espace à ouvrir (créé, rejoint ou retrouvé).
    pub open: Option<RoomId>,
    /// Liste des salons après l'opération.
    pub rooms: Vec<RoomVm>,
    /// Ce qui n'a pas marché alors que l'essentiel est fait.
    pub warning: Option<String>,
}

/// Longueur maximale d'un nom de salon, en caractères (un événement Matrix est borné, un titre doit rester lisible).
const MAX_ROOM_NAME_CHARS: usize = 255;

/// Nom de salon ou d'espace à enregistrer pour la saisie `raw`.
pub fn validate_room_name(raw: &str) -> Result<String, String> {
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        Err("Le nom est requis.".to_owned())
    } else if name.chars().count() > MAX_ROOM_NAME_CHARS {
        Err(format!("Le nom est trop long ({MAX_ROOM_NAME_CHARS} caractères au plus)."))
    } else {
        Ok(name)
    }
}

/// Identifiant de la personne à qui écrire : `@alice:serveur`, ou `alice` / `@alice` complété par mon serveur (`own` est mon
/// identifiant).
pub fn validate_contact(raw: &str, own: &str) -> Result<UserId, String> {
    let typed = raw.trim().trim_start_matches('@');
    if typed.is_empty() {
        return Err("Indique un identifiant, par exemple @alice:exemple.org.".to_owned());
    }
    let (local, server) = match typed.split_once(':') {
        Some(parts) => parts,
        None => (typed, own.split_once(':').map_or("", |(_, server)| server)),
    };
    let valid = |part: &str| !part.is_empty() && !part.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '/' | '@' | '#' | '!'));
    if !valid(local) || !valid(server) {
        return Err("Identifiant invalide : attendu @nom:serveur.".to_owned());
    }
    let id = format!("@{local}:{server}");
    if id == own {
        return Err("C'est ton propre identifiant.".to_owned());
    }
    Ok(UserId::from(id.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn room(id: &str, name: &str, kind: RoomKind) -> RoomVm {
        RoomVm::new(RoomId::from(id), name, kind, 0)
    }

    fn ids(rooms: &[RoomVm]) -> Vec<&str> {
        rooms.iter().map(|r| r.id.as_str()).collect()
    }

    #[test]
    fn sorts_spaces_then_rooms_then_dms() {
        let mut rooms = vec![
            room("!dm", "Alice", RoomKind::Dm),
            room("!r1", "général", RoomKind::Room),
            room("!s1", "Serveur", RoomKind::Space),
        ];
        sort_rooms(&mut rooms);
        assert_eq!(ids(&rooms), ["!s1", "!r1", "!dm"]);
    }

    #[test]
    fn sort_is_stable_within_a_kind() {
        let mut rooms = vec![
            room("!r3", "c", RoomKind::Room),
            room("!s2", "z", RoomKind::Space),
            room("!r1", "a", RoomKind::Room),
            room("!s1", "y", RoomKind::Space),
            room("!r2", "b", RoomKind::Room),
        ];
        sort_rooms(&mut rooms);
        assert_eq!(ids(&rooms), ["!s2", "!s1", "!r3", "!r1", "!r2"]);
    }

    #[test]
    fn sort_is_idempotent() {
        let mut rooms = vec![room("!a", "a", RoomKind::Dm), room("!b", "b", RoomKind::Space)];
        sort_rooms(&mut rooms);
        let once = rooms.clone();
        sort_rooms(&mut rooms);
        assert_eq!(rooms, once);
    }

    #[test]
    fn initials_come_from_first_two_words() {
        assert_eq!(initials("Waifu Chat Dev"), "WC");
        assert_eq!(initials("général"), "G");
        assert_eq!(initials("#salon-test"), "ST");
        assert_eq!(initials("@alice:example.org"), "AE");
    }

    #[test]
    fn initials_fall_back_when_name_has_no_letters() {
        assert_eq!(initials(""), "?");
        assert_eq!(initials("  --  "), "?");
    }

    #[test]
    fn new_fills_initials() {
        assert_eq!(room("!x", "Mon Salon", RoomKind::Room).avatar_initials, "MS");
    }

    /// Serveur (salon a, sous-espace « Jeux » avec b et une invitation), un salon isolé, un DM aussi rangé dans l'espace.
    fn organized() -> Vec<RoomVm> {
        let id = |id: &str| RoomId::from(id);
        let mut rooms = vec![
            room("!serveur", "Serveur", RoomKind::Space),
            room("!jeux", "Jeux", RoomKind::Space),
            room("!a", "a", RoomKind::Room),
            room("!b", "b", RoomKind::Room),
            room("!seul", "seul", RoomKind::Room),
            room("!invite", "invité", RoomKind::Room),
            room("!dm", "Alice", RoomKind::Dm),
        ];
        rooms[0].children = vec![id("!a"), id("!jeux"), id("!dm"), id("!inconnu")];
        rooms[1].children = vec![id("!b"), id("!invite")];
        rooms[5].invite = Some(InviteVm::default());
        for (i, unread) in [(2, 1), (3, 2), (4, 4), (6, 8)] {
            rooms[i].unread = unread;
        }
        rooms
    }

    fn shown(rooms: &[RoomVm], space: Option<&str>) -> Vec<(SectionTitle, Vec<String>)> {
        sections(rooms, space.map(RoomId::from).as_ref())
            .into_iter()
            .map(|s| (s.title, s.rooms.iter().map(|i| rooms[*i].id.to_string()).collect()))
            .collect()
    }

    fn section(title: SectionTitle, ids: &[&str]) -> (SectionTitle, Vec<String>) {
        (title, ids.iter().map(|id| (*id).to_owned()).collect())
    }

    #[test]
    fn home_shows_directs_and_rooms_outside_every_space() {
        let rooms = organized();
        assert_eq!(shown(&rooms, None), [section(SectionTitle::Rooms, &["!seul"]), section(SectionTitle::Directs, &["!dm"])]);
        assert!(shown(&[], None).is_empty());
    }

    #[test]
    fn a_space_shows_its_rooms_its_sub_spaces_and_its_invitations() {
        let rooms = organized();
        assert_eq!(
            shown(&rooms, Some("!serveur")),
            [
                section(SectionTitle::Invitations, &["!invite"]),
                section(SectionTitle::Rooms, &["!a", "!dm"]),
                section(SectionTitle::Space("Jeux".into()), &["!b"]),
            ]
        );
        assert!(shown(&rooms, Some("!disparu")).is_empty());
    }

    #[test]
    fn an_invitation_outside_every_space_is_on_the_home_page() {
        let mut rooms = organized();
        rooms[1].children.clear();
        assert_eq!(shown(&rooms, None)[0], section(SectionTitle::Invitations, &["!invite"]));
        // Un espace où l'on est invité n'est pas encore un espace du rail.
        rooms[1].invite = Some(InviteVm::default());
        rooms[0].children.clear();
        assert_eq!(top_spaces(&rooms), [0]);
        assert_eq!(shown(&rooms, None)[0], section(SectionTitle::Invitations, &["!jeux", "!invite"]));
    }

    #[test]
    fn the_rail_keeps_top_level_spaces_even_when_spaces_contain_each_other() {
        let mut rooms = organized();
        assert_eq!(top_spaces(&rooms), [0]);
        rooms[1].children.push(RoomId::from("!serveur"));
        assert_eq!(top_spaces(&rooms), [0], "une boucle garde un point d'entrée");
        assert_eq!(shown(&rooms, Some("!serveur")).len(), 3, "et se parcourt une seule fois");
        rooms[0].children = vec![RoomId::from("!serveur")];
        rooms[1].children.clear();
        assert_eq!(top_spaces(&rooms), [0, 1], "un espace qui se contient lui-même reste visible");
    }

    #[test]
    fn unread_rooms_and_badges_follow_the_space() {
        let rooms = organized();
        let ids = |space: Option<&str>| unread_rooms(&rooms, space.map(RoomId::from).as_ref()).iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(ids(None), ["!seul", "!dm"]);
        assert_eq!(ids(Some("!serveur")), ["!a", "!b", "!dm"]);
        assert_eq!(space_badge(&rooms, None), Badge { unread: 12, invites: 0 });
        assert_eq!(space_badge(&rooms, Some(&RoomId::from("!serveur"))), Badge { unread: 11, invites: 1 });
    }

    #[test]
    fn room_names_are_trimmed_and_bounded() {
        assert_eq!(validate_room_name("  mon \n salon "), Ok("mon salon".into()));
        assert!(validate_room_name(" \t ").is_err());
        assert!(validate_room_name(&"é".repeat(255)).is_ok() && validate_room_name(&"é".repeat(256)).is_err());
    }

    #[test]
    fn a_contact_is_a_full_id_or_a_name_on_my_server() {
        let own = "@moi:x.org:8448";
        let id = |raw: &str| validate_contact(raw, own).map(|id| id.to_string());
        assert_eq!(id(" @alice:y.org "), Ok("@alice:y.org".into()));
        assert_eq!(id("alice:y.org"), Ok("@alice:y.org".into()));
        assert_eq!(id("@alice"), Ok("@alice:x.org:8448".into()));
        for refused in ["", "@", "@:y.org", "@alice:", "a b", "@a:y org", "#salon:y.org", "@moi:x.org:8448", "moi"] {
            assert!(id(refused).is_err(), "{refused}");
        }
        assert!(validate_contact("alice", "sans-serveur").is_err());
    }
}
