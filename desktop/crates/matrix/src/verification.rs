//! Vérification par comparaison d'émojis (SAS), entrante et sortante.
//!
//! Une tâche Tokio par session : elle écoute les demandes reçues, suit **une** vérification à la fois (les suivantes attendent) et
//! publie chaque étape. Le SDK porte tout le protocole ; ici, on ne fait que relayer ses états et les réponses de l'utilisateur.

use std::collections::VecDeque;
use std::time::Duration;

use domain::{SasEmoji, UserId, VerificationCommand, VerificationPeer, VerificationStage, VerificationUpdate, VerificationVm};
use futures_util::stream::{self, BoxStream};
use futures_util::StreamExt;
use matrix_sdk::encryption::identities::RequestVerificationError;
use matrix_sdk::encryption::verification::{CancelInfo, SasState, SasVerification, Verification, VerificationRequest, VerificationRequestState};
use matrix_sdk::encryption::VerificationState;
use matrix_sdk::ruma::events::key::verification::cancel::CancelCode;
use matrix_sdk::ruma::events::key::verification::request::ToDeviceKeyVerificationRequestEvent;
use matrix_sdk::ruma::events::room::message::{MessageType, OriginalSyncRoomMessageEvent};
use matrix_sdk::ruma::{OwnedUserId, UserId as SdkUserId};
use matrix_sdk::Client;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::time::Instant;

use crate::error::MatrixError;

/// Une fois la demande acceptée, celui qui accepte lance la comparaison tout de suite ; celui qui a demandé ne le fait qu'après ce
/// délai, si l'autre ne l'a pas fait (Element attend alors un clic). Lancer des deux côtés à la fois est risqué : si l'échange de
/// l'autre arrive pendant qu'on crée le nôtre, le SDK 0.19.1 annule les deux (`VerificationCache::insert`).
const START_DELAY: Duration = Duration::from_secs(3);
const NO_COMMON_METHOD: &str = "L'autre appareil ne propose pas la comparaison d'émojis.";

/// Suit les vérifications jusqu'à ce que `commands` soit fermé. `publish` doit être non bloquant. La boucle de synchronisation
/// doit tourner : c'est elle qui reçoit les réponses de l'autre appareil.
pub async fn run_verifications(client: Client, mut commands: UnboundedReceiver<VerificationCommand>, publish: impl Fn(VerificationUpdate)) {
    let (incoming_tx, mut incoming) = unbounded_channel::<(OwnedUserId, String)>();
    let to_device = {
        let incoming = incoming_tx.clone();
        client.add_event_handler(move |event: ToDeviceKeyVerificationRequestEvent| {
            let _ = incoming.send((event.sender, event.content.transaction_id.to_string()));
            std::future::ready(())
        })
    };
    // Entre deux personnes, la demande est un message de leur salon direct.
    let in_room = client.add_event_handler(move |event: OriginalSyncRoomMessageEvent| {
        if matches!(event.content.msgtype, MessageType::VerificationRequest(_)) {
            let _ = incoming_tx.send((event.sender, event.event_id.to_string()));
        }
        std::future::ready(())
    });
    let _guards = (client.event_handler_drop_guard(to_device), client.event_handler_drop_guard(in_room));

    let mut trust = client.encryption().verification_state();
    let mut active: Option<Active> = None;
    let mut waiting: VecDeque<VerificationRequest> = VecDeque::new();
    loop {
        tokio::select! {
            Some(state) = trust.next() => publish(VerificationUpdate::Session(match state {
                VerificationState::Unknown => None,
                VerificationState::Verified => Some(true),
                VerificationState::Unverified => Some(false),
            })),
            Some((user, flow)) = incoming.recv() => {
                // Absente : demande périmée, ou destinée à quelqu'un d'autre dans ce salon.
                if let Some(request) = client.encryption().get_verification_request(&user, &flow).await {
                    if !request.we_started() {
                        waiting.push_back(request);
                    }
                }
            }
            Some(()) = changed(&mut active) => {}
            command = commands.recv() => match command {
                None => return,
                Some(command) => {
                    let started = match &command {
                        VerificationCommand::StartOwn => Some(None),
                        VerificationCommand::StartUser(user) => Some(Some(user)),
                        _ => None,
                    };
                    match started {
                        Some(_) if active.is_some() => {
                            publish(VerificationUpdate::Failed("Une vérification est déjà en cours.".to_owned()));
                        }
                        Some(user) => match start(&client, user).await {
                            Ok(request) => active = Some(Active::new(request)),
                            Err(message) => publish(VerificationUpdate::Failed(message)),
                        },
                        None => if let Some(active) = &mut active {
                            active.answer(&command).await;
                        }
                    }
                }
            }
        }
        // Publie l'étape atteinte ; une vérification terminée laisse la place à la suivante, si elle est encore valable.
        loop {
            if active.is_none() {
                active = std::iter::from_fn(|| waiting.pop_front()).find(is_pending).map(Active::new);
            }
            let Some(current) = &mut active else { break };
            if let Some(vm) = current.advance().await {
                let over = vm.stage.is_over();
                publish(VerificationUpdate::Progress(vm));
                if over {
                    active = None;
                    continue;
                }
            }
            break;
        }
    }
}

