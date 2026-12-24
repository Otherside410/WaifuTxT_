//! Timeline d'un salon (lecture) via `matrix_sdk_ui::timeline::Timeline`.
//!
//! Une tâche par salon sélectionné : chargement initial, pagination vers le haut à la demande, et
//! temps réel (chaque lot de modifications republie un instantané que le domaine fusionne par id).
//! Les réponses d'un fil n'y figurent pas : elles ont leur propre timeline, [`run_thread`], ouverte avec le panneau du fil.
//! Tout s'exécute sur Tokio ; l'UI ne fait que recevoir des [`TimelineUpdate`].

use chrono::{DateTime, Local, TimeZone};
use domain::{
    find_mentions, initials, localpart, EventId, EventState, EventVm, MediaKind, MediaPayload, MediaStatus, MediaVm, MemberVm,
    ReactionVm, ReplyVm, RoomId, ThreadBadge, TimelineUpdate, REDACTED_PLACEHOLDER, UNDECRYPTABLE_PLACEHOLDER,
};
use futures_util::StreamExt;
use matrix_sdk::room::edit::EditedContent;
use matrix_sdk::room::reply::{EnforceThread, Reply};
use matrix_sdk::ruma::api::client::typing::create_typing_event::{self, v3::{Typing, TypingInfo}};
use matrix_sdk::ruma::api::client::receipt::create_receipt::v3::ReceiptType;
use matrix_sdk::ruma::events::room::message::{
    AddMentions, MessageType, ReplyWithinThread, RoomMessageEventContent, RoomMessageEventContentWithoutRelation,
};
use matrix_sdk::ruma::events::Mentions;
use matrix_sdk::ruma::events::room::MediaSource;
use matrix_sdk::ruma::{EventId as SdkEventId, RoomId as SdkRoomId, UserId as SdkUserId};
use matrix_sdk::attachment::{AttachmentInfo, BaseAudioInfo, BaseFileInfo, BaseImageInfo, BaseVideoInfo};
use matrix_sdk::{Client, RoomMemberships};
use matrix_sdk_ui::timeline::{
    AttachmentConfig, EventSendState, EventTimelineItem, InReplyToDetails, MsgLikeContent, MsgLikeKind, Profile, ReactionsByKeyBySender,
    RoomExt, Timeline, TimelineDetails, TimelineEventItemId, TimelineFocus, TimelineItem, TimelineItemContent,
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::error::MatrixError;
use crate::html::message_format;
use crate::media::{check_upload, fetch_image, mime_for, ImageRequest, MediaCache};

/// Taille d'une page (chargement initial et pagination).
pub const PAGE_SIZE: u16 = 50;

/// Demande de l'UI à la tâche de timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimelineCommand {
    /// Charger une page plus ancienne.
    LoadOlder,
    /// Envoyer un message texte (Markdown, mentions `@alice` étendues, voir [`outgoing_content`]) dans le salon, chiffré par le
    /// SDK si le salon l'est.
    SendText(String),
    /// Répondre au message `event_id` (`m.in_reply_to`), avec les mêmes mentions que [`Self::SendText`].
    Reply { event_id: String, body: String },
    /// Modifier le message d'identifiant d'événement `event_id` (`Timeline::edit`).
    Edit { event_id: String, body: String },
    /// Supprimer (redacter) le message `event_id` (`Timeline::redact`).
    Redact { event_id: String },
    /// Ajouter (ou retirer, si elle est déjà de moi) la réaction `key` au message `event_id`
    /// (`Timeline::toggle_reaction`).
    ToggleReaction { event_id: String, key: String },
    /// Marquer le salon comme lu jusqu'au dernier message (`Timeline::mark_as_read`).
    MarkRead,
    /// Annoncer que j'écris (`true`) ou que j'ai cessé (`false`) (`Room::typing_notice`).
    Typing(bool),
    /// Envoyer le fichier `path` en pièce jointe (`Timeline::send_attachment`, chiffré par le SDK si le
    /// salon l'est). La lecture du fichier se fait ici, sur Tokio, jamais dans l'UI.
    SendAttachment(std::path::PathBuf),
}

/// Téléchargements d'images de la timeline : au plus [`MAX_PARALLEL_DOWNLOADS`] à la fois, chaque média
/// une seule fois par timeline (le cache évite aussi tout retéléchargement entre timelines).
const MAX_PARALLEL_DOWNLOADS: usize = 4;

pub(crate) struct ImageFetcher {
    client: Client,
    cache: std::sync::Arc<MediaCache>,
    requested: std::collections::HashSet<String>,
    tasks: JoinSet<()>,
    results: UnboundedSender<(String, MediaPayload)>,
    limit: std::sync::Arc<Semaphore>,
}

impl ImageFetcher {
    pub(crate) fn new(
        client: Client,
        cache: std::sync::Arc<MediaCache>,
        results: UnboundedSender<(String, MediaPayload)>,
    ) -> Self {
        Self {
            client,
            cache,
            requested: std::collections::HashSet::new(),
            tasks: JoinSet::new(),
            results,
            limit: std::sync::Arc::new(Semaphore::new(MAX_PARALLEL_DOWNLOADS)),
        }
    }

    /// Lance le téléchargement des images pas encore demandées. Les tâches s'arrêtent avec la timeline.
    pub(crate) fn request(&mut self, requests: Vec<ImageRequest>) {
        for request in requests {
            if !self.requested.insert(request.key.clone()) {
                continue;
            }
            let client = self.client.clone();
            let cache = std::sync::Arc::clone(&self.cache);
            let results = self.results.clone();
            let limit = std::sync::Arc::clone(&self.limit);
            self.tasks.spawn(async move {
                // Semaphore fermé = arrêt : on abandonne sans rien envoyer.
                let Ok(_permit) = limit.acquire_owned().await else {
                    return;
                };
                let payload = match fetch_image(&client, &cache, &request).await {
                    Ok(bytes) => MediaPayload::Ready(bytes),
                    Err(err) => MediaPayload::Failed(err.to_string()),
                };
                let _ = results.send((request.key, payload));
            });
        }
    }
}

/// Ce que l'on sait d'un fichier avant de l'envoyer : de quoi remplir l'en-tête `info` de l'événement.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PreparedAttachment {
    mime: mime::Mime,
    /// Taille du fichier en octets (celle du disque, déjà contrôlée par `check_upload`).
    size: u64,
    /// Largeur × hauteur d'une image, lues dans l'en-tête du fichier ; `None` si inconnues.
    dimensions: Option<(u32, u32)>,
}

/// Vérifie le fichier à envoyer (lisible, régulier, pas trop gros), devine son type MIME et relève sa taille et,
/// pour une image, ses dimensions. Une image dont l'en-tête est illisible part quand même, avec sa taille seule.
async fn prepare_attachment(path: &std::path::Path) -> Result<PreparedAttachment, String> {
    let meta = tokio::fs::metadata(path).await.map_err(|_| "Fichier illisible.".to_owned())?;
    if !meta.is_file() {
        return Err("Ce n'est pas un fichier.".to_owned());
    }
    check_upload(meta.len())?;
    let mime = mime_for(path);
    let dimensions = if mime.type_() == mime::IMAGE {
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || image_dimensions(&path)).await.ok().flatten()
    } else {
        None
    };
    Ok(PreparedAttachment { mime, size: meta.len(), dimensions })
}

