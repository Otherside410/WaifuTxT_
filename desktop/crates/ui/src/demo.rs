//! Données factices du mode `--demo-ui` : aucune connexion, mêmes types que le flux réel.

use domain::{
    EventId, EventState, EventVm, MediaKind, MediaPayload, MediaStatus, MediaVm, MemberVm, ReplyVm, ThreadBadge, ThreadVm, ThreadsUpdate, PinnedContent, PinnedVm, PinsUpdate, RoomId,
    RoomKind, RoomVm, UNDECRYPTABLE_PLACEHOLDER, DeviceVm, ImageBytes, InviteVm, MemberCardVm, MemberRole, MembersStatus, MembersUpdate, Presence,
    ProfileCommand, ProfileUpdate, ProfileVm, RoomMemberVm, SasEmoji, UserId, VerificationPeer, VerificationStage, VerificationVm,
};

/// Taille d'une page de la timeline de démonstration.
pub const DEMO_PAGE: usize = 50;
/// Nombre de messages du salon « général » de démonstration.
pub const DEMO_MESSAGES: usize = 200;
/// Rang (0 = plus ancien) du message indéchiffrable de démonstration.
pub const DEMO_UNDECRYPTABLE_AT: usize = DEMO_MESSAGES - 3;

pub const SPACE_ID: &str = "!demo-space:demo";
pub const ROOM_ID: &str = "!demo-room:demo";
pub const DM_ID: &str = "!demo-dm:demo";

/// Salons factices : un espace, un salon, un DM.
pub fn demo_rooms() -> Vec<RoomVm> {
    let room =
        |id: &str, name: &str, kind, unread| RoomVm::new(RoomId::from(id), name, kind, unread);
    vec![
        room(SPACE_ID, "Démo Serveur", RoomKind::Space, 0),
        room(ROOM_ID, "général", RoomKind::Room, 3),
        room(DM_ID, "Alice Demo", RoomKind::Dm, 1),
    ]
}

/// Salons rangés, pour la démonstration de la gestion : « général » et un sous-espace dans l'espace, deux invitations.
pub fn demo_organized_rooms() -> Vec<RoomVm> {
    let mut rooms = demo_rooms();
    let extra = [
        ("!demo-sub:demo", "Projets", RoomKind::Space, 0),
        ("!demo-design:demo", "design", RoomKind::Room, 12),
        ("!demo-alone:demo", "Voisins", RoomKind::Room, 0),
        ("!demo-invite:demo", "annonces", RoomKind::Room, 0),
        ("!demo-invite-dm:demo", "Bob Demo", RoomKind::Dm, 0),
    ];
    rooms.extend(extra.map(|(id, name, kind, unread)| RoomVm::new(RoomId::from(id), name, kind, unread)));
    rooms[0].children = ["!demo-sub:demo", ROOM_ID, "!demo-invite:demo"].map(RoomId::from).into();
    rooms[3].children = vec![RoomId::from("!demo-design:demo")];
    (rooms[0].can_rename, rooms[0].can_add_rooms, rooms[1].can_rename) = (true, true, true);
    for room in &mut rooms[6..] {
        room.invite = Some(InviteVm { inviter: Some("Bob Demo".to_owned()) });
    }
    rooms
}

/// Vérification factice, à l'étape de la comparaison.
pub fn demo_verification() -> VerificationVm {
    let emojis = [("🐧", "Penguin"), ("🎸", "Guitar"), ("🍄", "Mushroom"), ("🚀", "Rocket"), ("🔑", "Key"), ("🌙", "Moon"), ("☎️", "Telephone")];
    VerificationVm {
        flow: "demo".to_owned(),
        peer: VerificationPeer { user_id: DEMO_ME.to_owned(), device: Some("Element (DEMODEMO)".to_owned()), own: true },
        stage: VerificationStage::Compare {
            emojis: emojis.map(|(symbol, name)| SasEmoji::new(symbol, name)).into(),
            decimals: (1234, 5678, 9012),
        },
    }
}

/// `mxc://` de la photo de démonstration d'Alice ; ses octets sont fournis par [`demo_avatar_payload`], jamais téléchargés.
pub const DEMO_AVATAR_MXC: &str = "mxc://demo/alice";

/// Octets (BMP généré) de la photo d'Alice : carré de dégradé, pour que le rendu rond se mesure aux coins.
pub fn demo_avatar_payload() -> (String, MediaPayload) {
    (domain::avatar_key(DEMO_AVATAR_MXC), MediaPayload::Ready(std::sync::Arc::new(gradient_bmp(64, 64))))
}