/// La demande attend-elle encore une réponse de cet appareil ?
fn is_pending(request: &VerificationRequest) -> bool {
    !request.is_passive() && !request.is_done() && !request.is_cancelled()
}

async fn changed(active: &mut Option<Active>) -> Option<()> {
    match active {
        Some(Active { changes, start_at: Some(start_at), .. }) => {
            tokio::time::timeout_at(*start_at, changes.next()).await.unwrap_or(Some(()))
        }
        Some(active) => active.changes.next().await,
        None => std::future::pending().await,
    }
}

/// Envoie une demande à mes autres appareils (`None`) ou à `user`.
async fn start(client: &Client, user: Option<&UserId>) -> Result<VerificationRequest, String> {
    let me = client.user_id().ok_or("Session sans identifiant utilisateur.")?;
    let user = match user {
        Some(user) => SdkUserId::parse(user.as_str()).map_err(|_| "Identifiant invalide : attendu @nom:serveur.".to_owned())?,
        None => me.to_owned(),
    };
    let encryption = client.encryption();
    let identity = encryption.request_user_identity(&user).await.map_err(readable)?;
    let own = user == *me;
    let Some(identity) = identity else {
        return Err(if own {
            "Ce compte n'a pas de signature croisée. Configure le chiffrement depuis Element (Sécurité et vie privée), puis réessaie.".to_owned()
        } else {
            format!("{user} est introuvable, ou n'a pas configuré la signature croisée.")
        });
    };
    if own && encryption.get_user_devices(me).await.map_err(readable)?.keys().count() < 2 {
        return Err("Aucun autre appareil n'est connecté à ce compte.".to_owned());
    }
    identity.request_verification().await.map_err(|err| match err {
        RequestVerificationError::Sdk(err) => readable(err),
        RequestVerificationError::RoomCreation(user) => format!("Impossible d'ouvrir une conversation avec {user} pour la vérification."),
    })
}

/// `MatrixError` lit un refus du serveur comme un mauvais mot de passe : sans rapport ici.
fn readable(err: matrix_sdk::Error) -> String {
    match MatrixError::from(err) {
        MatrixError::InvalidCredentials => "Le serveur a refusé la demande de vérification.".to_owned(),
        other => other.to_string(),
    }
}

struct Active {
    request: VerificationRequest,
    sas: Option<SasVerification>,
    changes: BoxStream<'static, ()>,
    device: Option<String>,
    /// Quand lancer la comparaison si l'autre côté ne l'a pas fait (voir [`START_DELAY`]).
    start_at: Option<Instant>,
    /// Échec d'une réponse envoyée : la vérification s'arrête là, quoi qu'en dise le SDK.
    failure: Option<String>,
    published: Option<VerificationStage>,
}

impl Active {
    fn new(request: VerificationRequest) -> Self {
        let changes = request.changes().map(|_| ()).boxed();
        Self { request, sas: None, changes, device: None, start_at: None, failure: None, published: None }
    }