/// Dimensions d'une image (png, jpeg, gif, webp) lues dans l'en-tête du fichier, sans décoder l'image.
fn image_dimensions(path: &std::path::Path) -> Option<(u32, u32)> {
    let size = imagesize::size(path).ok()?;
    Some((u32::try_from(size.width).ok()?, u32::try_from(size.height).ok()?))
}

/// En-tête `info` de l'événement, selon le type MIME. Un champ inconnu reste `None` : rien n'est inventé.
fn attachment_info(prepared: &PreparedAttachment) -> AttachmentInfo {
    let size = matrix_sdk::ruma::UInt::new(prepared.size);
    let dimension = |value: u32| Some(matrix_sdk::ruma::UInt::from(value));
    let (width, height) = match prepared.dimensions {
        Some((w, h)) => (dimension(w), dimension(h)),
        None => (None, None),
    };
    match prepared.mime.type_() {
        mime::IMAGE => AttachmentInfo::Image(BaseImageInfo { height, width, size, blurhash: None, is_animated: None }),
        mime::VIDEO => AttachmentInfo::Video(BaseVideoInfo { duration: None, height: None, width: None, size, blurhash: None }),
        mime::AUDIO => AttachmentInfo::Audio(BaseAudioInfo { duration: None, size, waveform: None }),
        _ => AttachmentInfo::File(BaseFileInfo { size }),
    }
}

fn uint_u64(value: Option<matrix_sdk::ruma::UInt>) -> Option<u64> {
    value.map(u64::from)
}

fn uint_u32(value: Option<matrix_sdk::ruma::UInt>) -> Option<u32> {
    value.and_then(|v| u32::try_from(u64::from(v)).ok())
}

fn media_key(source: &MediaSource) -> (String, bool) {
    match source {
        MediaSource::Plain(uri) => (uri.to_string(), false),
        MediaSource::Encrypted(file) => (file.url.to_string(), true),
    }
}

/// Durée de validité côté serveur d'une notice « j'écris » (même valeur que le SDK, qui attend une relance
/// toutes les ~3 s : voir `TYPING_RESEND_MS` dans `domain`).
const TYPING_SERVER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(4);

/// Requête `m.typing` explicite : `true` = « j'écris » (valable [`TYPING_SERVER_TIMEOUT`]), `false` = « j'ai cessé ».
fn typing_request(
    user: matrix_sdk::ruma::OwnedUserId,
    room: matrix_sdk::ruma::OwnedRoomId,
    typing: bool,
) -> create_typing_event::v3::Request {
    let state = if typing {
        Typing::Yes(TypingInfo::new(TYPING_SERVER_TIMEOUT))
    } else {
        Typing::No
    };
    create_typing_event::v3::Request::new(user, room, state)
}

/// Envoie l'état de frappe **sans passer par `Room::typing_notice`** : ce dernier ignore un arrêt quand sa
/// propre fenêtre locale de 4 s est écoulée, alors que le serveur peut encore afficher « écrit… » (il
/// n'expire les notices que paresseusement). Le seul dédoublonnage est celui de `domain::TypingThrottle`.
async fn send_typing(client: &Client, room: &matrix_sdk::Room, typing: bool) -> Result<(), String> {
    let user = client.user_id().ok_or("session sans identifiant utilisateur")?.to_owned();
    let request = typing_request(user, room.room_id().to_owned(), typing);
    client.send(request).await.map(|_| ()).map_err(|err| err.to_string())
}

/// Média décrit par un message `image`/`file`/`audio`/`video` (+ requête de téléchargement pour une image).
fn media_of(message_type: &MessageType) -> Option<(MediaVm, Option<ImageRequest>)> {
    let (kind, filename, source, size, mime, width, height) = match message_type {
        MessageType::Image(c) => {
            let info = c.info.as_deref();
            (
                MediaKind::Image,
                c.filename().to_owned(),
                &c.source,
                uint_u64(info.and_then(|i| i.size)),
                info.and_then(|i| i.mimetype.clone()),
                uint_u32(info.and_then(|i| i.width)),
                uint_u32(info.and_then(|i| i.height)),
            )
        }
        MessageType::File(c) => {
            let info = c.info.as_deref();
            (
                MediaKind::File,
                c.filename().to_owned(),
                &c.source,
                uint_u64(info.and_then(|i| i.size)),
                info.and_then(|i| i.mimetype.clone()),
                None,
                None,
            )
        }
        MessageType::Audio(c) => {
            let info = c.info.as_deref();
            (
                MediaKind::Audio,
                c.filename().to_owned(),
                &c.source,
                uint_u64(info.and_then(|i| i.size)),
                info.and_then(|i| i.mimetype.clone()),
                None,
                None,
            )
        }
        MessageType::Video(c) => {
            let info = c.info.as_deref();
            (
                MediaKind::Video,
                c.filename().to_owned(),
                &c.source,
                uint_u64(info.and_then(|i| i.size)),
                info.and_then(|i| i.mimetype.clone()),
                uint_u32(info.and_then(|i| i.width)),
                uint_u32(info.and_then(|i| i.height)),
            )
        }
        _ => return None,
    };
    let (key, encrypted) = media_key(source);
    let request = match message_type {
        MessageType::Image(c) => Some(ImageRequest {
            key: key.clone(),
            source: c.source.clone(),
            thumbnail: c.info.as_deref().and_then(|i| i.thumbnail_source.clone()),
            declared_size: size,
        }),
        _ => None,
    };
    let media = MediaVm {
        key,
        kind,
        filename,
        size,
        mime,
        width,
        height,
        encrypted,
        status: MediaStatus::Available,
    };
    Some((media, request))
}

fn message_content(message_type: &MessageType, requests: &mut Vec<ImageRequest>) -> (String, Option<MediaVm>) {
    let (media, request) = media_of(message_type).unzip();
    requests.extend(request.flatten());
    (message_type.body().to_owned(), media) // pour un média : la légende, ou le nom de fichier s'il n'y en a pas
}

/// `HH:MM` dans le fuseau donné ; chaîne vide si l'horodatage est hors bornes.
pub fn format_time_label<Tz: TimeZone>(timestamp_ms: u64, zone: &Tz) -> String
where
    Tz::Offset: std::fmt::Display,
{
    i64::try_from(timestamp_ms)
        .ok()
        .and_then(DateTime::from_timestamp_millis)
        .map(|utc| utc.with_timezone(zone).format("%H:%M").to_string())
        .unwrap_or_default()
}

/// Clé de cache d'une photo de profil (même clé côté UI : `domain::avatar_key`).
fn avatar_key(mxc: &str) -> String {
    domain::avatar_key(mxc)
}