/// Réponse factice à une commande de profil : la lecture montre un compte inventé, rien n'est modifiable.
pub fn demo_profile(command: &ProfileCommand) -> Result<ProfileUpdate, String> {
    let device = |id: &str, name: &str, last_seen: &str, current| DeviceVm {
        id: id.to_owned(),
        name: name.to_owned(),
        last_seen: Some(last_seen.to_owned()),
        current,
    };
    let image = |width, height| Some(ImageBytes(std::sync::Arc::new(gradient_bmp(width, height))));
    match command {
        ProfileCommand::Load => Ok(ProfileUpdate::Loaded(ProfileVm {
            display_name: "Moi (démo)".to_owned(),
            bio: "Profil de démonstration.".to_owned(),
            status: "En train de tester".to_owned(),
            presence: Presence::Online,
            avatar: image(64, 64),
            banner: image(96, 24),
        })),
        ProfileCommand::LoadDevices => Ok(ProfileUpdate::Devices(vec![
            device("DEMONATIF", "WaifuChat (natif)", "24/12/2026 à 10:00", true),
            device("DEMOWEB", "WaifuChat sur Firefox", "23/12/2026 à 21:30 · 192.0.2.10", false),
        ])),
        _ => Err("Mode démonstration : aucune connexion.".to_owned()),
    }
}

/// Identifiants Matrix des membres de la démo (clés de la présence).
pub const DEMO_ALICE: &str = "@alice:demo";
pub const DEMO_BOB: &str = "@bob:demo";
pub const DEMO_ME: &str = "@moi:demo";

/// Membres factices du salon : un par rôle, et une personne qui n'a jamais écrit.
pub fn demo_member_panel(room: &RoomId) -> MembersUpdate {
    let member = |id: &str, name: &str, avatar: Option<&str>, role| RoomMemberVm {
        user_id: UserId::from(id),
        name: name.to_owned(),
        avatar: avatar.map(str::to_owned),
        role,
    };
    MembersUpdate::List {
        room: room.clone(),
        members: vec![
            member(DEMO_ALICE, "Alice Demo", Some(DEMO_AVATAR_MXC), MemberRole::Admin),
            member(DEMO_BOB, "Bob Demo", None, MemberRole::Moderator),
            member(DEMO_ME, "Moi (démo)", None, MemberRole::Member),
            member("@carol:demo", "Carol Silencieuse", None, MemberRole::Member),
        ],
        presences: vec![(UserId::from(DEMO_ALICE), Presence::Online), (UserId::from(DEMO_ME), Presence::Online)],
        status: MembersStatus::Complete,
    }
}

pub fn demo_member_card() -> MemberCardVm {
    MemberCardVm {
        status: Some("En démonstration".to_owned()),
        bio: Some("Profil inventé, aucun serveur contacté.".to_owned()),
        banner: Some(std::sync::Arc::new(gradient_bmp(96, 24))),
    }
}

/// Seul le message direct avec Alice existe dans la démonstration.
pub fn demo_direct(user: &UserId) -> Result<RoomId, String> {
    if user.as_str() == DEMO_ALICE { Ok(RoomId::from(DM_ID)) } else { Err("Mode démonstration : aucune connexion.".to_owned()) }
}

/// Rang du message qui est l'origine du fil de démonstration.
const DEMO_THREAD_AT: usize = DEMO_MESSAGES - 4;

fn demo_thread_badge() -> ThreadBadge {
    ThreadBadge { replies: 3, latest_sender: Some("Moi (démo)".to_owned()) }
}

pub fn demo_thread_badges() -> Vec<(EventId, ThreadBadge)> {
    demo_event(DEMO_THREAD_AT).event_id.map(|root| (root, demo_thread_badge())).into_iter().collect()
}

/// Messages du fil `root` : trois réponses pour celui de la démonstration, aucune pour un message sans fil.
pub fn demo_thread(root: &EventId) -> Vec<EventVm> {
    let answers = ["Bonne idée, continuons ici.", "Je relis et je te dis.", "Merci à tous les deux !"];
    let found = (0..DEMO_MESSAGES).map(demo_event).find(|event| event.event_id.as_ref() == Some(root));
    let is_demo_thread = demo_thread_badges().iter().any(|(id, _)| id == root);
    let answers = answers.iter().enumerate().filter(|_| is_demo_thread).map(|(n, body)| EventVm {
        id: EventId::from(format!("$demo-fil-{n}").as_str()),
        event_id: Some(EventId::from(format!("$demo-fil-ev-{n}").as_str())),
        body: (*body).to_owned(),
        // Alice, Bob, puis moi, après tous les messages du salon.
        ..demo_event(DEMO_MESSAGES + 1 + n)
    });
    found.into_iter().chain(answers).collect()
}