    /// Réponse de l'utilisateur, ignorée si elle vise une autre vérification que celle-ci.
    async fn answer(&mut self, command: &VerificationCommand) {
        let flow = self.request.flow_id();
        let result = match (command, &self.sas) {
            (VerificationCommand::Accept(id), _) if id == flow => self.request.accept().await,
            (VerificationCommand::Confirm(id), Some(sas)) if id == flow => sas.confirm().await,
            (VerificationCommand::Mismatch(id), Some(sas)) if id == flow => sas.mismatch().await,
            (VerificationCommand::Cancel(id), Some(sas)) if id == flow => sas.cancel().await,
            (VerificationCommand::Cancel(id), None) if id == flow => self.request.cancel().await,
            _ => Ok(()),
        };
        if let Err(err) = result {
            self.failure = Some(readable(err));
        }
    }

    /// Fait avancer ce qui n'attend pas l'utilisateur, puis renvoie l'étape si elle a changé.
    async fn advance(&mut self) -> Option<VerificationVm> {
        let stage = self.stage().await;
        if self.published.as_ref() == Some(&stage) {
            return None;
        }
        self.published = Some(stage.clone());
        let peer = VerificationPeer {
            user_id: self.request.other_user_id().to_string(),
            device: self.device.clone(),
            own: self.request.is_self_verification(),
        };
        Some(VerificationVm { flow: self.request.flow_id().to_owned(), peer, stage })
    }

    async fn stage(&mut self) -> VerificationStage {
        if let Some(message) = &self.failure {
            return VerificationStage::Cancelled(message.clone());
        }
        if self.request.is_passive() {
            return VerificationStage::Cancelled("Un autre de tes appareils a répondu à cette demande.".to_owned());
        }
        // Au plus un tour de plus : `start_sas` fait passer la demande de `Ready` à `Transitioned`.
        loop {
            match self.request.state() {
                VerificationRequestState::Created { .. } => return VerificationStage::Waiting,
                VerificationRequestState::Requested { other_device_data, .. } => {
                    self.device = Some(device_label(other_device_data.display_name(), other_device_data.device_id().as_str()));
                    return VerificationStage::Requested;
                }
                VerificationRequestState::Ready { other_device_data, .. } => {
                    self.device = Some(device_label(other_device_data.display_name(), other_device_data.device_id().as_str()));
                    if self.request.we_started() {
                        let start_at = *self.start_at.get_or_insert_with(|| Instant::now() + START_DELAY);
                        if Instant::now() < start_at {
                            return VerificationStage::Waiting;
                        }
                    }
                    match self.request.start_sas().await {
                        Ok(Some(_)) => {}
                        Ok(None) => {
                            let _ = self.request.cancel().await;
                            return VerificationStage::Cancelled(NO_COMMON_METHOD.to_owned());
                        }
                        Err(err) => return VerificationStage::Cancelled(readable(err)),
                    }
                }
                VerificationRequestState::Transitioned { verification: Verification::SasV1(sas) } => return self.sas_stage(sas).await,
                VerificationRequestState::Transitioned { .. } => return VerificationStage::Cancelled(NO_COMMON_METHOD.to_owned()),
                VerificationRequestState::Done => return VerificationStage::Done,
                VerificationRequestState::Cancelled(info) => return VerificationStage::Cancelled(cancel_reason(&info)),
            }
        }
    }

    async fn sas_stage(&mut self, sas: SasVerification) -> VerificationStage {
        self.start_at = None;
        // Nouvel échange, ou celui de l'autre côté qui remplace le nôtre : c'est lui qu'il faut suivre.
        if self.sas.as_ref().is_none_or(|known| known.we_started() != sas.we_started()) {
            self.changes = stream::select(self.request.changes().map(|_| ()), sas.changes().map(|_| ())).boxed();
            self.sas = Some(sas.clone());
        }
        let device = sas.other_device();
        self.device = Some(device_label(device.display_name(), device.device_id().as_str()));
        match sas.state() {
            // L'autre côté a proposé l'échange ; l'utilisateur a déjà accepté la vérification.
            SasState::Started { .. } => match sas.accept().await {
                Ok(()) => VerificationStage::Waiting,
                Err(err) => VerificationStage::Cancelled(readable(err)),
            },
            SasState::KeysExchanged { emojis, decimals } => VerificationStage::Compare {
                emojis: emojis.iter().flat_map(|sas| &sas.emojis).map(|e| SasEmoji::new(e.symbol, e.description)).collect(),
                decimals,
            },
            SasState::Confirmed => VerificationStage::Confirmed,
            SasState::Done { .. } => VerificationStage::Done,
            SasState::Cancelled(info) => VerificationStage::Cancelled(cancel_reason(&info)),
            SasState::Created { .. } | SasState::Accepted { .. } => VerificationStage::Waiting,
        }
    }
}

