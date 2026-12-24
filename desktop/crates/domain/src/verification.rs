//! Vérification d'un appareil ou d'une personne par comparaison d'émojis (SAS), vue par l'UI.

use crate::UserId;

/// L'autre partie d'une vérification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationPeer {
    pub user_id: String,
    /// Appareil, tel qu'annoncé par son propriétaire (« Element (ABCDEF) ») ; inconnu tant que personne n'a répondu.
    pub device: Option<String>,
    /// Est-ce un autre appareil de mon compte ?
    pub own: bool,
}

impl VerificationPeer {
    pub fn label(&self) -> String {
        match (&self.device, self.own) {
            (Some(device), true) => format!("ton appareil {device}"),
            (None, true) => "tes autres appareils".to_owned(),
            (Some(device), false) => format!("{} (appareil {device})", self.user_id),
            (None, false) => self.user_id.clone(),
        }
    }
}

/// Émoji à comparer, avec son nom français.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SasEmoji {
    pub symbol: String,
    pub name: String,
}

impl SasEmoji {
    /// `description` : nom anglais de la spécification, gardé tel quel s'il est inconnu.
    pub fn new(symbol: &str, description: &str) -> Self {
        let name = EMOJI_NAMES.iter().find(|(english, _)| *english == description).map_or(description, |(_, french)| french);
        Self { symbol: symbol.to_owned(), name: name.to_owned() }
    }
}

/// Noms français des 64 émojis de la spécification Matrix (`sas-emoji.json`), dans leur ordre.
const EMOJI_NAMES: [(&str, &str); 64] = [
    ("Dog", "Chien"), ("Cat", "Chat"), ("Lion", "Lion"), ("Horse", "Cheval"), ("Unicorn", "Licorne"), ("Pig", "Cochon"),
    ("Elephant", "Éléphant"), ("Rabbit", "Lapin"), ("Panda", "Panda"), ("Rooster", "Coq"), ("Penguin", "Manchot"),
    ("Turtle", "Tortue"), ("Fish", "Poisson"), ("Octopus", "Poulpe"), ("Butterfly", "Papillon"), ("Flower", "Fleur"),
    ("Tree", "Arbre"), ("Cactus", "Cactus"), ("Mushroom", "Champignon"), ("Globe", "Globe"), ("Moon", "Lune"), ("Cloud", "Nuage"),
    ("Fire", "Feu"), ("Banana", "Banane"), ("Apple", "Pomme"), ("Strawberry", "Fraise"), ("Corn", "Maïs"), ("Pizza", "Pizza"),
    ("Cake", "Gâteau"), ("Heart", "Cœur"), ("Smiley", "Sourire"), ("Robot", "Robot"), ("Hat", "Chapeau"), ("Glasses", "Lunettes"),
    ("Spanner", "Clé à molette"), ("Santa", "Père Noël"), ("Thumbs Up", "Pouce levé"), ("Umbrella", "Parapluie"),
    ("Hourglass", "Sablier"), ("Clock", "Réveil"), ("Gift", "Cadeau"), ("Light Bulb", "Ampoule"), ("Book", "Livre"),
    ("Pencil", "Crayon"), ("Paperclip", "Trombone"), ("Scissors", "Ciseaux"), ("Lock", "Cadenas"), ("Key", "Clé"),
    ("Hammer", "Marteau"), ("Telephone", "Téléphone"), ("Flag", "Drapeau"), ("Train", "Train"), ("Bicycle", "Vélo"),
    ("Aeroplane", "Avion"), ("Rocket", "Fusée"), ("Trophy", "Trophée"), ("Ball", "Ballon"), ("Guitar", "Guitare"),
    ("Trumpet", "Trompette"), ("Bell", "Cloche"), ("Anchor", "Ancre"), ("Headphones", "Casque audio"), ("Folder", "Dossier"),
    ("Pin", "Punaise"),
];

