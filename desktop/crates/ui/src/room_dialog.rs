//! État pur des fenêtres de gestion des salons (testable sans fenêtre) : créer, renommer, quitter, écrire à quelqu'un.

use domain::{validate_contact, validate_room_name, RoomCommand, RoomId};

use crate::modal::ModalState;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DialogKind {
    CreateSpace,
    /// Créer un salon dans l'espace `space`, de nom `space_name`.
    CreateRoom { space: RoomId, space_name: String },
    Rename { room: RoomId, name: String },
    Leave { room: RoomId, name: String },
    Direct,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomDialog {
    pub kind: DialogKind,
    /// Choix « public » d'une création ; privé par défaut.
    pub public: bool,
    /// Ouvert, occupé ou en erreur : même cycle de vie que la clé de récupération.
    pub state: ModalState,
}

impl RoomDialog {
    pub fn new(kind: DialogKind) -> Self {
        let mut state = ModalState::default();
        state.open();
        Self { kind, public: false, state }
    }

    pub fn title(&self) -> &'static str {
        match self.kind {
            DialogKind::CreateSpace => "Créer un espace",
            DialogKind::CreateRoom { .. } => "Créer un salon",
            DialogKind::Rename { .. } => "Renommer",
            DialogKind::Leave { .. } => "Quitter",
            DialogKind::Direct => "Nouveau message",
        }
    }

    pub fn message(&self) -> String {
        match &self.kind {
            DialogKind::CreateSpace => "Un espace regroupe des salons et des personnes.".to_owned(),
            DialogKind::CreateRoom { space_name, .. } => format!("Le salon sera ajouté à « {space_name} »."),
            DialogKind::Rename { name, .. } => format!("Nouveau nom de « {name} », visible par tous ses membres."),
            DialogKind::Leave { name, .. } => {
                format!("Quitter « {name} » ? S'il est privé, il faudra une nouvelle invitation pour y revenir.")
            }
            DialogKind::Direct => "Identifiant de la personne. Votre conversation existante s'ouvre s'il y en a une.".to_owned(),
        }
    }

    pub fn placeholder(&self) -> &'static str {
        match self.kind {
            DialogKind::CreateSpace => "Mon espace",
            DialogKind::Direct => "@nom:serveur",
            _ => "Nom du salon",
        }
    }

    pub fn confirm_label(&self) -> &'static str {
        match self.kind {
            DialogKind::CreateSpace | DialogKind::CreateRoom { .. } => "Créer",
            DialogKind::Rename { .. } => "Renommer",
            DialogKind::Leave { .. } => "Quitter",
            DialogKind::Direct => "Ouvrir",
        }
    }

    /// Un champ de texte est-il attendu ?
    pub fn has_input(&self) -> bool {
        !matches!(self.kind, DialogKind::Leave { .. })
    }

    /// Faut-il choisir entre privé et public ?
    pub fn has_visibility(&self) -> bool {
        matches!(self.kind, DialogKind::CreateSpace | DialogKind::CreateRoom { .. })
    }

    /// Commande à envoyer pour la saisie `typed`, ou le message qui explique ce qui manque. `own` : mon identifiant.
    pub fn command(&self, typed: &str, own: &str) -> Result<RoomCommand, String> {
        Ok(match &self.kind {
            DialogKind::CreateSpace => RoomCommand::CreateSpace { name: validate_room_name(typed)?, public: self.public },
            DialogKind::CreateRoom { space, .. } => {
                RoomCommand::CreateRoom { name: validate_room_name(typed)?, public: self.public, space: space.clone() }
            }
            DialogKind::Rename { room, name } => {
                let new_name = validate_room_name(typed)?;
                if new_name == *name {
                    return Err("C'est déjà son nom.".to_owned());
                }
                RoomCommand::Rename { room: room.clone(), name: new_name }
            }
            DialogKind::Leave { room, .. } => RoomCommand::Leave(room.clone()),
            DialogKind::Direct => RoomCommand::OpenDirect(validate_contact(typed, own)?),
        })
    }
}

/// Cette commande vient-elle d'une de ces fenêtres ? Les autres (invitations, lecture) partent d'un simple bouton.
pub fn comes_from_a_dialog(command: &RoomCommand) -> bool {
    !matches!(command, RoomCommand::AcceptInvite(_) | RoomCommand::DeclineInvite(_) | RoomCommand::MarkRead(_))
}

#[cfg(test)]
mod tests {
    use domain::UserId;

    use super::*;

    #[test]
    fn each_dialog_builds_its_own_command() {
        let room = RoomId::from("!r:x");
        let command = |kind: DialogKind, typed: &str| RoomDialog::new(kind).command(typed, "@moi:x");
        assert_eq!(command(DialogKind::CreateSpace, " Club "), Ok(RoomCommand::CreateSpace { name: "Club".into(), public: false }));
        assert_eq!(
            command(DialogKind::CreateRoom { space: room.clone(), space_name: "Club".into() }, "a"),
            Ok(RoomCommand::CreateRoom { name: "a".into(), public: false, space: room.clone() })
        );
        let rename = DialogKind::Rename { room: room.clone(), name: "a".into() };
        assert_eq!(command(rename.clone(), "b"), Ok(RoomCommand::Rename { room: room.clone(), name: "b".into() }));
        assert!(command(rename, " a ").is_err(), "même nom : rien à envoyer");
        assert_eq!(command(DialogKind::Leave { room: room.clone(), name: "a".into() }, ""), Ok(RoomCommand::Leave(room)));
        assert_eq!(command(DialogKind::Direct, "bob"), Ok(RoomCommand::OpenDirect(UserId::from("@bob:x"))));
        assert!(command(DialogKind::Direct, "@moi:x").is_err());
        assert!(command(DialogKind::CreateSpace, "  ").is_err());
    }

    #[test]
    fn a_creation_is_private_unless_public_is_chosen() {
        let mut dialog = RoomDialog::new(DialogKind::CreateSpace);
        assert!(!dialog.public && dialog.has_visibility());
        dialog.public = true;
        assert_eq!(dialog.command("a", "@moi:x"), Ok(RoomCommand::CreateSpace { name: "a".into(), public: true }));
    }

    #[test]
    fn leaving_asks_for_a_confirmation_that_names_the_room() {
        let dialog = RoomDialog::new(DialogKind::Leave { room: RoomId::from("!r:x"), name: "général".into() });
        assert!(!dialog.has_input() && !dialog.has_visibility());
        assert!(dialog.message().starts_with("Quitter « général » ?"));
    }
}