/// Contenu à envoyer pour la saisie Markdown `text`. Sans mise en forme ni mention : texte brut. Sinon `body` est la saisie,
/// où les mentions portent l'identifiant complet (ce que lit le client web), `formatted_body` sa traduction HTML avec un lien
/// `matrix.to` par mention (ce qu'Element affiche en pastille) et `m.mentions` la liste des utilisateurs à notifier — jamais
/// moi (`own`), comme l'exige la spécification.
fn outgoing_content(text: &str, members: &[MemberVm], own: Option<&SdkUserId>) -> RoomMessageEventContentWithoutRelation {
    let (html, user_ids) = domain::formatted_message(text, members);
    let Some(html) = html else {
        return RoomMessageEventContentWithoutRelation::text_plain(text);
    };
    let mut body = String::new();
    let mut copied = 0;
    // Un `@alice` dans du code n'est pas une mention : il reste tel quel.
    for mention in find_mentions(text, members).into_iter().filter(|mention| user_ids.contains(&mention.user_id)) {
        body.push_str(&text[copied..mention.range.start]);
        body.push_str(&mention.user_id);
        copied = mention.range.end;
    }
    body.push_str(&text[copied..]);
    let content = RoomMessageEventContentWithoutRelation::text_html(body, html);
    let mentioned: Vec<_> = user_ids.iter().filter_map(|id| SdkUserId::parse(id).ok()).filter(|user| Some(&**user) != own).collect();
    if user_ids.is_empty() { content } else { content.add_mentions(Mentions::with_user_ids(mentioned)) }
}

/// Met en file une réponse à `event_id`. Dans un fil, la réponse y reste et vise bien ce message (pas un simple repli).
async fn send_reply(timeline: &Timeline, event_id: &str, content: RoomMessageEventContentWithoutRelation) -> Result<(), String> {
    let event_id = SdkEventId::parse(event_id).map_err(|_| "identifiant de message invalide".to_owned())?;
    let in_thread = timeline
        .item_by_event_id(&event_id)
        .await
        .is_some_and(|item| item.content().as_msglike().is_some_and(|content| content.thread_root.is_some()));
    let enforce_thread =
        if in_thread { EnforceThread::Threaded(ReplyWithinThread::Yes) } else { EnforceThread::MaybeThreaded };
    let reply = Reply { event_id, enforce_thread, add_mentions: AddMentions::Yes };
    let content = timeline.room().make_reply_event(content, reply).await.map_err(|err| err.to_string())?;
    timeline.send(content.into()).await.map(|_| ()).map_err(|err| err.to_string())
}

/// Membres joints connus du store local (aucun accès réseau), triés par nom.
async fn joined_members(room: &matrix_sdk::Room) -> Vec<MemberVm> {
    let mut members: Vec<MemberVm> = room
        .members_no_sync(RoomMemberships::JOIN)
        .await
        .unwrap_or_default()
        .iter()
        .map(|member| MemberVm {
            user_id: member.user_id().to_string(),
            name: member
                .display_name()
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| localpart(member.user_id().as_str()))
                .to_owned(),
        })
        .collect();
    members.sort_by_cached_key(|member| (member.name.to_lowercase(), member.user_id.clone()));
    members
}

/// Nombre de changements de membres visibles dans la timeline : quand il bouge, la liste des membres est relue.
fn membership_changes<'a>(items: impl IntoIterator<Item = &'a std::sync::Arc<TimelineItem>>) -> usize {
    let is_change = |content: &TimelineItemContent| {
        matches!(content, TimelineItemContent::MembershipChange(_) | TimelineItemContent::ProfileChange(_))
    };
    items.into_iter().filter(|item| item.as_event().is_some_and(|event| is_change(event.content()))).count()
}

/// Message cité par `content`, tel que le SDK le connaît.
fn reply_vm(details: &InReplyToDetails) -> ReplyVm {
    let event_id = EventId::from(details.event_id.as_str());
    let TimelineDetails::Ready(quoted) = &details.event else {
        return ReplyVm { event_id, sender_name: None, body: None };
    };
    let sender_name = sender_name(&quoted.sender, &quoted.sender_profile);
    let body = quoted.content.as_msglike().and_then(|content| match &content.kind {
        MsgLikeKind::Message(message) => Some(message.body().to_owned()),
        MsgLikeKind::Redacted => Some(REDACTED_PLACEHOLDER.to_owned()),
        MsgLikeKind::UnableToDecrypt(_) => Some(UNDECRYPTABLE_PLACEHOLDER.to_owned()),
        _ => None,
    });
    ReplyVm { event_id, sender_name: Some(sender_name), body }
}

/// Dans un fil, chaque message porte un `m.in_reply_to` de repli pour les clients sans fils : ce n'est pas une réponse,
/// sauf `is_falling_back: false` (même règle que le client web).
fn is_genuine_reply(in_thread: bool, event_json: Option<&serde_json::Value>) -> bool {
    !in_thread || event_json.is_none_or(|json| json["content"]["m.relates_to"]["is_falling_back"] == false)
}

/// Citation à afficher pour `event`, s'il est une vraie réponse.
fn reply_of<'a>(event: &EventTimelineItem, content: &'a MsgLikeContent) -> Option<&'a InReplyToDetails> {
    let details = content.in_reply_to.as_ref()?;
    let in_thread = content.thread_root.is_some();
    let json = event.original_json().filter(|_| in_thread).and_then(|raw| serde_json::from_str(raw.json().get()).ok());
    is_genuine_reply(in_thread, json.as_ref()).then_some(details)
}

/// Réponses confirmées dont le message cité n'est pas chargé : le SDK ne va le chercher que sur demande.
fn missing_quotes<'a>(items: impl IntoIterator<Item = &'a std::sync::Arc<TimelineItem>>) -> Vec<matrix_sdk::ruma::OwnedEventId> {
    items
        .into_iter()
        .filter_map(|item| {
            let event = item.as_event().filter(|event| !event.is_local_echo())?;
            let details = reply_of(event, event.content().as_msglike()?)?;
            matches!(details.event, TimelineDetails::Unavailable).then(|| event.event_id().map(ToOwned::to_owned))?
        })
        .collect()
}

/// Noms courts (triés) de ceux qui ont lu un message : tous les accusés posés dessus, sauf le mien et celui
/// de l'expéditeur (son accusé sur son propre message ne dit rien : ce n'est pas une lecture par un tiers).
fn readers<'a>(
    receipt_users: impl IntoIterator<Item = &'a SdkUserId>,
    sender: &SdkUserId,
    own: Option<&SdkUserId>,
) -> Vec<String> {
    let mut names: Vec<String> = receipt_users
        .into_iter()
        .filter(|user| Some(*user) != own && *user != sender)
        .map(|user| localpart(user.as_str()).to_owned())
        .collect();
    names.sort();
    names
}

/// Réactions agrégées d'un message : une entrée par clé (ordre d'insertion du SDK), `reacted_by_me` si mon
/// identifiant figure parmi les expéditeurs. Une clé sans expéditeur n'est pas renvoyée.
fn reactions_vm(reactions: &ReactionsByKeyBySender, own: Option<&SdkUserId>) -> Vec<ReactionVm> {
    reactions
        .iter()
        .filter(|(_, senders)| !senders.is_empty())
        .map(|(key, senders)| ReactionVm {
            key: key.clone(),
            count: senders.len(),
            reacted_by_me: own.is_some_and(|me| senders.contains_key(me)),
            senders: senders.keys().map(|user| localpart(user.as_str()).to_owned()).collect(),
        })
        .collect()
}

/// Table des réactions de l'instantané : seuls les messages **confirmés** (id d'événement réel) en portent,
/// puisque c'est la seule forme que `toggle_reaction` reçoit (voir `EventVm::event_id`).
fn snapshot_reactions<'a>(
    items: impl IntoIterator<Item = &'a std::sync::Arc<TimelineItem>>,
    own: Option<&SdkUserId>,
) -> Vec<(EventId, Vec<ReactionVm>)> {
    items
        .into_iter()
        .filter_map(|item| {
            let event = item.as_event()?;
            let TimelineItemContent::MsgLike(content) = event.content() else {
                return None;
            };
            if event.is_local_echo() {
                return None;
            }
            let list = reactions_vm(&content.reactions, own);
            (!list.is_empty()).then(|| Some((EventId::from(event.event_id()?.as_str()), list))).flatten()
        })
        .collect()
}

