//! Mon profil, ma présence et mes appareils : exécution des commandes de la fenêtre « Profil ».
//!
//! Bannière, bio et statut sont des champs de profil personnalisés (Matrix 1.16, MSC4133) portant les mêmes noms et la même forme
//! que ceux du client web, qui peut donc les lire et les modifier.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use domain::{
    avatar_key, check_profile_image, sniff_image_format, AccountPassword, AvatarDraft, Crop, DeviceVm, ImageBytes, ImageKind,
    Presence, ProfileCommand, ProfileUpdate, ProfileVm, MAX_AVATAR_BYTES, MAX_BANNER_BYTES,
};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use matrix_sdk::media::MediaFormat;
use matrix_sdk::ruma::api::client::uiaa::{AuthData, AuthType, MatrixUserIdentifier, Password, UserIdentifier};
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::room::MediaSource;
use matrix_sdk::ruma::presence::PresenceState;
use matrix_sdk::ruma::profile::{ProfileFieldName, ProfileFieldValue};
use matrix_sdk::ruma::{OwnedDeviceId, OwnedMxcUri};
use matrix_sdk::{Client, Error, HttpError};
use serde_json::{json, Value};

use crate::media::{download, MediaCache, Variant};

const BANNER_FIELD: &str = "io.waifu.banner";
const STATUS_FIELD: &str = "io.waifu.status_msg";
const BIO_FIELD: &str = "io.waifu.bio";
/// Valeur personnalisée du store : présence et statut choisis, à rétablir au prochain démarrage.
const PRESENCE_KEY: &[u8] = b"waifu.own_presence";
/// Côté de l'avatar envoyé, en pixels (comme le web), et côté maximal de son aperçu.
const AVATAR_SIDE: u32 = 512;
const PREVIEW_SIDE: u32 = 1024;
/// Bornes du décodage : un petit fichier peut annoncer une image démesurée.
const MAX_DECODED_SIDE: u32 = 12_000;
const MAX_DECODED_BYTES: u64 = 256 * 1024 * 1024;

const UNREADABLE: &str = "Image illisible ou trop grande.";
const NO_CUSTOM_FIELDS: &str = "Ce serveur ne prend pas en charge la bannière, la bio et le statut dans le profil.";

type Outcome<T> = Result<T, String>;

/// Exécute `command` ; l'erreur est un message affichable.
pub async fn run_profile(client: &Client, cache: &MediaCache, command: ProfileCommand) -> Outcome<ProfileUpdate> {
    match command {
        ProfileCommand::Load => load(client, cache).await.map(ProfileUpdate::Loaded),
        ProfileCommand::PrepareAvatar(path) => prepare_avatar(client, &path).await.map(ProfileUpdate::AvatarReady),
        ProfileCommand::SetAvatar { original, crop } => set_avatar(client, original, crop).await.map(ProfileUpdate::AvatarSaved),
        ProfileCommand::SetBanner(path) => {
            let (bytes, kind) = read_image(client, &path, MAX_BANNER_BYTES).await?;
            let uri = upload(client, kind, &bytes).await?;
            set_field(client, BANNER_FIELD, json!({ "url": uri })).await?;
            Ok(ProfileUpdate::BannerSaved(Some(bytes)))
        }
        ProfileCommand::RemoveBanner => {
            // Adresse vide plutôt que champ supprimé : c'est ce que fait le client web.
            set_field(client, BANNER_FIELD, json!({ "url": "" })).await?;
            Ok(ProfileUpdate::BannerSaved(None))
        }
        ProfileCommand::SetName(name) => {
            client.account().set_display_name(Some(&name)).await.map_err(|err| explain(&err))?;
            Ok(ProfileUpdate::Saved)
        }
        ProfileCommand::SetBio(text) => {
            set_field(client, BIO_FIELD, json!({ "text": text })).await?;
            Ok(ProfileUpdate::Saved)
        }
        ProfileCommand::SetPresence { presence, status } => {
            set_presence(client, presence, status).await?;
            Ok(ProfileUpdate::Saved)
        }
        ProfileCommand::LoadDevices => devices(client).await.map(ProfileUpdate::Devices),
        ProfileCommand::RenameDevice { id, name } => {
            let id = OwnedDeviceId::from(id);
            client.rename_device(&id, &name).await.map_err(|err| explain(&err.into()))?;
            devices(client).await.map(ProfileUpdate::Devices)
        }
        ProfileCommand::DeleteDevice { id, password } => delete_device(client, id, password).await,
    }
}

