//! Mon profil, ma présence et mes appareils : validations, cadrage de l'avatar, commandes et résultats échangés avec la couche
//! Matrix.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use crate::{format_size, ImageKind, Presence};

/// Longueurs maximales, en caractères. Bio et statut : celles du client web.
pub const MAX_DISPLAY_NAME_CHARS: usize = 256;
pub const MAX_BIO_CHARS: usize = 280;
pub const MAX_STATUS_CHARS: usize = 200;
pub const MAX_DEVICE_NAME_CHARS: usize = 100;
/// Tailles maximales, celles du client web ; le serveur peut en imposer une plus basse.
pub const MAX_AVATAR_BYTES: u64 = 15 * 1024 * 1024;
pub const MAX_BANNER_BYTES: u64 = 8 * 1024 * 1024;

/// États que Matrix permet de choisir. « Ne pas déranger » n'existe pas dans la spécification.
pub const PRESENCE_CHOICES: [(Presence, &str); 3] =
    [(Presence::Online, "En ligne"), (Presence::Unavailable, "Absent"), (Presence::Offline, "Hors ligne")];

/// Texte libre, éventuellement vide (ce qui l'efface).
pub fn validate_profile_text(input: &str, max_chars: usize) -> Result<String, String> {
    let text = input.trim();
    let length = text.chars().count();
    if length > max_chars {
        return Err(format!("Texte trop long : {length} caractères, {max_chars} au plus."));
    }
    Ok(text.to_owned())
}

/// Nom d'affichage ou nom d'appareil : obligatoire, sur une ligne.
pub fn validate_name(input: &str, max_chars: usize) -> Result<String, String> {
    let name = validate_profile_text(input, max_chars)?;
    if name.is_empty() {
        return Err("Le nom ne peut pas être vide.".to_owned());
    }
    if name.chars().any(char::is_control) {
        return Err("Le nom doit tenir sur une ligne.".to_owned());
    }
    Ok(name)
}

/// Une image de profil est-elle acceptable ? `kind` vient de ses premiers octets, jamais de son extension.
pub fn check_profile_image(kind: Option<ImageKind>, size: u64, max_bytes: u64) -> Result<ImageKind, String> {
    if size > max_bytes {
        return Err(format!("Image trop volumineuse ({}, limite {}).", format_size(size), format_size(max_bytes)));
    }
    match kind {
        Some(kind @ (ImageKind::Png | ImageKind::Jpeg | ImageKind::Webp | ImageKind::Gif)) => Ok(kind),
        Some(ImageKind::Bmp) | None => Err("Format non pris en charge : choisis une image PNG, JPEG, WebP ou GIF.".to_owned()),
    }
}

/// Cadrage carré : centre (0 à 1 dans chaque sens) et agrandissement. Toujours à l'intérieur de l'image.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Crop {
    zoom: f32,
    x: f32,
    y: f32,
}

impl Default for Crop {
    /// Le plus grand carré, centré.
    fn default() -> Self {
        Self { zoom: 1.0, x: 0.5, y: 0.5 }
    }
}

impl Crop {
    pub const MAX_ZOOM: f32 = 5.0;

    /// Carré retenu dans une image de `size` pixels : coin haut-gauche et côté.
    pub fn square(&self, size: (u32, u32)) -> (f32, f32, f32) {
        let (width, height) = (size.0 as f32, size.1 as f32);
        let side = width.min(height) / self.zoom;
        let start = |center: f32, length: f32| (center * length - side / 2.0).clamp(0.0, (length - side).max(0.0));
        (start(self.x, width), start(self.y, height), side)
    }

    /// Déplace l'image sous le cadre de `(dx, dy)`, en fractions du côté du cadre : tirer vers la droite montre la gauche.
    pub fn dragged(self, dx: f32, dy: f32, size: (u32, u32)) -> Self {
        let (x, y, side) = self.square(size);
        self.centered(x - dx * side, y - dy * side, side, size)
    }