/// Table des fils de l'instantané : messages confirmés qui sont l'origine d'un fil. Le SDK tient le compte à jour.
fn snapshot_threads<'a>(items: impl IntoIterator<Item = &'a std::sync::Arc<TimelineItem>>) -> Vec<(EventId, ThreadBadge)> {
    items
        .into_iter()
        .filter_map(|item| {
            let event = item.as_event()?;
            let summary = event.content().as_msglike()?.thread_summary.as_ref()?;
            let latest_sender = match &summary.latest_event {
                TimelineDetails::Ready(latest) => Some(sender_name(&latest.sender, &latest.sender_profile)),
                _ => None,
            };
            Some((EventId::from(event.event_id()?.as_str()), ThreadBadge { replies: summary.num_replies, latest_sender }))
        })
        .collect()
}

/// Nom affiché d'un expéditeur : celui de son profil s'il est connu, sinon la partie locale de son identifiant.
pub(crate) fn sender_name(sender: &SdkUserId, profile: &TimelineDetails<Profile>) -> String {
    let name = match profile {
        TimelineDetails::Ready(profile) => profile.display_name.clone(),
        _ => None,
    };
    name.filter(|name| !name.trim().is_empty()).unwrap_or_else(|| localpart(sender.as_str()).to_owned())
}

/// Texte d'un message, ou ce qui en tient lieu.
pub(crate) fn plain_text(kind: &MsgLikeKind) -> String {
    match kind {
        MsgLikeKind::Message(message) => message.body(),
        MsgLikeKind::UnableToDecrypt(_) => UNDECRYPTABLE_PLACEHOLDER,
        MsgLikeKind::Redacted => REDACTED_PLACEHOLDER,
        MsgLikeKind::Sticker(_) => "[autocollant]",
        MsgLikeKind::Poll(_) => "[sondage]",
        _ => "[contenu non pris en charge]",
    }
    .to_owned()
}

/// Convertit un élément du SDK ; `None` pour ce qui n'est pas un message (séparateurs, changements
/// d'état, appartenance…).
fn to_event_vm(
    item: &TimelineItem,
    own_user: Option<&SdkUserId>,
    requests: &mut Vec<ImageRequest>,
) -> Option<EventVm> {
    let event = item.as_event()?;
    let TimelineItemContent::MsgLike(content) = event.content() else {
        return None;
    };
    let mut edited = false;
    let mut media: Option<MediaVm> = None;
    let mut mentions = Vec::new();
    let mut blocks = Vec::new();
    let (body, mut state) = match &content.kind {
        MsgLikeKind::Message(message) => {
            edited = message.is_edited();
            mentions = message.mentions().iter().flat_map(|m| &m.user_ids).map(ToString::to_string).collect();
            let (text, vm) = message_content(message.msgtype(), requests);
            media = vm;
            blocks = message_format(message.msgtype());
            (text, EventState::Normal)
        }
        kind @ MsgLikeKind::UnableToDecrypt(_) => (plain_text(kind), EventState::Indechiffrable),
        kind @ MsgLikeKind::Redacted => (plain_text(kind), EventState::Supprime),
        kind => (plain_text(kind), EventState::Normal),
    };
    if event.is_local_echo() && state == EventState::Normal {
        state = match event.send_state() {
            Some(EventSendState::SendingFailed { .. }) => EventState::EchecEnvoi,
            _ => EventState::Local,
        };
        // Pièce jointe en cours d'envoi : progression ; échec : état lisible (jamais l'erreur brute).
        if let Some(vm) = media.as_mut() {
            vm.status = match event.send_state() {
                Some(EventSendState::NotSentYet { progress }) => MediaStatus::Uploading(
                    progress.as_ref().and_then(|p| {
                        let (current, total) = (p.progress.current, p.progress.total);
                        (total > 0).then(|| u8::try_from((current * 100 / total).min(100)).unwrap_or(100))
                    }),
                ),
                Some(EventSendState::SendingFailed { .. }) => {
                    MediaStatus::UploadFailed("envoi échoué".to_owned())
                }
                _ => MediaStatus::Available,
            };
        }
    }

    // Identifiant unique de l'élément de timeline : il ne change pas quand l'écho local devient
    // l'événement confirmé (contrairement à `identifier()`, qui passe de l'id de transaction à l'id
    // d'événement), donc la fusion par id remplace la ligne au lieu de la dupliquer.
    let id = item.unique_id().0.clone();
    // Photo de profil : lue dans le profil déjà joint à l'élément (aucun appel réseau ici) ; les octets sont
    // demandés à `ImageFetcher` sous la clé `avatar:<mxc>`, dédoublonnée par expéditeur et par timeline.
    let sender_avatar = match event.sender_profile() {
        TimelineDetails::Ready(profile) => profile.avatar_url.clone(),
        _ => None,
    };
    if let Some(mxc) = &sender_avatar {
        requests.push(ImageRequest {
            key: avatar_key(mxc.as_str()),
            source: MediaSource::Plain(mxc.clone()),
            thumbnail: None,
            declared_size: None,
        });
    }
    let sender_name = sender_name(event.sender(), event.sender_profile());
    let timestamp_ms = u64::from(event.timestamp().0);
    // Id d'événement réel : seulement une fois confirmé (jamais sur un écho local).
    let event_id = if event.is_local_echo() {
        None
    } else {
        event.event_id().map(|id| EventId::from(id.as_str()))
    };
    // Accusés de lecture posés sur ce message par quelqu'un d'autre que moi **et** que son expéditeur.
    let read_by = readers(event.read_receipts().keys().map(|user| &**user), event.sender(), own_user);

    Some(EventVm {
        id: EventId::from(id.as_str()),
        sender_initials: initials(&sender_name),
        sender_avatar: sender_avatar.map(|mxc| mxc.to_string()),
        sender_id: event.sender().to_string(),
        sender_name,
        timestamp_ms,
        time_label: format_time_label(timestamp_ms, &Local),
        body,
        state,
        event_id,
        is_own: event.is_own(),
        edited,
        read_by,
        blocks,
        media,
        reply: reply_of(event, content).map(reply_vm),
        mentions,
    })
}

pub(crate) fn snapshot<'a>(
    items: impl IntoIterator<Item = &'a std::sync::Arc<TimelineItem>>,
    own_user: Option<&SdkUserId>,
) -> (Vec<EventVm>, Vec<ImageRequest>) {
    let mut requests = Vec::new();
    let events = items.into_iter().filter_map(|item| to_event_vm(item, own_user, &mut requests)).collect();
    (events, requests)
}

/// Suit la timeline de `room` jusqu'à ce que `commands` soit fermé (l'UI a changé de salon) ou que la
/// tâche soit abandonnée. `publish` est appelé pour chaque mise à jour ; il doit être non bloquant.
pub async fn run_timeline(
    client: Client,
    room: RoomId,
    commands: UnboundedReceiver<TimelineCommand>,
    media_cache: std::sync::Arc<MediaCache>,
    publish: impl Fn(TimelineUpdate),
) {
    follow(client, room, TimelineFocus::Live { hide_threaded_events: true }, commands, media_cache, publish).await;
}