/// Message d'une requête refusée ; rien ne vient du texte du serveur.
fn explain(err: &Error) -> String {
    match err.client_api_error_kind() {
        Some(ErrorKind::Forbidden) => "Le serveur n'autorise pas cette modification.",
        Some(ErrorKind::UnknownToken(_)) => "Session expirée : reconnecte-toi.",
        Some(ErrorKind::LimitExceeded(_)) => "Trop de tentatives : réessaie dans un moment.",
        Some(ErrorKind::TooLarge) => "Le serveur refuse ce fichier : trop volumineux.",
        Some(ErrorKind::NotFound) => "Introuvable sur le serveur.",
        Some(ErrorKind::Unrecognized) => "Ce serveur ne sait pas faire cela.",
        Some(_) => "Le serveur a refusé la demande.",
        None => match err {
            Error::Http(err) if matches!(**err, HttpError::Reqwest(_)) => "Serveur injoignable : vérifie ta connexion.",
            _ => "Réponse inattendue du serveur.",
        },
    }
    .to_owned()
}

// ───────────────────────────── profil ─────────────────────────────

async fn load(client: &Client, cache: &MediaCache) -> Outcome<ProfileVm> {
    let profile = client.account().fetch_user_profile().await.map_err(|err| explain(&err))?;
    let text = |field: &str| profile.get(field).and_then(Value::as_str).unwrap_or_default().to_owned();
    let field = |name: &'static str, key: &'static str| {
        let known = profile.get(name).cloned();
        async move {
            let value = match known {
                Some(value) => Some(value),
                None => fetch_field(client, name).await,
            };
            value.as_ref().and_then(|value| value.get(key)).and_then(Value::as_str).unwrap_or_default().trim().to_owned()
        }
    };
    let (banner, bio, status) = tokio::join!(field(BANNER_FIELD, "url"), field(BIO_FIELD, "text"), field(STATUS_FIELD, "text"));
    let (avatar, banner) = tokio::join!(image_of(client, cache, text("avatar_url")), image_of(client, cache, banner));
    let chosen = stored_presence(client).await;
    let status = if status.is_empty() { chosen.as_ref().map(|(_, status)| status.clone()).unwrap_or_default() } else { status };
    Ok(ProfileVm {
        display_name: text("displayname"),
        bio,
        status,
        presence: chosen.map_or(Presence::Online, |(presence, _)| presence),
        avatar,
        banner,
    })
}

/// Champ absent de la réponse globale : certains serveurs ne le donnent que demandé à part. Toute erreur vaut « non renseigné ».
async fn fetch_field(client: &Client, name: &str) -> Option<Value> {
    let user = client.user_id()?.to_owned();
    let value = client.account().fetch_profile_field_of(user, ProfileFieldName::from(name)).await.ok()??;
    Some(value.value().into_owned())
}

/// Octets d'une image `mxc://` ; absente, trop grosse ou en échec : `None`, le reste du profil s'affiche.
async fn image_of(client: &Client, cache: &MediaCache, uri: String) -> Option<ImageBytes> {
    let uri = OwnedMxcUri::from(uri);
    if !uri.is_valid() {
        return None;
    }
    let key = avatar_key(uri.as_str());
    let bytes = download(client, cache, &key, Variant::Full, MediaSource::Plain(uri), MediaFormat::File).await.ok()?;
    Some(ImageBytes(bytes))
}

async fn set_field(client: &Client, name: &str, value: Value) -> Outcome<()> {
    let value = ProfileFieldValue::new(name, value).map_err(|_| NO_CUSTOM_FIELDS.to_owned())?;
    client.account().set_profile_field(value).await.map_err(|err| match err.client_api_error_kind() {
        Some(ErrorKind::Unrecognized | ErrorKind::NotFound) => NO_CUSTOM_FIELDS.to_owned(),
        _ => explain(&err),
    })
}