    /// Agrandit (`factor` > 1) ou réduit, autour du centre.
    pub fn zoomed(self, factor: f32, size: (u32, u32)) -> Self {
        let zoomed = Self { zoom: (self.zoom * factor).clamp(1.0, Self::MAX_ZOOM), ..self };
        let (x, y, side) = zoomed.square(size);
        zoomed.centered(x, y, side, size)
    }

    fn centered(self, x: f32, y: f32, side: f32, size: (u32, u32)) -> Self {
        let center = |start: f32, length: u32| {
            let length = (length as f32).max(1.0);
            (start.clamp(0.0, (length - side).max(0.0)) + side / 2.0) / length
        };
        Self { x: center(x, size.0), y: center(y, size.1), ..self }
    }
}

/// Mot de passe du compte, demandé pour supprimer un appareil. Masqué dans les journaux, écrasé à la libération.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountPassword(String);

impl AccountPassword {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    /// Texte brut, à passer tel quel au SDK ; ne jamais le journaliser ni l'afficher.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for AccountPassword {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountPassword(<masqué>)")
    }
}

impl Drop for AccountPassword {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

/// Octets d'une image, partagés et jamais affichés dans un journal.
#[derive(Clone, PartialEq, Eq)]
pub struct ImageBytes(pub Arc<Vec<u8>>);

impl fmt::Debug for ImageBytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ImageBytes({} octets)", self.0.len())
    }
}

/// Mon profil, tel que le serveur le connaît.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProfileVm {
    pub display_name: String,
    pub bio: String,
    pub status: String,
    pub presence: Presence,
    pub avatar: Option<ImageBytes>,
    pub banner: Option<ImageBytes>,
}

/// Photo choisie, prête à être cadrée.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarDraft {
    /// Fichier d'origine, d'où l'avatar sera découpé.
    pub original: ImageBytes,
    /// Copie redressée et réduite, pour l'écran.
    pub preview: ImageBytes,
    /// Dimensions de `preview`.
    pub size: (u32, u32),
    /// GIF : envoyé tel quel pour garder l'animation, donc sans recadrage.
    pub animated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceVm {
    pub id: String,
    pub name: String,
    /// Dernière activité et adresse, si le serveur les donne.
    pub last_seen: Option<String>,
    pub current: bool,
}

/// Partie de la fenêtre concernée par une commande : elle seule attend et montre l'erreur.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProfileSection {
    Profile,
    Avatar,
    Banner,
    Name,
    Bio,
    Presence,
    Devices,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ProfileCommand {
    Load,
    /// Lire et contrôler une photo avant son cadrage.
    PrepareAvatar(PathBuf),
    /// `crop` : `None` pour un GIF, envoyé tel quel.
    SetAvatar { original: ImageBytes, crop: Option<Crop> },
    SetBanner(PathBuf),
    RemoveBanner,
    SetName(String),
    SetBio(String),
    SetPresence { presence: Presence, status: String },
    LoadDevices,
    RenameDevice { id: String, name: String },
    /// Un autre appareil que celui-ci. `password` : seulement si le serveur l'a demandé.
    DeleteDevice { id: String, password: Option<AccountPassword> },
}

impl ProfileCommand {
    pub fn section(&self) -> ProfileSection {
        match self {
            Self::Load => ProfileSection::Profile,
            Self::PrepareAvatar(_) | Self::SetAvatar { .. } => ProfileSection::Avatar,
            Self::SetBanner(_) | Self::RemoveBanner => ProfileSection::Banner,
            Self::SetName(_) => ProfileSection::Name,
            Self::SetBio(_) => ProfileSection::Bio,
            Self::SetPresence { .. } => ProfileSection::Presence,
            Self::LoadDevices | Self::RenameDevice { .. } | Self::DeleteDevice { .. } => ProfileSection::Devices,
        }
    }
}