/// Suit de même le fil dont l'origine est `root`. Le SDK ajoute lui-même la relation `m.thread` (et son repli) à tout ce qui est
/// envoyé d'ici, chiffre si le salon l'est, et borne les accusés de lecture au fil. `root` peut ne pas encore avoir de réponse :
/// la première crée le fil.
pub async fn run_thread(
    client: Client,
    room: RoomId,
    root: EventId,
    commands: UnboundedReceiver<TimelineCommand>,
    media_cache: std::sync::Arc<MediaCache>,
    publish: impl Fn(TimelineUpdate),
) {
    match SdkEventId::parse(root.as_str()) {
        Ok(root_event_id) => follow(client, room, TimelineFocus::Thread { root_event_id }, commands, media_cache, publish).await,
        Err(_) => publish(TimelineUpdate::Failed { room, message: "Identifiant de message invalide.".to_owned() }),
    }
}

async fn follow(
    client: Client,
    room: RoomId,
    focus: TimelineFocus,
    mut commands: UnboundedReceiver<TimelineCommand>,
    media_cache: std::sync::Arc<MediaCache>,
    publish: impl Fn(TimelineUpdate),
) {
    let fail = |message: String| publish(TimelineUpdate::Failed { room: room.clone(), message });
    let send_failed = |text: String, message: String| {
        publish(TimelineUpdate::SendFailed { room: room.clone(), text, message })
    };
    let reply_failed = |event_id: String, text: String, message: String| {
        publish(TimelineUpdate::ReplyFailed {
            room: room.clone(),
            event_id: EventId::from(event_id.as_str()),
            text,
            message,
        })
    };
    let edit_failed = |event_id: String, text: String, message: String| {
        publish(TimelineUpdate::EditFailed {
            room: room.clone(),
            event_id: EventId::from(event_id.as_str()),
            text,
            message,
        })
    };
    let delete_failed = |event_id: String, message: String| {
        publish(TimelineUpdate::DeleteFailed {
            room: room.clone(),
            event_id: EventId::from(event_id.as_str()),
            message,
        })
    };
    let attach_failed = |path: String, message: String| {
        publish(TimelineUpdate::AttachmentFailed { room: room.clone(), path, message })
    };
    let reaction_failed = |event_id: String, key: String, message: String| {
        publish(TimelineUpdate::ReactionFailed {
            room: room.clone(),
            event_id: EventId::from(event_id.as_str()),
            key,
            message,
        })
    };
    let events = |events: Vec<EventVm>, at_start: Option<bool>| {
        publish(TimelineUpdate::Events { room: room.clone(), events, at_start })
    };

    let Ok(room_id) = <&SdkRoomId>::try_from(room.as_str()) else {
        return fail("Identifiant de salon invalide.".to_owned());
    };
    let Some(sdk_room) = client.get_room(room_id) else {
        return fail("Salon introuvable sur ce compte.".to_owned());
    };
    // Le cache d'événements est déjà abonné depuis la connexion ou la restauration de la session (`enable_event_cache`) : sans lui, la
    // pagination ne reçoit rien et les messages arrivés avant l'ouverture du salon manquent (D-W05-1). Cet appel
    // est un filet idempotent : « déjà abonné » est un succès pour le SDK, jamais une erreur.
    if let Err(err) = crate::client::enable_event_cache(&client).await {
        return fail(err.to_string());
    }
    let own_user = client.user_id().map(ToOwned::to_owned);
    let (media_tx, mut media_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut fetcher = ImageFetcher::new(client.clone(), media_cache, media_tx);
    let timeline = match sdk_room.timeline_builder().with_focus(focus).build().await {
        Ok(timeline) => std::sync::Arc::new(timeline),
        Err(err) => return fail(MatrixError::Other(err.to_string()).to_string()),
    };
    // Requêtes de fond (membres, messages cités) : elles s'arrêtent avec la timeline.
    let mut background = JoinSet::new();
    let mut quotes_requested = std::collections::HashSet::new();
    // Instantané → événements affichables + téléchargement des images et des messages cités nouvellement vus.
    macro_rules! emit {
        ($items:expr, $at_start:expr) => {{
            let items = $items;
            let reactions = snapshot_reactions(items.iter(), own_user.as_deref());
            let threads = snapshot_threads(items.iter());
            let (vms, requests) = snapshot(items.iter(), own_user.as_deref());
            fetcher.request(requests);
            events(vms, $at_start);
            publish(TimelineUpdate::Reactions { room: room.clone(), reactions });
            publish(TimelineUpdate::Threads { room: room.clone(), threads });
            let mut quotes = missing_quotes(items.iter());
            quotes.retain(|id| quotes_requested.insert(id.clone()));
            if !quotes.is_empty() {
                let timeline = std::sync::Arc::clone(&timeline);
                background.spawn(async move {
                    // Une à la fois ; le résultat (ou l'échec : citation sans aperçu) revient par le flux.
                    for id in quotes {
                        let _ = timeline.fetch_details_for_event(&id).await;
                    }
                });
            }
        }};
    }
    let (_typing_guard, mut typing_rx) = sdk_room.subscribe_to_typing_notifications();
    // Membres : ceux du store tout de suite, puis la liste complète demandée au serveur en tâche de fond.
    let mut members = joined_members(&sdk_room).await;
    publish(TimelineUpdate::Members { room: room.clone(), members: members.clone() });
    let (members_tx, mut members_rx) = tokio::sync::mpsc::unbounded_channel();
    {
        let (sdk_room, members_tx) = (sdk_room.clone(), members_tx.clone());
        background.spawn(async move {
            // Échec : on garde les membres du store.
            if sdk_room.sync_members().await.is_ok() {
                let _ = members_tx.send(());
            }
        });
    }
    let mut changes_seen = 0;

    let (initial, stream) = timeline.subscribe().await;
    let mut stream = Box::pin(stream);
    emit!(initial, None);

    match timeline.paginate_backwards(PAGE_SIZE).await {
        Ok(hit_start) => emit!(timeline.items().await, Some(hit_start)),
        Err(err) => fail(MatrixError::Other(err.to_string()).to_string()),
    }

    loop {
        tokio::select! {
            batch = stream.next() => {
                if batch.is_none() {
                    return fail("Timeline interrompue.".to_owned());
                }
                let items = timeline.items().await;
                let changes = membership_changes(items.iter());
                if changes != changes_seen {
                    changes_seen = changes;
                    let _ = members_tx.send(());
                }
                emit!(items, None);
            }
            Some(()) = members_rx.recv() => {
                let current = joined_members(&sdk_room).await;
                if current != members {
                    members = current;
                    publish(TimelineUpdate::Members { room: room.clone(), members: members.clone() });
                }
            }
            Some((key, payload)) = media_rx.recv() => {
                publish(TimelineUpdate::Media { room: room.clone(), key, payload });
            }
            typing = typing_rx.recv() => match typing {
                Ok(users) => publish(TimelineUpdate::Typing {
                    room: room.clone(),
                    users: users.iter().map(|user| localpart(user.as_str()).to_owned()).collect(),
                }),
                // Retard : on attend la prochaine notification, qui contient l'état complet.
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {}
            },
            command = commands.recv() => match command {
                Some(TimelineCommand::Edit { event_id, body }) => {
                    let result = match <&SdkEventId>::try_from(event_id.as_str()) {
                        Ok(id) => {
                            let content =
                                EditedContent::RoomMessage(outgoing_content(&body, &members, own_user.as_deref()));
                            timeline
                                .edit(&TimelineEventItemId::EventId(id.to_owned()), content)
                                .await
                                .map_err(|err| err.to_string())
                        }
                        Err(_) => Err("identifiant de message invalide".to_owned()),
                    };
                    if let Err(err) = result {
                        edit_failed(event_id, body, format!("Modification impossible : {err}"));
                    }
                }
                Some(TimelineCommand::Redact { event_id }) => {
                    let result = match <&SdkEventId>::try_from(event_id.as_str()) {
                        Ok(id) => timeline
                            .redact(&TimelineEventItemId::EventId(id.to_owned()), None)
                            .await
                            .map_err(|err| err.to_string()),
                        Err(_) => Err("identifiant de message invalide".to_owned()),
                    };
                    if let Err(err) = result {
                        delete_failed(event_id, format!("Suppression impossible : {err}"));
                    }
                }
                Some(TimelineCommand::ToggleReaction { event_id, key }) => {
                    // Le SDK sérialise les envois et décide ajout/retrait ; l'état revient par le flux.
                    let result = match <&SdkEventId>::try_from(event_id.as_str()) {
                        Ok(id) => timeline
                            .toggle_reaction(&TimelineEventItemId::EventId(id.to_owned()), &key)
                            .await
                            .map(|_| ())
                            .map_err(|err| err.to_string()),
                        Err(_) => Err("identifiant de message invalide".to_owned()),
                    };
                    if let Err(err) = result {
                        reaction_failed(event_id, key, format!("Réaction impossible : {err}"));
                    }
                }
                Some(TimelineCommand::SendAttachment(path)) => {
                    let shown = path.to_string_lossy().into_owned();
                    match prepare_attachment(&path).await {
                        Ok(prepared) => {
                            let config = AttachmentConfig { info: Some(attachment_info(&prepared)), ..Default::default() };
                            let sent = timeline.send_attachment(path.clone(), prepared.mime, config).await;
                            if let Err(err) = sent {
                                attach_failed(shown, format!("Envoi de la pièce jointe impossible : {err}"));
                            }
                        }
                        Err(message) => attach_failed(shown, message),
                    }
                }
                Some(TimelineCommand::MarkRead) => {
                    // Un accusé de lecture raté n'a pas de conséquence visible : le prochain essai suivra.
                    let _ = timeline.mark_as_read(ReceiptType::Read).await;
                }
                Some(TimelineCommand::Typing(typing)) => {
                    // Une notice de frappe ratée n'est pas fatale, mais elle n'est plus avalée en silence.
                    if let Err(err) = send_typing(&client, &sdk_room, typing).await {
                        eprintln!("waifu-desktop : notice de frappe ({typing}) non envoyée : {err}");
                    }
                }
                None => return,
                Some(TimelineCommand::SendText(body)) => {
                    // La file d'envoi du SDK chiffre si besoin ; l'écho local arrive par le flux.
                    let content = RoomMessageEventContent::from(outgoing_content(&body, &members, own_user.as_deref()));
                    if let Err(err) = timeline.send(content.into()).await {
                        send_failed(body, format!("Envoi impossible : {err}"));
                    }
                }
                Some(TimelineCommand::Reply { event_id, body }) => {
                    let content = outgoing_content(&body, &members, own_user.as_deref());
                    if let Err(err) = send_reply(&timeline, &event_id, content).await {
                        reply_failed(event_id, body, format!("Réponse impossible : {err}"));
                    }
                }
                Some(TimelineCommand::LoadOlder) => {
                    match timeline.paginate_backwards(PAGE_SIZE).await {
                        Ok(hit_start) => {
                            emit!(timeline.items().await, Some(hit_start));
                        }
                        Err(err) => fail(MatrixError::Other(err.to_string()).to_string()),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use chrono::{FixedOffset, Utc};
    use matrix_sdk::ruma::events::room::message::ReplacementMetadata;

    use super::*;

    /// PNG minimal en mémoire : signature + chunk IHDR (l'en-tête suffit, rien n'est décodé).
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R'];
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend([8, 2, 0, 0, 0, 0, 0, 0, 0]); // profondeur, type, compression, filtre, entrelacement, CRC
        bytes
    }

    fn write_temp(name: &str, bytes: &[u8]) -> (tempfile::TempDir, std::path::PathBuf) {
        let dir = tempfile::tempdir().expect("dossier temporaire");
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).expect("écriture");
        (dir, path)
    }

    #[test]
    fn image_dimensions_are_read_from_the_png_header() {
        let (_dir, path) = write_temp("a.png", &png_header(8, 4));
        assert_eq!(image_dimensions(&path), Some((8, 4)));
    }

    #[test]
    fn unreadable_image_headers_give_no_dimensions() {
        let (_dir, path) = write_temp("b.png", b"ceci n'est pas une image");
        assert_eq!(image_dimensions(&path), None);
        assert_eq!(image_dimensions(std::path::Path::new("/inexistant/c.png")), None);
    }

    #[tokio::test]
    async fn prepare_attachment_reports_mime_size_and_dimensions_of_an_image() {
        let bytes = png_header(8, 4);
        let (_dir, path) = write_temp("d.png", &bytes);
        let prepared = prepare_attachment(&path).await.expect("fichier valide");
        assert_eq!(prepared, PreparedAttachment { mime: mime::IMAGE_PNG, size: bytes.len() as u64, dimensions: Some((8, 4)) });
    }

    #[tokio::test]
    async fn an_image_with_a_broken_header_is_still_sent_with_its_size_only() {
        let (_dir, path) = write_temp("e.png", b"pas un png");
        let prepared = prepare_attachment(&path).await.expect("l'envoi n'est pas bloqué");
        assert_eq!((prepared.size, prepared.dimensions), (10, None));
        match attachment_info(&prepared) {
            AttachmentInfo::Image(info) => {
                assert_eq!(info.size.map(u64::from), Some(10));
                assert_eq!((info.width, info.height), (None, None), "aucune dimension inventée");
            }
            other => panic!("attendu une image, obtenu {other:?}"),
        }
    }

    #[tokio::test]
    async fn prepare_attachment_still_refuses_what_check_upload_refuses() {
        assert!(prepare_attachment(std::path::Path::new("/inexistant/f.png")).await.is_err());
        let dir = tempfile::tempdir().expect("dossier temporaire");
        assert!(prepare_attachment(dir.path()).await.is_err(), "un dossier n'est pas un fichier");
    }

    #[test]
    fn the_info_header_follows_the_mime_type_and_never_invents_a_field() {
        let prepared = |mime: mime::Mime, dimensions| PreparedAttachment { mime, size: 1234, dimensions };
        let size = |value: Option<matrix_sdk::ruma::UInt>| value.map(u64::from);
        let dim = |value: Option<matrix_sdk::ruma::UInt>| value.map(u64::from);

        match attachment_info(&prepared(mime::IMAGE_PNG, Some((8, 4)))) {
            AttachmentInfo::Image(i) => assert_eq!((size(i.size), dim(i.width), dim(i.height)), (Some(1234), Some(8), Some(4))),
            other => panic!("image attendue : {other:?}"),
        }
        // Vidéo : taille seulement (dimensions et durée inconnues, jamais déduites).
        match attachment_info(&prepared("video/mp4".parse().expect("mime"), Some((8, 4)))) {
            AttachmentInfo::Video(i) => {
                assert_eq!((size(i.size), dim(i.width), dim(i.height), i.duration), (Some(1234), None, None, None));
            }
            other => panic!("vidéo attendue : {other:?}"),
        }
        match attachment_info(&prepared("audio/ogg".parse().expect("mime"), None)) {
            AttachmentInfo::Audio(i) => assert_eq!((size(i.size), i.duration), (Some(1234), None)),
            other => panic!("audio attendu : {other:?}"),
        }
        match attachment_info(&prepared(mime::APPLICATION_OCTET_STREAM, None)) {
            AttachmentInfo::File(i) => assert_eq!(size(i.size), Some(1234)),
            other => panic!("fichier attendu : {other:?}"),
        }
    }

    #[test]
    fn time_label_uses_the_given_zone() {
        // 2026-11-15 13:05:00 UTC
        let ts = 1_794_747_900_000;
        assert_eq!(format_time_label(ts, &Utc), "13:05");
        let paris = FixedOffset::east_opt(3600).expect("offset");
        assert_eq!(format_time_label(ts, &paris), "14:05");
    }

    #[test]
    fn time_label_is_empty_when_out_of_range() {
        assert_eq!(format_time_label(u64::MAX, &Utc), "");
    }

    fn user(id: &str) -> matrix_sdk::ruma::OwnedUserId {
        SdkUserId::parse(id).expect("identifiant de test valide")
    }

    #[test]
    fn a_message_seen_only_by_me_and_its_sender_has_no_readers() {
        let (alice, bob) = (user("@alice:localhost"), user("@bob:localhost"));
        // Chez bob : message d'alice, reçus {alice (expéditrice), bob (moi)}.
        assert_eq!(readers([&*alice, &*bob], &alice, Some(&bob)), Vec::<String>::new());
    }

    #[test]
    fn a_third_party_is_the_only_reader_listed() {
        let (alice, bob, carol) = (user("@alice:localhost"), user("@bob:localhost"), user("@carol:localhost"));
        assert_eq!(readers([&*alice, &*bob, &*carol], &alice, Some(&bob)), ["carol"]);
    }

    #[test]
    fn my_own_message_lists_the_others_who_read_it() {
        let (alice, bob) = (user("@alice:localhost"), user("@bob:localhost"));
        // Message de bob (moi), accusés {bob, alice} : alice l'a lu.
        assert_eq!(readers([&*bob, &*alice], &bob, Some(&bob)), ["alice"]);
        // Sans identifiant « moi » connu, l'expéditeur reste exclu.
        assert_eq!(readers([&*bob, &*alice], &bob, None), ["alice"]);
    }

    #[test]
    fn readers_are_sorted_for_a_stable_display() {
        let (alice, bob, carol, dave) = (user("@alice:localhost"), user("@bob:localhost"), user("@carol:localhost"), user("@dave:localhost"));
        assert_eq!(readers([&*dave, &*carol, &*bob], &alice, Some(&alice)), ["bob", "carol", "dave"]);
    }

    #[test]
    fn typing_requests_carry_an_explicit_state_and_a_short_server_timeout() {
        let room = matrix_sdk::ruma::OwnedRoomId::try_from("!r:localhost").expect("salon valide");
        let start = typing_request(user("@bob:localhost"), room.clone(), true);
        match start.state {
            Typing::Yes(info) => assert_eq!(info.timeout, TYPING_SERVER_TIMEOUT),
            Typing::No => panic!("une frappe active doit être `Yes`"),
        }
        let stop = typing_request(user("@bob:localhost"), room, false);
        assert!(matches!(stop.state, Typing::No), "l'arrêt est un `m.typing: false` explicite");
    }

    fn info() -> matrix_sdk_ui::timeline::ReactionInfo {
        matrix_sdk_ui::timeline::ReactionInfo {
            timestamp: matrix_sdk::ruma::MilliSecondsSinceUnixEpoch(matrix_sdk::ruma::UInt::from(1_u32)),
            send_state: None,
        }
    }

    fn reactions(entries: &[(&str, &[&str])]) -> ReactionsByKeyBySender {
        let mut map = ReactionsByKeyBySender::default();
        for (key, senders) in entries {
            let by_sender = map.entry((*key).to_owned()).or_default();
            for sender in *senders {
                by_sender.insert(user(sender), info());
            }
        }
        map
    }

    #[test]
    fn sdk_reactions_become_one_entry_per_key_with_count_ownership_and_stable_order() {
        let sdk = reactions(&[
            ("👍", &["@alice:localhost", "@bob:localhost"]),
            ("🎉", &["@carol:localhost"]),
            ("❤️", &["@bob:localhost"]),
        ]);
        let me = user("@bob:localhost");
        let vms = reactions_vm(&sdk, Some(&me));
        assert_eq!(
            vms,
            vec![
                ReactionVm { key: "👍".into(), count: 2, reacted_by_me: true, senders: vec!["alice".into(), "bob".into()] },
                ReactionVm { key: "🎉".into(), count: 1, reacted_by_me: false, senders: vec!["carol".into()] },
                ReactionVm { key: "❤️".into(), count: 1, reacted_by_me: true, senders: vec!["bob".into()] },
            ],
            "ordre d'insertion des clés conservé, compte = nombre d'expéditeurs"
        );
        assert_eq!(reactions_vm(&sdk, Some(&me)), vms, "le mapping est déterministe");
        assert!(reactions_vm(&sdk, None).iter().all(|r| !r.reacted_by_me), "sans identité : jamais « la mienne »");
    }

    #[test]
    fn no_reaction_and_empty_keys_give_no_chip() {
        assert!(reactions_vm(&ReactionsByKeyBySender::default(), None).is_empty());
        let mut sdk = ReactionsByKeyBySender::default();
        sdk.entry("👍".to_owned()).or_default();
        assert!(reactions_vm(&sdk, None).is_empty());
    }

    #[test]
    fn localpart_strips_sigil_and_server() {
        assert_eq!(localpart("@alice:example.org"), "alice");
        assert_eq!(localpart("alice"), "alice");
    }

    /// Contenu brut tel qu'Element l'envoie : `body` = légende, `filename` = fichier.
    fn element_media(msgtype: &str, body: &str, filename: Option<&str>) -> MessageType {
        let mut json = serde_json::json!({
            "msgtype": msgtype,
            "body": body,
            "url": "mxc://localhost/abc",
            "info": { "mimetype": "image/png", "size": 2048, "w": 800, "h": 600 },
        });
        if let Some(filename) = filename {
            json["filename"] = filename.into();
        }
        serde_json::from_value::<RoomMessageEventContent>(json).expect("contenu m.room.message").msgtype
    }

    #[test]
    fn an_element_image_with_a_caption_keeps_both_the_caption_and_the_media() {
        let mut requests = Vec::new();
        let message = element_media("m.image", "Regarde ce chat", Some("chat.png"));
        let (body, media) = message_content(&message, &mut requests);
        let media = media.expect("média");
        assert_eq!((media.kind, media.filename.as_str()), (MediaKind::Image, "chat.png"));
        assert_eq!((media.width, media.height, media.size), (Some(800), Some(600), Some(2048)));
        assert_eq!(requests.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(), ["mxc://localhost/abc"]);
        assert_eq!(body, "Regarde ce chat", "la légende n'est pas écrasée par le nom de fichier");
    }

    #[test]
    fn every_media_kind_keeps_its_caption() {
        for msgtype in ["m.file", "m.audio", "m.video"] {
            let (body, media) = message_content(&element_media(msgtype, "légende", Some("piece.bin")), &mut Vec::new());
            assert_eq!((body.as_str(), media.expect("média").filename.as_str()), ("légende", "piece.bin"), "{msgtype}");
        }
    }

    #[test]
    fn a_media_without_a_caption_has_its_filename_as_body() {
        for filename in [None, Some("chat.png")] {
            let (body, media) = message_content(&element_media("m.image", "chat.png", filename), &mut Vec::new());
            assert_eq!((body.as_str(), media.expect("média").filename.as_str()), ("chat.png", "chat.png"));
        }
    }

    fn members() -> Vec<MemberVm> {
        [("@alice:localhost", "Alice <3"), ("@bob:localhost", "Bob")]
            .map(|(user_id, name)| MemberVm { user_id: user_id.into(), name: name.into() })
            .into()
    }

    fn sent_json(text: &str, own: &str) -> serde_json::Value {
        serde_json::to_value(outgoing_content(text, &members(), Some(&user(own)))).expect("json")
    }

    #[test]
    fn a_mention_is_sent_with_the_full_id_a_matrix_to_link_and_the_user_to_notify() {
        assert_eq!(
            sent_json("Salut @alice, 1 < 2\n& voilà", "@bob:localhost"),
            serde_json::json!({
                "msgtype": "m.text",
                "body": "Salut @alice:localhost, 1 < 2\n& voilà",
                "format": "org.matrix.custom.html",
                "formatted_body": "Salut <a href=\"https://matrix.to/#/@alice:localhost\">Alice &lt;3</a>, 1 &lt; 2<br>&amp; voilà",
                "m.mentions": { "user_ids": ["@alice:localhost"] },
            })
        );
    }

    #[test]
    fn editing_a_sent_mention_does_not_expand_it_twice() {
        let first = sent_json("@alice et @bob", "@carol:localhost");
        assert_eq!(first["m.mentions"]["user_ids"], serde_json::json!(["@alice:localhost", "@bob:localhost"]));
        assert_eq!(sent_json(first["body"].as_str().expect("body"), "@carol:localhost"), first);
    }

    #[test]
    fn a_text_without_mention_stays_plain_and_i_never_notify_myself() {
        assert_eq!(
            sent_json("a@alice.org <b> @inconnu", "@bob:localhost"),
            serde_json::json!({ "msgtype": "m.text", "body": "a@alice.org <b> @inconnu" })
        );
        let mine = sent_json("@bob", "@bob:localhost");
        assert!(mine["formatted_body"].is_string());
        assert_eq!(mine["m.mentions"], serde_json::json!({}));
    }

    /// Même construction que le SDK (`Room::make_reply_event`), qui exige un salon réel : la forme sur le fil est celle que
    /// lisent Element et le client web, `m.relates_to` → `m.in_reply_to` → `event_id`.
    #[test]
    fn a_reply_carries_the_in_reply_to_relation_and_keeps_the_mentions() {
        use matrix_sdk::ruma::events::room::message::{ForwardThread, ReplyMetadata};
        let (target, carol) = (SdkEventId::parse("$cible").expect("id"), user("@carol:localhost"));
        let content = outgoing_content("@alice oui", &members(), Some(&user("@bob:localhost"))).make_reply_to(
            ReplyMetadata::new(&target, &carol, None),
            ForwardThread::Yes,
            AddMentions::Yes,
        );
        let json = serde_json::to_value(content).expect("json");
        assert_eq!(json["m.relates_to"], serde_json::json!({ "m.in_reply_to": { "event_id": "$cible" } }));
        assert_eq!(json["m.mentions"]["user_ids"], serde_json::json!(["@alice:localhost", "@carol:localhost"]));
        assert_eq!(json["body"], "@alice:localhost oui", "pas de citation recopiée dans le corps");
    }

    #[test]
    fn an_unloaded_quote_keeps_only_its_target() {
        let details = InReplyToDetails { event_id: SdkEventId::parse("$cible").expect("id"), event: TimelineDetails::Unavailable };
        assert_eq!(reply_vm(&details), ReplyVm { event_id: EventId::from("$cible"), sender_name: None, body: None });
    }

    #[test]
    fn the_thread_fallback_is_not_a_reply() {
        let json = |relation: serde_json::Value| serde_json::json!({ "content": { "m.relates_to": relation } });
        assert!(is_genuine_reply(false, None), "hors fil");
        assert!(is_genuine_reply(true, Some(&json(serde_json::json!({ "is_falling_back": false })))));
        assert!(!is_genuine_reply(true, Some(&json(serde_json::json!({ "is_falling_back": true })))));
        assert!(!is_genuine_reply(true, Some(&json(serde_json::json!({})))), "absent : repli, comme le client web");
        assert!(is_genuine_reply(true, None), "écho local : seule une vraie réponse part d'ici dans un fil");
    }

    #[test]
    fn a_formatted_message_is_sent_with_its_source_as_body_and_our_html() {
        assert_eq!(
            serde_json::to_value(outgoing_content("**gras** <b>\n- a", &[], None)).expect("json"),
            serde_json::json!({
                "msgtype": "m.text",
                "body": "**gras** <b>\n- a",
                "format": "org.matrix.custom.html",
                "formatted_body": "<p><strong>gras</strong> &lt;b&gt;</p><ul><li>a</li></ul>",
            })
        );
    }

    #[test]
    fn a_mention_and_markdown_are_sent_together_but_code_mentions_nobody() {
        assert_eq!(
            sent_json("**@alice** `@bob`", "@carol:localhost"),
            serde_json::json!({
                "msgtype": "m.text",
                "body": "**@alice:localhost** `@bob`",
                "format": "org.matrix.custom.html",
                "formatted_body": "<a href=\"https://matrix.to/#/@alice:localhost\"><strong>Alice &lt;3</strong></a> <code>@bob</code>",
                "m.mentions": { "user_ids": ["@alice:localhost"] },
            })
        );
    }

    #[test]
    fn a_plain_message_is_sent_as_before() {
        assert_eq!(
            serde_json::to_value(outgoing_content("bonjour <b> à\ntous", &[], None)).expect("json"),
            serde_json::json!({ "msgtype": "m.text", "body": "bonjour <b> à\ntous" })
        );
    }

    #[test]
    fn an_edit_carries_the_html_in_its_new_content() {
        let target = SdkEventId::parse("$cible").expect("id");
        let content = outgoing_content("*neuf*", &[], None).make_replacement(ReplacementMetadata::new(target, None));
        let json = serde_json::to_value(content).expect("json");
        assert_eq!(json["m.new_content"]["body"], "*neuf*");
        assert_eq!(json["m.new_content"]["formatted_body"], "<em>neuf</em>");
        assert_eq!(json["m.relates_to"]["rel_type"], "m.replace");
    }
}