// ───────────────────────────── images ─────────────────────────────

/// Lit le fichier après contrôle de sa taille (limite du client, puis du serveur) et de son vrai format.
async fn read_image(client: &Client, path: &Path, max_bytes: u64) -> Outcome<(ImageBytes, ImageKind)> {
    let unreadable = |_| "Fichier illisible.".to_owned();
    let metadata = tokio::fs::metadata(path).await.map_err(unreadable)?;
    if !metadata.is_file() {
        return Err("Fichier illisible.".to_owned());
    }
    // Limite du serveur inconnue : il refusera lui-même un fichier trop gros.
    let server_limit = client.load_or_fetch_max_upload_size().await.map_or(u64::MAX, u64::from);
    let max_bytes = max_bytes.min(server_limit);
    check_profile_image(Some(ImageKind::Png), metadata.len(), max_bytes)?;
    let bytes = tokio::fs::read(path).await.map_err(unreadable)?;
    let kind = check_profile_image(sniff_image_format(&bytes), bytes.len() as u64, max_bytes)?;
    Ok((ImageBytes(Arc::new(bytes)), kind))
}

async fn prepare_avatar(client: &Client, path: &Path) -> Outcome<AvatarDraft> {
    let (original, kind) = read_image(client, path, MAX_AVATAR_BYTES).await?;
    if kind == ImageKind::Gif {
        let size = imagesize::blob_size(&original.0).map_err(|_| UNREADABLE.to_owned())?;
        let side = |length: usize| u32::try_from(length).ok().filter(|side| (1..=MAX_DECODED_SIDE).contains(side));
        let size = side(size.width).zip(side(size.height)).ok_or(UNREADABLE)?;
        return Ok(AvatarDraft { preview: original.clone(), original, size, animated: true });
    }
    let source = Arc::clone(&original.0);
    let (preview, size) = decoding(move || {
        let image = decode(&source)?;
        let preview = if image.width().max(image.height()) > PREVIEW_SIDE { image.thumbnail(PREVIEW_SIDE, PREVIEW_SIDE) } else { image };
        Some((png(&preview)?, (preview.width(), preview.height())))
    })
    .await?;
    Ok(AvatarDraft { original, preview, size, animated: false })
}

async fn set_avatar(client: &Client, original: ImageBytes, crop: Option<Crop>) -> Outcome<ImageBytes> {
    let (kind, bytes) = match crop {
        // Rien n'est envoyé qui n'ait été reconnu comme une image.
        None => (check_profile_image(sniff_image_format(&original.0), original.0.len() as u64, MAX_AVATAR_BYTES)?, original),
        Some(crop) => {
            let bytes = decoding(move || {
                let image = decode(&original.0)?;
                png(&cropped(&image, crop))
            })
            .await?;
            (ImageKind::Png, bytes)
        }
    };
    let uri = upload(client, kind, &bytes).await?;
    client.account().set_avatar_url(Some(&uri)).await.map_err(|err| explain(&err))?;
    Ok(bytes)
}

/// Décodage hors des fils de Tokio : il peut prendre une seconde sur une grande photo.
async fn decoding<T: Send + 'static>(work: impl FnOnce() -> Option<T> + Send + 'static) -> Outcome<T> {
    tokio::task::spawn_blocking(work).await.ok().flatten().ok_or_else(|| UNREADABLE.to_owned())
}

/// Image décodée et redressée selon son orientation EXIF, comme dans un navigateur.
fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DECODED_SIDE);
    limits.max_image_height = Some(MAX_DECODED_SIDE);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let orientation = decoder.orientation().ok()?;
    let mut image = DynamicImage::from_decoder(decoder).ok()?;
    image.apply_orientation(orientation);
    Some(image)
}

/// Carré de `crop`, réduit à [`AVATAR_SIDE`] s'il est plus grand.
fn cropped(image: &DynamicImage, crop: Crop) -> DynamicImage {
    let (x, y, side) = crop.square((image.width(), image.height()));
    let side = (side.round() as u32).max(1);
    let square = image.crop_imm(x.round() as u32, y.round() as u32, side, side);
    if side > AVATAR_SIDE {
        square.resize_exact(AVATAR_SIDE, AVATAR_SIDE, image::imageops::FilterType::Lanczos3)
    } else {
        square
    }
}