/// Nom choisi par le propriétaire de l'appareil, toujours suivi de l'identifiant, que lui ne choisit pas.
fn device_label(name: Option<&str>, id: &str) -> String {
    match name.map(str::trim).filter(|name| !name.is_empty()) {
        Some(name) => format!("{name} ({id})"),
        None => id.to_owned(),
    }
}

fn cancel_reason(info: &CancelInfo) -> String {
    reason(info.cancel_code(), info.cancelled_by_us())
}

fn reason(code: &CancelCode, by_us: bool) -> String {
    match code {
        CancelCode::User if by_us => "Tu as annulé la vérification.",
        CancelCode::User => "L'autre appareil a annulé la vérification.",
        CancelCode::Timeout => "Délai dépassé sans réponse.",
        CancelCode::Accepted => "Un autre appareil a répondu à cette demande.",
        CancelCode::UnknownMethod => NO_COMMON_METHOD,
        CancelCode::MismatchedSas => {
            "Les émojis ne correspondent pas : quelqu'un s'est peut-être glissé entre les deux appareils. Ne fais pas confiance à cette session."
        }
        CancelCode::KeyMismatch | CancelCode::UserMismatch | CancelCode::MismatchedCommitment => {
            "Les clés échangées ne concordent pas : vérification refusée par sécurité."
        }
        _ => "La vérification a échoué (échange inattendu avec l'autre appareil).",
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use tokio::sync::mpsc::UnboundedSender;
    use tokio::task::JoinHandle;

    use super::*;
    use crate::client::resume;
    use crate::test_support::{seed_device, temp_dir, HomeServer};

    const ALICE: &str = "@alice:localhost";
    const BOB: &str = "@bob:localhost";

    /// Appareil complet : session, synchronisation et tâche de vérification, contre le faux serveur.
    struct TestDevice {
        client: Client,
        commands: UnboundedSender<VerificationCommand>,
        updates: UnboundedReceiver<VerificationUpdate>,
        tasks: Vec<JoinHandle<()>>,
        dir: PathBuf,
    }

    impl TestDevice {
        async fn start(server: &HomeServer, name: &str, user: &str, device: &str) -> Self {
            let dir = temp_dir(&format!("{name}-{device}"));
            seed_device(&dir, server.url(), user, device).await;
            let (client, _) = resume(&dir).await.expect("reprise").expect("session");
            let (commands, command_rx) = unbounded_channel();
            let (tx, updates) = unbounded_channel();
            let verifications = tokio::spawn(run_verifications(client.clone(), command_rx, move |update| {
                let _ = tx.send(update);
            }));
            let sync = tokio::spawn(crate::sync::run_sync(client.clone(), |_| {}));
            Self { client, commands, updates, tasks: vec![verifications, sync], dir }
        }

        fn send(&self, command: VerificationCommand) {
            self.commands.send(command).expect("tâche vivante");
        }

        async fn until<T>(&mut self, what: &str, pick: impl Fn(VerificationUpdate) -> Option<T>) -> T {
            let search = async {
                loop {
                    let update = self.updates.recv().await.expect("tâche terminée");
                    println!("[{what}] {update:?}");
                    if let Some(found) = pick(update) {
                        return found;
                    }
                }
            };
            tokio::time::timeout(Duration::from_secs(60), search).await.unwrap_or_else(|_| panic!("délai dépassé : {what}"))
        }

        async fn stage(&mut self, what: &str, wanted: impl Fn(&VerificationStage) -> bool) -> VerificationVm {
            self.until(what, |update| match update {
                VerificationUpdate::Progress(vm) if wanted(&vm.stage) => Some(vm),
                _ => None,
            })
            .await
        }

        async fn emojis(&mut self, what: &str) -> (String, Vec<SasEmoji>) {
            let vm = self.stage(what, |stage| matches!(stage, VerificationStage::Compare { .. })).await;
            let VerificationStage::Compare { emojis, .. } = vm.stage else { unreachable!() };
            (vm.flow, emojis)
        }

        fn stop(self) {
            self.tasks.iter().for_each(JoinHandle::abort);
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    async fn two_devices(name: &str) -> (HomeServer, TestDevice, TestDevice) {
        let server = HomeServer::start();
        let old = TestDevice::start(&server, name, ALICE, "ANCIEN").await;
        old.client.encryption().bootstrap_cross_signing(None).await.expect("signature croisée");
        let new = TestDevice::start(&server, name, ALICE, "NOUVEAU").await;
        server.wait_for_devices(ALICE, 2).await;
        // Une demande venant d'un appareil encore inconnu est ignorée par le SDK : on attend que chacun connaisse l'autre.
        for (device, other) in [(&old, "NOUVEAU"), (&new, "ANCIEN")] {
            let me = device.client.user_id().expect("moi");
            while device.client.encryption().get_device(me, other.into()).await.expect("store").is_none() {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        (server, old, new)
    }

    fn cancelled(stage: &VerificationStage) -> bool {
        matches!(stage, VerificationStage::Cancelled(_))
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_devices_of_the_same_account_verify_each_other_with_the_same_emojis() {
        let (_server, mut old, mut new) = two_devices("sas-complete").await;
        new.send(VerificationCommand::StartOwn);
        let asked = old.stage("demande reçue", |stage| *stage == VerificationStage::Requested).await;
        assert!(asked.peer.own && asked.peer.device.as_deref().is_some_and(|d| d.contains("NOUVEAU")), "{:?}", asked.peer);
        old.send(VerificationCommand::Accept(asked.flow.clone()));

        let ((old_flow, old_emojis), (new_flow, new_emojis)) = (old.emojis("émojis (ancien)").await, new.emojis("émojis (nouveau)").await);
        assert_eq!(old_emojis.len(), 7);
        assert_eq!(old_emojis, new_emojis, "les deux écrans montrent la même suite");

        old.send(VerificationCommand::Confirm("autre-verification".into()));
        new.send(VerificationCommand::Confirm(new_flow));
        new.stage("en attente de l'autre", |stage| *stage == VerificationStage::Confirmed).await;
        old.send(VerificationCommand::Confirm(old_flow));
        old.stage("terminé (ancien)", |stage| *stage == VerificationStage::Done).await;
        new.stage("terminé (nouveau)", |stage| *stage == VerificationStage::Done).await;

        // Résultat utile : le nouvel appareil est signé par l'identité du compte.
        let started = std::time::Instant::now();
        loop {
            new.client.encryption().request_user_identity(new.client.user_id().expect("moi")).await.expect("clés");
            let device = new.client.encryption().get_own_device().await.expect("store").expect("appareil");
            if device.is_cross_signed_by_owner() {
                break;
            }
            assert!(started.elapsed() < Duration::from_secs(30), "appareil jamais signé");
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        old.stop();
        new.stop();
    }

    /// Element accepte, puis attend un clic : sans rien recevoir de lui, notre côté lance la comparaison.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn the_comparison_starts_even_if_the_other_side_only_accepts() {
        let (_server, mut old, mut new) = two_devices("sas-passive").await;
        old.tasks.remove(0).abort();
        new.send(VerificationCommand::StartOwn);
        let flow = new.stage("envoyée", |stage| *stage == VerificationStage::Waiting).await.flow;
        let me = old.client.user_id().expect("moi").to_owned();
        let sas = tokio::time::timeout(Duration::from_secs(60), async {
            let request = loop {
                if let Some(request) = old.client.encryption().get_verification_request(&me, &flow).await {
                    break request;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            request.accept().await.expect("acceptée");
            loop {
                if let VerificationRequestState::Transitioned { verification } = request.state() {
                    break verification.sas().expect("émojis");
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("comparaison lancée par l'autre côté");
        assert!(!sas.we_started());
        sas.accept().await.expect("échange accepté");
        assert_eq!(new.emojis("émojis").await.1.len(), 7);
        old.stop();
        new.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn different_emojis_cancel_the_verification_on_both_sides() {
        let (_server, mut old, mut new) = two_devices("sas-mismatch").await;
        new.send(VerificationCommand::StartOwn);
        let asked = old.stage("demande reçue", |stage| *stage == VerificationStage::Requested).await;
        old.send(VerificationCommand::Accept(asked.flow));
        let (flow, _) = old.emojis("émojis").await;
        new.emojis("émojis").await;
        old.send(VerificationCommand::Mismatch(flow));
        for device in [&mut old, &mut new] {
            let vm = device.stage("annulée", cancelled).await;
            assert!(matches!(&vm.stage, VerificationStage::Cancelled(m) if m.contains("ne correspondent pas")), "{:?}", vm.stage);
        }
        let device = new.client.encryption().get_own_device().await.expect("store").expect("appareil");
        assert!(!device.is_cross_signed_by_owner());
        old.stop();
        new.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_refused_request_is_cancelled_and_a_new_one_can_follow() {
        let (_server, mut old, mut new) = two_devices("sas-refused").await;
        new.send(VerificationCommand::StartOwn);
        let first = old.stage("demande reçue", |stage| *stage == VerificationStage::Requested).await;
        new.send(VerificationCommand::StartOwn);
        let busy = new.until("refus d'une seconde demande", |u| if let VerificationUpdate::Failed(m) = u { Some(m) } else { None }).await;
        assert!(busy.contains("déjà en cours"));

        old.send(VerificationCommand::Cancel(first.flow.clone()));
        let vm = old.stage("refusée", cancelled).await;
        assert_eq!(vm.stage, VerificationStage::Cancelled("Tu as annulé la vérification.".into()));
        let vm = new.stage("refusée par l'autre", cancelled).await;
        assert_eq!(vm.stage, VerificationStage::Cancelled("L'autre appareil a annulé la vérification.".into()));

        new.send(VerificationCommand::StartOwn);
        let second = old.stage("seconde demande", |stage| *stage == VerificationStage::Requested).await;
        assert_ne!(second.flow, first.flow);
        old.stop();
        new.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn an_impossible_request_says_what_is_missing() {
        let server = HomeServer::start();
        let mut device = TestDevice::start(&server, "sas-alone", ALICE, "SEUL").await;
        server.wait_for_devices(ALICE, 1).await;
        let failed = |update| if let VerificationUpdate::Failed(message) = update { Some(message) } else { None };
        device.send(VerificationCommand::StartOwn);
        assert!(device.until("sans identité", failed).await.contains("signature croisée"));
        device.send(VerificationCommand::StartUser(UserId::from(BOB)));
        assert!(device.until("personne inconnue", failed).await.contains(BOB));
        device.client.encryption().bootstrap_cross_signing(None).await.expect("signature croisée");
        device.send(VerificationCommand::StartOwn);
        assert!(device.until("sans autre appareil", failed).await.contains("Aucun autre appareil"));
        device.stop();
    }

    #[test]
    fn a_device_is_always_named_with_its_id() {
        assert_eq!(device_label(Some("Element"), "ABC"), "Element (ABC)");
        assert_eq!(device_label(Some("  "), "ABC"), "ABC");
        assert_eq!(device_label(None, "ABC"), "ABC");
    }

    #[test]
    fn a_mismatch_warns_and_a_plain_cancellation_does_not() {
        assert!(reason(&CancelCode::MismatchedSas, true).contains("confiance"));
        assert!(reason(&CancelCode::KeyMismatch, false).contains("sécurité"));
        assert_ne!(reason(&CancelCode::User, true), reason(&CancelCode::User, false));
        assert!(reason(&CancelCode::from("org.exemple.inconnu"), false).contains("échoué"));
    }
}