/// Étape d'une vérification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationStage {
    /// Demande reçue : à moi d'accepter ou de refuser.
    Requested,
    /// En attente de l'autre partie (réponse, puis échange des clés).
    Waiting,
    /// Comparer ces émojis (ou, à défaut, ces trois nombres) avec ceux de l'autre écran.
    Compare { emojis: Vec<SasEmoji>, decimals: (u16, u16, u16) },
    /// J'ai confirmé ; l'autre partie pas encore.
    Confirmed,
    Done,
    /// Annulée ou échouée, avec la raison affichable.
    Cancelled(String),
}

impl VerificationStage {
    pub fn is_over(&self) -> bool {
        matches!(self, Self::Done | Self::Cancelled(_))
    }
}

/// Vérification en cours, identifiée par `flow`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationVm {
    pub flow: String,
    pub peer: VerificationPeer,
    pub stage: VerificationStage,
}

/// Ce que publie la tâche de vérification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationUpdate {
    /// Cet appareil est-il vérifié (signé par mon identité) ? `None` : pas encore connu.
    Session(Option<bool>),
    Progress(VerificationVm),
    /// La demande n'a pas pu partir.
    Failed(String),
}

/// Ce que l'UI demande à la tâche de vérification. Une réponse porte l'identifiant de la vérification affichée : elle ne peut
/// pas en valider une autre arrivée entre-temps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerificationCommand {
    /// Demander à mes autres appareils de vérifier celui-ci.
    StartOwn,
    /// Demander une vérification à cette personne.
    StartUser(UserId),
    Accept(String),
    /// Refuser, ou abandonner en cours de route.
    Cancel(String),
    /// Les émojis sont identiques.
    Confirm(String),
    /// Ils sont différents : la vérification est annulée des deux côtés.
    Mismatch(String),
}

/// Identifiant complet d'une personne à vérifier.
pub fn validate_user_id(raw: &str) -> Result<UserId, String> {
    let typed = raw.trim();
    let valid = typed.strip_prefix('@').and_then(|rest| rest.split_once(':')).is_some_and(|(local, server)| {
        !local.is_empty() && !server.is_empty() && !typed.contains(|c: char| c.is_whitespace() || c.is_control())
    });
    if valid { Ok(UserId::from(typed)) } else { Err("Identifiant invalide : attendu @nom:serveur.".to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_emoji_has_a_distinct_french_name() {
        let names: std::collections::BTreeSet<_> = EMOJI_NAMES.iter().map(|(_, french)| french).collect();
        assert_eq!(names.len(), 64, "deux émojis de même nom se confondraient à la lecture");
        assert_eq!(SasEmoji::new("🐧", "Penguin").name, "Manchot");
        assert_eq!(SasEmoji::new("?", "Inconnu").name, "Inconnu");
    }

    #[test]
    fn the_peer_is_named_without_ambiguity() {
        let peer = |device: Option<&str>, own| VerificationPeer { user_id: "@bob:x".into(), device: device.map(str::to_owned), own }.label();
        assert_eq!(peer(Some("Element (ABC)"), true), "ton appareil Element (ABC)");
        assert_eq!(peer(None, true), "tes autres appareils");
        assert_eq!(peer(Some("ABC"), false), "@bob:x (appareil ABC)");
        assert_eq!(peer(None, false), "@bob:x");
    }

    #[test]
    fn only_done_and_cancelled_are_final() {
        assert!(VerificationStage::Done.is_over() && VerificationStage::Cancelled("x".into()).is_over());
        assert!(!VerificationStage::Confirmed.is_over() && !VerificationStage::Requested.is_over());
    }

    #[test]
    fn a_person_is_designated_by_a_full_id() {
        assert_eq!(validate_user_id(" @bob:x.org "), Ok(UserId::from("@bob:x.org")));
        for refused in ["", "bob", "@bob", "bob:x.org", "@:x.org", "@bob:", "@bob :x.org"] {
            assert!(validate_user_id(refused).is_err(), "{refused:?}");
        }
    }
}