/// PNG sans les métadonnées de l'original (lieu, appareil photo).
fn png(image: &DynamicImage) -> Option<ImageBytes> {
    let mut bytes = Cursor::new(Vec::new());
    image.to_rgba8().write_to(&mut bytes, ImageFormat::Png).ok()?;
    Some(ImageBytes(Arc::new(bytes.into_inner())))
}

async fn upload(client: &Client, kind: ImageKind, bytes: &ImageBytes) -> Outcome<OwnedMxcUri> {
    let mime = match kind {
        ImageKind::Jpeg => mime::IMAGE_JPEG,
        ImageKind::Gif => mime::IMAGE_GIF,
        ImageKind::Webp => "image/webp".parse().unwrap_or(mime::APPLICATION_OCTET_STREAM),
        ImageKind::Bmp => mime::IMAGE_BMP,
        ImageKind::Png => mime::IMAGE_PNG,
    };
    let response = client.media().upload(&mime, bytes.0.as_ref().clone(), None).await.map_err(|err| explain(&err))?;
    Ok(response.content_uri)
}

// ───────────────────────────── présence ─────────────────────────────

fn presence_state(presence: Presence) -> PresenceState {
    match presence {
        Presence::Unavailable => PresenceState::Unavailable,
        Presence::Offline => PresenceState::Offline,
        Presence::Online | Presence::Unknown => PresenceState::Online,
    }
}

/// La présence vaut aussi pour les synchronisations suivantes, qui sinon remettraient « en ligne ».
async fn set_presence(client: &Client, presence: Presence, status: String) -> Outcome<()> {
    let state = presence_state(presence);
    client.set_presence(state.clone(), Some(status.clone()), true).await.map_err(|err| explain(&err))?;
    // Champ de profil : lu par le web quand je suis hors ligne. Facultatif, tous les serveurs ne l'acceptent pas.
    let _ = set_field(client, STATUS_FIELD, json!({ "text": status })).await;
    let choice = json!({ "presence": state.as_str(), "status": status }).to_string();
    let _ = client.state_store().set_custom_value(PRESENCE_KEY, choice.into_bytes()).await;
    Ok(())
}

async fn stored_presence(client: &Client) -> Option<(Presence, String)> {
    let bytes = client.state_store().get_custom_value(PRESENCE_KEY).await.ok()??;
    let choice: Value = serde_json::from_slice(&bytes).ok()?;
    let status = choice.get("status").and_then(Value::as_str).unwrap_or_default().to_owned();
    Some((Presence::from_matrix(choice.get("presence")?.as_str()?), status))
}

/// À appeler avant la première synchronisation : elle annoncera la présence choisie la dernière fois.
pub(crate) async fn restore_presence(client: &Client) {
    if let Some((presence, _)) = stored_presence(client).await {
        let _ = client.set_presence(presence_state(presence), None, false).await;
    }
}

/// À appeler une fois en ligne : le statut n'est pas porté par la synchronisation. Sans choix enregistré, rien n'est envoyé.
pub(crate) async fn announce_status(client: &Client) {
    if let Some((presence, status)) = stored_presence(client).await {
        let _ = client.set_presence(presence_state(presence), Some(status), true).await;
    }
}

// ───────────────────────────── appareils ─────────────────────────────

/// Appareils du compte : celui-ci d'abord, puis les plus récemment actifs.
async fn devices(client: &Client) -> Outcome<Vec<DeviceVm>> {
    let response = client.devices().await.map_err(|err| explain(&err.into()))?;
    let mut devices = response.devices;
    let current = |id: &OwnedDeviceId| client.device_id() == Some(&**id);
    devices.sort_by_key(|device| (!current(&device.device_id), std::cmp::Reverse(device.last_seen_ts)));
    Ok(devices
        .into_iter()
        .map(|device| {
            let date = device.last_seen_ts.and_then(|ts| chrono::DateTime::from_timestamp_millis(i64::from(ts.0)));
            let date = date.map(|date| date.with_timezone(&chrono::Local).format("%d/%m/%Y à %H:%M").to_string());
            let seen: Vec<String> = date.into_iter().chain(device.last_seen_ip).collect();
            DeviceVm {
                current: current(&device.device_id),
                name: device.display_name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| device.device_id.to_string()),
                id: device.device_id.to_string(),
                last_seen: (!seen.is_empty()).then(|| seen.join(" · ")),
            }
        })
        .collect())
}