/// Ma `n`-ième réponse, affichée aussitôt.
pub fn demo_thread_answer(n: u32, body: &str) -> EventVm {
    EventVm {
        id: EventId::from(format!("$demo-fil-envoi-{n}").as_str()),
        event_id: Some(EventId::from(format!("$demo-fil-envoi-ev-{n}").as_str())),
        body: body.to_owned(),
        ..demo_event(DEMO_MESSAGES + 3 + 4 * n as usize)
    }
}

pub fn demo_threads(room: &RoomId) -> ThreadsUpdate {
    let root = demo_event(DEMO_THREAD_AT);
    let threads = root.event_id.clone().map(|id| ThreadVm {
        root: id,
        sender_name: root.sender_name.clone(),
        preview: root.body.clone(),
        time_label: root.time_label.clone(),
        badge: demo_thread_badge(),
        latest_time_label: demo_event(DEMO_MESSAGES + 3).time_label,
        latest_preview: "Merci à tous les deux !".to_owned(),
        latest_ms: demo_event(DEMO_MESSAGES + 3).timestamp_ms,
    });
    ThreadsUpdate::List { room: room.clone(), threads: threads.into_iter().collect(), complete: true }
}

/// Épingles de démonstration : un message récent, un plus ancien que la première page, un introuvable.
pub fn demo_pins(room: &RoomId) -> [PinsUpdate; 2] {
    let pinned: Vec<EventId> =
        if room.as_str() == ROOM_ID { ["$demo-ev-0190", "$demo-ev-0100", "$demo-disparu"].map(EventId::from).into() } else { Vec::new() };
    let messages = demo_pinned_messages(&pinned);
    [PinsUpdate::State { room: room.clone(), pinned, can_pin: true }, PinsUpdate::Messages { room: room.clone(), messages }]
}

pub fn demo_pinned_messages(pinned: &[EventId]) -> Vec<PinnedVm> {
    let known = |id: &EventId| (0..DEMO_MESSAGES).map(demo_event).find(|event| event.event_id.as_ref() == Some(id));
    let line = |id: &EventId| {
        let event = known(id);
        PinnedVm {
            event_id: id.clone(),
            date_label: event.as_ref().map(|event| event.time_label.clone()).unwrap_or_default(),
            content: event.map_or(PinnedContent::Missing, |event| PinnedContent::Message(Box::new(event))),
        }
    };
    pinned.iter().map(line).collect()
}

fn demo_user_id(name: &str) -> &'static str {
    match name {
        "Alice Demo" => DEMO_ALICE,
        "Bob Demo" => DEMO_BOB,
        _ => DEMO_ME,
    }
}

/// Membres des salons de démonstration.
pub fn demo_members() -> Vec<MemberVm> {
    [(DEMO_ALICE, "Alice Demo"), (DEMO_BOB, "Bob Demo"), (DEMO_ME, "Moi (démo)")]
        .map(|(user_id, name)| MemberVm { user_id: user_id.to_owned(), name: name.to_owned() })
        .into()
}

/// Deux messages à la suite de la page : un lien, puis une réponse qui mentionne un membre.
pub fn reply_events() -> Vec<EventVm> {
    let question = EventVm {
        body: "La doc est ici : https://spec.matrix.org/latest/ (section « rich replies »)".to_owned(),
        ..demo_event(DEMO_MESSAGES)
    };
    let answer = EventVm {
        body: format!("Merci {DEMO_ALICE}, je lis ça avec @moi"),
        reply: question.event_id.clone().map(|event_id| ReplyVm { event_id, sender_name: None, body: None }),
        ..demo_event(DEMO_MESSAGES + 1)
    };
    vec![question, answer]
}

/// Message mis en forme de démonstration : un exemplaire de chaque bloc.
pub const DEMO_MARKDOWN: &str = "# Notes de version

