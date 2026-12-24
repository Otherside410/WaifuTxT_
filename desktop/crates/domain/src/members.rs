//! Membres d'un salon : rôles, ordre d'affichage du panneau (`src/components/layout/MemberPanel.tsx`) et carte de profil.

use std::sync::Arc;

use crate::{MediaPayload, Presence, RoomId, UserId};

/// Rôle déduit du niveau de pouvoir, avec les seuils du client web.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MemberRole {
    Admin,
    Moderator,
    Member,
}

impl MemberRole {
    const ALL: [Self; 3] = [Self::Admin, Self::Moderator, Self::Member];

    /// `None` : niveau illimité, celui du créateur dans les salons récents.
    pub fn from_power_level(level: Option<i64>) -> Self {
        match level {
            None | Some(100..) => Self::Admin,
            Some(50..) => Self::Moderator,
            Some(_) => Self::Member,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Admin => "Admin",
            Self::Moderator => "Modérateur",
            Self::Member => "Membre",
        }
    }

    fn section(self) -> &'static str {
        match self {
            Self::Admin => "Admins",
            Self::Moderator => "Modérateurs",
            Self::Member => "Membres",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomMemberVm {
    pub user_id: UserId,
    pub name: String,
    /// `mxc://…` de sa photo dans ce salon.
    pub avatar: Option<String>,
    pub role: MemberRole,
}

/// Nom affiché : l'identifiant s'il n'y en a pas ; suivi de l'identifiant si un autre membre porte le même.
pub fn member_name(display_name: Option<&str>, ambiguous: bool, user_id: &str) -> String {
    match display_name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) if ambiguous => format!("{name} ({user_id})"),
        Some(name) => name.to_owned(),
        None => user_id.to_owned(),
    }
}

/// Ligne du panneau.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberRow {
    Section(String),
    /// Rang dans la liste des membres.
    Member(usize),
}

/// Compte comme connecté, à la façon du web : en ligne ou absent.
fn is_reachable(presence: Presence) -> bool {
    matches!(presence, Presence::Online | Presence::Unavailable)
}

/// Lignes du panneau : une section par rôle non vide ; dans chacune, en ligne, puis absents, puis les autres. À présence égale le web
/// garde l'ordre du serveur, qui n'en garantit aucun : ici, l'ordre alphabétique.
pub fn member_rows(members: &[RoomMemberVm], presence: impl Fn(&UserId) -> Presence) -> Vec<MemberRow> {
    let mut rows = Vec::with_capacity(members.len() + MemberRole::ALL.len());
    for role in MemberRole::ALL {
        let mut section: Vec<(usize, Presence)> = members
            .iter()
            .enumerate()
            .filter(|(_, member)| member.role == role)
            .map(|(index, member)| (index, presence(&member.user_id)))
            .collect();
        if section.is_empty() {
            continue;
        }
        let reachable = section.iter().filter(|(_, presence)| is_reachable(*presence)).count();
        rows.push(MemberRow::Section(if reachable > 0 && reachable < section.len() {
            format!("{} — {reachable} en ligne", role.section())
        } else {
            format!("{} — {}", role.section(), section.len())
        }));
        section.sort_by_cached_key(|(index, presence)| {
            let rank = match presence {
                Presence::Online => 0,
                Presence::Unavailable => 1,
                Presence::Offline | Presence::Unknown => 2,
            };
            (rank, members[*index].name.to_lowercase(), members[*index].user_id.clone())
        });
        rows.extend(section.into_iter().map(|(index, _)| MemberRow::Member(index)));
    }
    rows
}

/// Texte à insérer au curseur pour mentionner `user_id` ; `before` est ce qui le précède. Séparé du mot voisin.
pub fn mention_text(before: &str, user_id: &UserId) -> String {
    let space = if before.is_empty() || before.ends_with(char::is_whitespace) { "" } else { " " };
    format!("{space}{user_id} ")
}

/// Avancement du chargement de la liste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembersStatus {
    /// Seuls les membres déjà connus ici ; le serveur est interrogé pour les autres.
    Loading,
    Complete,
    /// Le serveur n'a pas répondu : la liste peut manquer de membres.
    Partial(String),
}

/// Ce que publie le suivi des membres du salon affiché.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MembersUpdate {
    List {
        room: RoomId,
        members: Vec<RoomMemberVm>,
        /// Dernières présences enregistrées ; une présence reçue en direct prime.
        presences: Vec<(UserId, Presence)>,
        status: MembersStatus,
    },
    /// Photo demandée, sous sa clé [`crate::avatar_key`].
    Avatar { room: RoomId, key: String, payload: MediaPayload },
}

/// Partie de la carte de profil demandée au serveur à l'ouverture ; vide pour qui n'a rien renseigné.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberCardVm {
    pub status: Option<String>,
    pub bio: Option<String>,
    pub banner: Option<Arc<Vec<u8>>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(id: &str, name: &str, role: MemberRole) -> RoomMemberVm {
        RoomMemberVm { user_id: UserId::from(id), name: name.into(), avatar: None, role }
    }

    #[test]
    fn roles_follow_the_thresholds_of_the_web_client() {
        let role = MemberRole::from_power_level;
        assert_eq!([role(Some(100)), role(Some(250)), role(None)], [MemberRole::Admin; 3]);
        assert_eq!([role(Some(50)), role(Some(99))], [MemberRole::Moderator; 2]);
        assert_eq!([role(Some(49)), role(Some(0)), role(Some(-10))], [MemberRole::Member; 3]);
    }

    #[test]
    fn a_member_without_a_name_shows_the_identifier_and_twins_are_told_apart() {
        assert_eq!(member_name(Some(" Bob "), false, "@bob:x"), "Bob");
        assert_eq!(member_name(Some("  "), false, "@bob:x"), "@bob:x");
        assert_eq!(member_name(None, true, "@bob:x"), "@bob:x");
        assert_eq!(member_name(Some("Bob"), true, "@bob:x"), "Bob (@bob:x)");
    }

    #[test]
    fn rows_are_grouped_by_role_then_presence_then_name() {
        let members = [
            member("@z:x", "Zoé", MemberRole::Member),
            member("@b:x", "bob", MemberRole::Member),
            member("@a:x", "Alice", MemberRole::Admin),
            member("@c:x", "Carol", MemberRole::Member),
            member("@d:x", "Dan", MemberRole::Member),
        ];
        let presence = |id: &UserId| match id.as_str() {
            "@z:x" => Presence::Online,
            "@d:x" => Presence::Unavailable,
            "@b:x" => Presence::Offline,
            _ => Presence::Unknown,
        };
        let title = |text: &str| MemberRow::Section(text.to_owned());
        assert_eq!(
            member_rows(&members, presence),
            [
                title("Admins — 1"),
                MemberRow::Member(2),
                title("Membres — 2 en ligne"),
                MemberRow::Member(0),
                MemberRow::Member(4),
                MemberRow::Member(1),
                MemberRow::Member(3),
            ],
            "pas de section « Modérateurs » vide"
        );
        let all_online = member_rows(&members[..2], |_| Presence::Online);
        assert_eq!(all_online[0], title("Membres — 2"), "tous en ligne : le total suffit");
        assert!(member_rows(&[], |_| Presence::Online).is_empty());
    }

    #[test]
    fn a_mention_is_separated_from_its_neighbours() {
        let bob = UserId::from("@bob:x");
        assert_eq!(mention_text("", &bob), "@bob:x ");
        assert_eq!(mention_text("salut ", &bob), "@bob:x ");
        assert_eq!(mention_text("salut", &bob), " @bob:x ");
    }
}