/// Réussite d'une commande.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileUpdate {
    Loaded(ProfileVm),
    AvatarReady(AvatarDraft),
    AvatarSaved(ImageBytes),
    BannerSaved(Option<ImageBytes>),
    /// Nom, bio ou présence enregistrés.
    Saved,
    Devices(Vec<DeviceVm>),
    /// Le serveur veut le mot de passe du compte avant de supprimer cet appareil.
    PasswordRequired(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_trimmed_and_neither_empty_nor_too_long_nor_multiline() {
        assert_eq!(validate_name("  Alice 🌸 ", 256).as_deref(), Ok("Alice 🌸"));
        assert!(validate_name("   ", 256).is_err_and(|m| m.contains("vide")));
        assert!(validate_name("a\nb", 256).is_err_and(|m| m.contains("une ligne")));
        assert!(validate_name(&"é".repeat(256), 256).is_ok(), "caractères, pas octets");
        assert!(validate_name(&"é".repeat(257), 256).is_err_and(|m| m.contains("257")));
    }

    #[test]
    fn free_text_may_be_emptied_and_keeps_its_lines() {
        assert_eq!(validate_profile_text(" \n ", MAX_BIO_CHARS).as_deref(), Ok(""));
        assert_eq!(validate_profile_text("a\nb", MAX_BIO_CHARS).as_deref(), Ok("a\nb"));
        assert!(validate_profile_text(&"x".repeat(281), MAX_BIO_CHARS).is_err());
    }

    #[test]
    fn profile_images_are_checked_by_content_and_size() {
        for kind in [ImageKind::Png, ImageKind::Jpeg, ImageKind::Webp, ImageKind::Gif] {
            assert_eq!(check_profile_image(Some(kind), 10, 10), Ok(kind));
        }
        assert!(check_profile_image(Some(ImageKind::Bmp), 1, 10).is_err_and(|m| m.contains("PNG")));
        assert!(check_profile_image(None, 1, 10).is_err());
        let too_big = check_profile_image(Some(ImageKind::Gif), MAX_AVATAR_BYTES + 1, MAX_AVATAR_BYTES);
        assert!(too_big.is_err_and(|m| m.contains("trop volumineuse") && m.contains("15,0 Mo")));
    }

    #[test]
    fn the_crop_starts_centered_and_never_leaves_the_image() {
        let size = (400, 200);
        let crop = Crop::default();
        assert_eq!(crop.square(size), (100.0, 0.0, 200.0));
        assert_eq!(crop.dragged(10.0, 10.0, size).square(size), (0.0, 0.0, 200.0), "tiré à droite : bord gauche");
        assert_eq!(crop.dragged(-10.0, -10.0, size).square(size), (200.0, 0.0, 200.0));
        let zoomed = crop.zoomed(2.0, size);
        assert_eq!(zoomed.square(size), (150.0, 50.0, 100.0), "agrandi autour du centre");
        // Dans un coin, réduire ramène le cadre dans l'image, et un déplacement ultérieur agit aussitôt.
        let corner = zoomed.dragged(-10.0, -10.0, size).zoomed(0.01, size);
        assert_eq!(corner.square(size), (200.0, 0.0, 200.0));
        assert_eq!(corner.dragged(0.5, 0.0, size).square(size), (100.0, 0.0, 200.0));
        assert_eq!(crop.zoomed(100.0, size).square(size).2, 200.0 / Crop::MAX_ZOOM);
        let (x, y, side) = Crop::default().square((1, 1));
        assert_eq!((x, y, side), (0.0, 0.0, 1.0));
    }

    #[test]
    fn neither_the_password_nor_image_bytes_reach_a_log() {
        let command = ProfileCommand::DeleteDevice { id: "ABC".into(), password: Some(AccountPassword::new("tres-SECRET".into())) };
        assert!(!format!("{command:?}").contains("SECRET"));
        let command = ProfileCommand::SetAvatar { original: ImageBytes(Arc::new(vec![1, 2, 3])), crop: None };
        assert!(format!("{command:?}").contains("3 octets"));
    }
}