/// Supprime un autre appareil. Le serveur exige en général le mot de passe : première demande sans, puis avec s'il le réclame.
async fn delete_device(client: &Client, id: String, password: Option<AccountPassword>) -> Outcome<ProfileUpdate> {
    let device = OwnedDeviceId::from(id.as_str());
    if client.device_id() == Some(&*device) {
        return Err("C'est cet appareil : utilise la déconnexion.".to_owned());
    }
    let targets = [device];
    let Err(refusal) = client.delete_devices(&targets, None).await else {
        return devices(client).await.map(ProfileUpdate::Devices);
    };
    let Some(info) = refusal.as_uiaa_response() else {
        return Err(explain(&refusal.into()));
    };
    if !info.flows.iter().any(|flow| flow.stages == [AuthType::Password]) {
        return Err("Ce serveur demande une validation que WaifuChat ne propose pas : supprime l'appareil depuis la page de ton compte, dans un navigateur.".to_owned());
    }
    let Some(password) = password else {
        return Ok(ProfileUpdate::PasswordRequired(id));
    };
    let user = client.user_id().ok_or("Session expirée : reconnecte-toi.")?;
    let identifier = UserIdentifier::Matrix(MatrixUserIdentifier::new(user.to_string()));
    let mut auth = Password::new(identifier, password.expose().to_owned());
    auth.session = info.session.clone();
    match client.delete_devices(&targets, Some(AuthData::Password(auth))).await {
        Ok(_) => devices(client).await.map(ProfileUpdate::Devices),
        // Nouvelle demande d'authentification : le mot de passe n'a pas été accepté.
        Err(err) if err.as_uiaa_response().is_some() => Err("Mot de passe incorrect.".to_owned()),
        Err(err) => match err.client_api_error_kind() {
            Some(ErrorKind::Forbidden) => Err("Mot de passe incorrect.".to_owned()),
            _ => Err(explain(&err.into())),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use super::*;
    use crate::client::resume;
    use crate::test_support::{fake_server, seed_store, temp_dir, Request, Requests};

    async fn client(name: &str, answer: impl Fn(&Request) -> (u16, Value) + Send + Sync + 'static) -> (Client, Requests, PathBuf) {
        let (url, requests) = fake_server(answer);
        let dir = temp_dir(name);
        seed_store(&dir, &url).await;
        let (client, _) = resume(&dir).await.expect("reprise").expect("session");
        (client, requests, dir)
    }

    async fn run(client: &Client, command: ProfileCommand) -> Outcome<ProfileUpdate> {
        run_profile(client, &MediaCache::new(), command).await
    }

    /// Requêtes dont la méthode est `method`, dans l'ordre (le SDK en envoie d'autres de lui-même).
    fn sent(requests: &Requests, method: &str) -> Vec<Request> {
        requests.lock().expect("requêtes").iter().filter(|request| request.method == method).cloned().collect()
    }

    /// Moitié gauche rouge, moitié droite bleue.
    fn two_colors(width: u32, height: u32) -> DynamicImage {
        let color = |x| if x < width / 2 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 0, 255, 255]) };
        DynamicImage::ImageRgba8(image::RgbaImage::from_fn(width, height, |x, _| color(x)))
    }

    fn encoded(image: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image.to_rgb8().write_to(&mut bytes, format).expect("encodage");
        bytes.into_inner()
    }

    #[tokio::test]
    async fn text_fields_are_written_where_the_web_client_reads_them() {
        let (client, requests, dir) = client("profile-text", |_| (200, json!({}))).await;
        for command in [
            ProfileCommand::SetName("Alice 🌸".into()),
            ProfileCommand::SetBio("Bonjour".into()),
            ProfileCommand::SetPresence { presence: Presence::Unavailable, status: "Pause".into() },
        ] {
            assert_eq!(run(&client, command).await, Ok(ProfileUpdate::Saved));
        }
        assert_eq!(run(&client, ProfileCommand::RemoveBanner).await, Ok(ProfileUpdate::BannerSaved(None)));
        let sent: Vec<(String, Value)> = sent(&requests, "PUT")
            .iter()
            .filter(|request| request.target.contains("/profile/") || request.target.contains("/presence/"))
            .map(|request| (request.target.replace("%40", "@").replace("%3A", ":"), request.json()))
            .collect();
        let field = |name: &str| format!("/_matrix/client/v3/profile/@alice:localhost/{name}");
        assert_eq!(
            sent,
            [
                (field("displayname"), json!({ "displayname": "Alice 🌸" })),
                (field("io.waifu.bio"), json!({ "io.waifu.bio": { "text": "Bonjour" } })),
                ("/_matrix/client/v3/presence/@alice:localhost/status".into(), json!({ "presence": "unavailable", "status_msg": "Pause" })),
                (field("io.waifu.status_msg"), json!({ "io.waifu.status_msg": { "text": "Pause" } })),
                (field("io.waifu.banner"), json!({ "io.waifu.banner": { "url": "" } })),
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_profile_is_read_even_when_custom_fields_come_one_by_one() {
        let (client, _, dir) = client("profile-load", |request| match request.target.rsplit('/').next() {
            Some("io.waifu.bio") => (200, json!({ "io.waifu.bio": { "text": " Salut " } })),
            Some("io.waifu.banner") => (404, json!({ "errcode": "M_NOT_FOUND", "error": "absent" })),
            _ => (200, json!({ "displayname": "Alice", "io.waifu.status_msg": { "text": "Au travail" } })),
        })
        .await;
        let Ok(ProfileUpdate::Loaded(profile)) = run(&client, ProfileCommand::Load).await else { panic!("profil attendu") };
        assert_eq!((profile.display_name.as_str(), profile.bio.as_str(), profile.status.as_str()), ("Alice", "Salut", "Au travail"));
        assert_eq!((profile.presence, profile.avatar, profile.banner), (Presence::Online, None, None));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn refusals_are_explained() {
        let (client, _, dir) = client("profile-refused", |request| match request.target.contains("displayname") {
            true => (403, json!({ "errcode": "M_FORBIDDEN", "error": "désactivé" })),
            false => (404, json!({ "errcode": "M_UNRECOGNIZED", "error": "?" })),
        })
        .await;
        assert_eq!(run(&client, ProfileCommand::SetBio("x".into())).await, Err(NO_CUSTOM_FIELDS.to_owned()));
        let name = run(&client, ProfileCommand::SetName("x".into())).await;
        assert_eq!(name, Err("Le serveur n'autorise pas cette modification.".to_owned()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_avatar_is_cropped_uploaded_then_set() {
        let (client, requests, dir) = client("profile-avatar", |_| (200, json!({ "content_uri": "mxc://localhost/avatar", "m.upload.size": 50_000_000 }))).await;
        let photo = dir.join("photo.bin");
        std::fs::write(&photo, encoded(&two_colors(2400, 1200), ImageFormat::Jpeg)).expect("photo");
        let Ok(ProfileUpdate::AvatarReady(draft)) = run(&client, ProfileCommand::PrepareAvatar(photo)).await else { panic!("aperçu attendu") };
        assert_eq!((draft.size, draft.animated), ((1024, 512), false), "reconnue malgré son extension, aperçu réduit");

        // Tout à droite : que du bleu.
        let crop = Crop::default().dragged(-1.0, 0.0, draft.size);
        let saved = run(&client, ProfileCommand::SetAvatar { original: draft.original, crop: Some(crop) }).await;
        let upload = sent(&requests, "POST").into_iter().find(|request| request.target.contains("/upload")).expect("envoi");
        assert_eq!(upload.content_type, "image/png");
        let avatar = image::load_from_memory(&upload.body).expect("PNG").to_rgb8();
        assert_eq!(avatar.dimensions(), (AVATAR_SIDE, AVATAR_SIDE));
        assert!(avatar.get_pixel(20, 256).0[2] > 200 && avatar.get_pixel(20, 256).0[0] < 50, "{:?}", avatar.get_pixel(20, 256));
        assert_eq!(saved, Ok(ProfileUpdate::AvatarSaved(ImageBytes(Arc::new(upload.body)))));
        let set = sent(&requests, "PUT").pop().expect("profil");
        assert!(set.target.ends_with("/avatar_url"));
        assert_eq!(set.json(), json!({ "avatar_url": "mxc://localhost/avatar" }));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_gif_is_sent_untouched_and_bad_files_are_never_uploaded() {
        const GIF: &[u8] = b"GIF89a\x02\x00\x03\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x00\x00\x00\x00\x00,\x00\x00\x00\x00\x02\x00\x03\x00\x00\x02\x02\x84\x51\x00;";
        let (client, requests, dir) = client("profile-files", |request| match request.target.contains("/config") {
            true => (200, json!({ "m.upload.size": 5000 })),
            false => (200, json!({ "content_uri": "mxc://localhost/gif" })),
        })
        .await;
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).expect("fichier");
            path
        };
        let prepare = |path| run(&client, ProfileCommand::PrepareAvatar(path));
        assert!(prepare(file("texte.png", b"bonjour")).await.is_err_and(|m| m.contains("PNG")));
        assert!(prepare(file("abime.png", b"\x89PNG\r\n\x1a\nrien")).await.is_err_and(|m| m == UNREADABLE));
        assert!(prepare(file("gros.png", &[0; 5001])).await.is_err_and(|m| m.contains("trop volumineuse")), "limite du serveur");
        assert!(prepare(dir.clone()).await.is_err_and(|m| m.contains("illisible")));
        assert!(run(&client, ProfileCommand::SetBanner(file("banniere.bmp", b"BM0123456789abcdef"))).await.is_err());
        assert!(sent(&requests, "POST").iter().all(|request| !request.target.contains("/upload")));

        let Ok(ProfileUpdate::AvatarReady(draft)) = prepare(file("anime.gif", GIF)).await else { panic!("GIF accepté") };
        assert_eq!((draft.size, draft.animated), ((2, 3), true));
        run(&client, ProfileCommand::SetAvatar { original: draft.original, crop: None }).await.expect("envoi");
        let upload = sent(&requests, "POST").into_iter().find(|request| request.target.contains("/upload")).expect("envoi");
        assert_eq!((upload.content_type.as_str(), upload.body.as_slice()), ("image/gif", GIF));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_phone_photo_is_shown_upright() {
        // Segment EXIF « orientation 6 » (à tourner d'un quart de tour), glissé juste après l'en-tête JPEG.
        let exif = b"\xff\xe1\x00\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let jpeg = encoded(&two_colors(64, 32), ImageFormat::Jpeg);
        let rotated = [&jpeg[..2], exif, &jpeg[2..]].concat();
        let image = decode(&rotated).expect("photo").to_rgb8();
        assert_eq!(image.dimensions(), (32, 64));
        assert!(image.get_pixel(16, 4).0[0] > 200, "la gauche passe en haut");
    }

    /// Un seul étage : mot de passe. `password` est celui du compte.
    fn uia_server(password: &'static str) -> impl Fn(&Request) -> (u16, Value) + Send + Sync + 'static {
        move |request| {
            if request.target.ends_with("/delete_devices") {
                let given = request.json()["auth"]["password"].as_str().map(str::to_owned);
                if given.as_deref() == Some(password) {
                    return (200, json!({}));
                }
                return (401, json!({ "session": "s1", "params": {}, "flows": [{ "stages": ["m.login.password"] }] }));
            }
            (200, json!({ "devices": [
                { "device_id": "WEB", "display_name": "Firefox", "last_seen_ts": 1000, "last_seen_ip": "192.0.2.1" },
                { "device_id": "RECETTEOFFLINE", "last_seen_ts": 500 },
                { "device_id": "TEL", "display_name": "Téléphone", "last_seen_ts": 2000 },
            ] }))
        }
    }

    #[tokio::test]
    async fn devices_are_listed_renamed_and_deleted_with_the_password_when_asked() {
        let (client, requests, dir) = client("profile-devices", uia_server("le-bon-SECRET")).await;
        let Ok(ProfileUpdate::Devices(devices)) = run(&client, ProfileCommand::LoadDevices).await else { panic!("liste attendue") };
        let summary: Vec<_> = devices.iter().map(|d| (d.id.as_str(), d.name.as_str(), d.current)).collect();
        assert_eq!(summary, [("RECETTEOFFLINE", "RECETTEOFFLINE", true), ("TEL", "Téléphone", false), ("WEB", "Firefox", false)]);
        assert!(devices[2].last_seen.as_ref().is_some_and(|seen| seen.contains("1970") && seen.ends_with("192.0.2.1")));

        run(&client, ProfileCommand::RenameDevice { id: "WEB".into(), name: "Bureau".into() }).await.expect("renommé");
        let rename = sent(&requests, "PUT").pop().expect("requête");
        assert!(rename.target.ends_with("/devices/WEB"));
        assert_eq!(rename.json(), json!({ "display_name": "Bureau" }));

        let delete = |password: Option<&str>| {
            let password = password.map(|text| AccountPassword::new(text.to_owned()));
            run(&client, ProfileCommand::DeleteDevice { id: "WEB".into(), password })
        };
        assert_eq!(delete(None).await, Ok(ProfileUpdate::PasswordRequired("WEB".into())));
        assert_eq!(delete(Some("mauvais")).await, Err("Mot de passe incorrect.".to_owned()));
        assert!(matches!(delete(Some("le-bon-SECRET")).await, Ok(ProfileUpdate::Devices(_))));
        let last = sent(&requests, "POST").into_iter().rfind(|r| r.target.ends_with("/delete_devices")).expect("suppression").json();
        assert_eq!(last["devices"], json!(["WEB"]));
        assert_eq!((&last["auth"]["session"], &last["auth"]["identifier"]["user"]), (&json!("s1"), &json!("@alice:localhost")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_current_device_and_unknown_validations_are_refused_clearly() {
        let (client, requests, dir) = client("profile-sso", |_| {
            (401, json!({ "session": "s1", "params": {}, "flows": [{ "stages": ["m.login.sso"] }] }))
        })
        .await;
        let delete = |id: &str| run(&client, ProfileCommand::DeleteDevice { id: id.into(), password: None });
        assert!(delete("RECETTEOFFLINE").await.is_err_and(|m| m.contains("cet appareil")));
        assert!(sent(&requests, "POST").iter().all(|request| !request.target.ends_with("/delete_devices")), "rien n'est envoyé");
        assert!(delete("WEB").await.is_err_and(|m| m.contains("navigateur")));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn the_chosen_presence_survives_a_restart_and_later_syncs() {
        let (client, requests, dir) = client("profile-presence", |request| {
            if request.target.contains("/sync") {
                std::thread::sleep(Duration::from_millis(100));
                return (200, json!({ "next_batch": "s1" }));
            }
            (200, json!({ "one_time_key_counts": {} }))
        })
        .await;
        run(&client, ProfileCommand::SetPresence { presence: Presence::Unavailable, status: "Pause".into() }).await.expect("présence");
        drop(client);
        requests.lock().expect("requêtes").clear();

        let (client, _) = resume(&dir).await.expect("reprise").expect("session");
        let task = tokio::spawn(crate::sync::run_sync(client, |_| {}));
        let announced = async {
            loop {
                if let Some(request) = sent(&requests, "PUT").into_iter().find(|request| request.target.contains("/presence/")) {
                    return request.json();
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let announced = tokio::time::timeout(Duration::from_secs(30), announced).await.expect("statut annoncé");
        task.abort();
        assert_eq!(announced, json!({ "presence": "unavailable", "status_msg": "Pause" }));
        let syncs: Vec<_> = sent(&requests, "GET").into_iter().filter(|request| request.target.contains("/sync")).collect();
        assert!(!syncs.is_empty() && syncs.iter().all(|request| request.target.contains("set_presence=unavailable")), "{syncs:?}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