Le rendu **gras**, *italique*, ~~barré~~ et `code` ; détails sur [la spécification](https://spec.matrix.org/latest/).

- une puce
- [x] une tâche faite
  1. un sous-élément numéroté

> Une citation,
> sur deux lignes.

| Langage | Coloré |
|---|---|
| Rust | oui |
| Inconnu | **non** |

```rust
// Salue `name`.
fn greet(name: &str) -> String {
    let count = 42;
    format!(\"Bonjour {name} ×{count}\")
}
```";

/// Deux messages mis en forme, à la suite de la page : l'un tient sur une ligne, l'autre non.
pub fn markdown_events() -> Vec<EventVm> {
    ["Réponse courte : **oui**, voir `README.md` et https://spec.matrix.org", DEMO_MARKDOWN]
        .into_iter()
        .enumerate()
        .map(|(n, body)| EventVm { body: body.to_owned(), blocks: domain::message_blocks(body), ..demo_event(DEMO_MESSAGES + n) })
        .collect()
}

fn demo_event(rank: usize) -> EventVm {
    // Un message sur quatre est de moi : ceux-là peuvent être modifiés ou supprimés.
    let own = rank % 4 == 3;
    let (name, initials) = if own {
        ("Moi (démo)", "MD")
    } else if rank.is_multiple_of(2) {
        ("Alice Demo", "AD")
    } else {
        ("Bob Demo", "BD")
    };
    let minutes = rank % (24 * 60);
    let undecryptable = rank == DEMO_UNDECRYPTABLE_AT;
    EventVm {
        id: EventId::from(format!("$demo-{rank:04}").as_str()),
        sender_name: name.to_owned(),
        sender_initials: initials.to_owned(),
        // Alice a une photo (octets injectés en mémoire par la démo) ; Bob et moi gardons le repli initiales.
        sender_avatar: (name == "Alice Demo").then(|| DEMO_AVATAR_MXC.to_owned()),
        sender_id: demo_user_id(name).to_owned(),
        timestamp_ms: 1_700_000_000_000 + rank as u64 * 60_000,
        time_label: format!("{:02}:{:02}", minutes / 60, minutes % 60),
        body: if undecryptable {
            UNDECRYPTABLE_PLACEHOLDER.to_owned()
        } else {
            format!("Message de démonstration n°{rank}")
        },
        state: if undecryptable { EventState::Indechiffrable } else { EventState::Normal },
        event_id: Some(EventId::from(format!("$demo-ev-{rank:04}").as_str())),
        is_own: own,
        edited: false,
        // Le dernier message a été lu par deux autres membres.
        read_by: if rank + 1 == DEMO_MESSAGES {
            vec!["alice".to_owned(), "bob".to_owned()]
        } else {
            Vec::new()
        },
        blocks: Vec::new(),
        media: None,
        reply: None,
        mentions: Vec::new(),
    }
}

/// Image BMP 24 bits générée à la volée (dégradé) : aucun fichier externe, aucun réseau.
pub fn gradient_bmp(width: u32, height: u32) -> Vec<u8> {
    let row = (width * 3).div_ceil(4) * 4;
    let image_size = row * height;
    let mut out = Vec::with_capacity(54 + image_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(54 + image_size).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&image_size.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    // Lignes de bas en haut, pixels en BGR.
    for y in (0..height).rev() {
        for x in 0..width {
            let red = (x * 255 / width.max(1)) as u8;
            let green = (y * 255 / height.max(1)) as u8;
            out.extend_from_slice(&[128, green, red]);
        }
        out.extend(std::iter::repeat_n(0u8, (row - width * 3) as usize));
    }
    out
}

fn media_event(
    n: usize,
    sender: &str,
    initials: &str,
    own: bool,
    state: EventState,
    media: MediaVm,
) -> EventVm {
    let ts = 1_700_000_000_000 + (DEMO_MESSAGES + n) as u64 * 60_000;
    let minutes = (DEMO_MESSAGES + n) % (24 * 60);
    EventVm {
        id: EventId::from(format!("$demo-media-{n}").as_str()),
        sender_name: sender.to_owned(),
        sender_initials: initials.to_owned(),
        sender_avatar: None,
        sender_id: demo_user_id(sender).to_owned(),
        timestamp_ms: ts,
        time_label: format!("{:02}:{:02}", minutes / 60, minutes % 60),
        body: media.filename.clone(),
        state,
        event_id: (state == EventState::Normal)
            .then(|| EventId::from(format!("$demo-media-ev-{n}").as_str())),
        is_own: own,
        edited: false,
        read_by: Vec::new(),
        blocks: Vec::new(),
        media: Some(media),
        reply: None,
        mentions: Vec::new(),
    }
}

fn media_vm(key: &str, kind: MediaKind, name: &str, size: u64, mime: &str) -> MediaVm {
    MediaVm {
        key: key.to_owned(),
        kind,
        filename: name.to_owned(),
        size: Some(size),
        mime: Some(mime.to_owned()),
        width: None,
        height: None,
        encrypted: false,
        status: MediaStatus::Available,
    }
}

/// Messages à médias du mode `--demo-media` et octets des images (générés, sans réseau) : deux images
/// (dont une annoncée en 4000×3000), un fichier, une image chiffrée non déchiffrable, un envoi en cours
/// et une pièce jointe en échec.
pub fn media_events() -> (Vec<EventVm>, Vec<(String, MediaPayload)>) {
    let landscape = gradient_bmp(96, 64);
    let huge = gradient_bmp(64, 48);
    let mut payloads = Vec::new();

    let mut first = media_vm("mxc://demo/paysage", MediaKind::Image, "paysage.bmp", landscape.len() as u64, "image/bmp");
    first.width = Some(96);
    first.height = Some(64);
    payloads.push((first.key.clone(), MediaPayload::Ready(std::sync::Arc::new(landscape))));

    let mut second = media_vm("mxc://demo/enorme", MediaKind::Image, "photo-4000x3000.bmp", 9_437_184, "image/bmp");
    second.width = Some(4000);
    second.height = Some(3000);
    payloads.push((second.key.clone(), MediaPayload::Ready(std::sync::Arc::new(huge))));

    let pdf = media_vm("mxc://demo/rapport", MediaKind::File, "rapport-trimestriel.pdf", 2_516_582, "application/pdf");

    let mut sealed = media_vm("mxc://demo/chiffree", MediaKind::Image, "chiffree.jpg", 340_000, "image/jpeg");
    sealed.width = Some(800);
    sealed.height = Some(600);
    sealed.encrypted = true;
    payloads.push((
        sealed.key.clone(),
        MediaPayload::Failed("DecryptorError: hash mismatch".to_owned()),
    ));

    let mut sending = media_vm("local://demo/video", MediaKind::Video, "video-longue.mp4", 31_457_280, "video/mp4");
    sending.status = MediaStatus::Uploading(Some(60));

    let mut lost = media_vm("local://demo/perdue", MediaKind::Image, "photo-perdue.png", 1_048_576, "image/png");
    lost.status = MediaStatus::UploadFailed("envoi échoué".to_owned());

    let events = vec![
        media_event(0, "Alice Demo", "AD", false, EventState::Normal, first),
        media_event(1, "Bob Demo", "BD", false, EventState::Normal, second),
        media_event(2, "Alice Demo", "AD", false, EventState::Normal, pdf),
        media_event(3, "Bob Demo", "BD", false, EventState::Normal, sealed),
        media_event(4, "Moi (démo)", "MD", true, EventState::Local, sending),
        media_event(5, "Moi (démo)", "MD", true, EventState::EchecEnvoi, lost),
    ];
    (events, payloads)
}

/// Historique complet d'un salon de démonstration (le DM et l'espace sont vides).
fn history(room: &RoomId) -> Vec<EventVm> {
    if room.as_str() == ROOM_ID {
        (0..DEMO_MESSAGES).map(demo_event).collect()
    } else {
        Vec::new()
    }
}

/// Dernière page du salon : `(événements, début atteint)`.
pub fn initial_page(room: &RoomId) -> (Vec<EventVm>, bool) {
    let all = history(room);
    let start = all.len().saturating_sub(DEMO_PAGE);
    (all[start..].to_vec(), start == 0)
}

/// Page précédant l'événement `oldest` (le plus ancien déjà chargé) : `(événements, début atteint)`.
pub fn older_page(room: &RoomId, oldest: &EventId) -> (Vec<EventVm>, bool) {
    let all = history(room);
    let end = all.iter().position(|e| &e.id == oldest).unwrap_or(0);
    let start = end.saturating_sub(DEMO_PAGE);
    (all[start..end].to_vec(), start == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_history_pages_cover_everything_without_overlap() {
        let room = RoomId::from(ROOM_ID);
        let (mut loaded, mut at_start) = initial_page(&room);
        assert_eq!(loaded.len(), DEMO_PAGE);
        while !at_start {
            let (page, start) = older_page(&room, &loaded[0].id);
            let mut merged = page;
            merged.extend(loaded);
            loaded = merged;
            at_start = start;
        }
        assert_eq!(loaded.len(), DEMO_MESSAGES);
        let mut ids: Vec<_> = loaded.iter().map(|e| e.id.as_str()).collect();
        ids.dedup();
        assert_eq!(ids.len(), DEMO_MESSAGES);
    }

    #[test]
    fn dm_and_space_are_empty() {
        for id in [DM_ID, SPACE_ID] {
            assert_eq!(initial_page(&RoomId::from(id)), (Vec::new(), true));
        }
    }
}
