//! Pont Tokio -> GPUI : tout ce qui touche au réseau ou à la crypto s'exécute sur le runtime
//! Tokio dédié ; le résultat revient par un `oneshot` que l'UI attend via `cx.spawn`.
//! Le thread UI n'attend jamais un appel Matrix.

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use domain::{
    EventId, KeyFileReport, KeyFileRequest, LoginRequest, MemberCardVm, MembersUpdate, PinCommand, PinsUpdate, ProfileCommand, ProfileUpdate,
    RecoveryKey, RoomCommand, RoomId, RoomOutcome, Session, ThreadsUpdate, TimelineUpdate, UserId, VerificationCommand, VerificationUpdate,
};
use matrix::{Client, MediaCache, SyncUpdate, ThreadsCommand, TimelineCommand};
use tokio::runtime::Runtime;
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// Résultat d'une connexion ou d'une reprise : message affichable en cas d'échec.
pub type SessionResult = Result<(Client, Session), String>;

/// Garde la boucle de synchronisation en vie ; la lâcher (logout, fermeture) l'interrompt.
pub struct SyncHandle(JoinHandle<()>);

impl Drop for SyncHandle {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Timeline du salon sélectionné : la lâcher (autre salon, déconnexion) interrompt la tâche, donc
/// plus aucune mise à jour de l'ancien salon n'est émise.
pub struct TimelineHandle {
    task: JoinHandle<()>,
    commands: mpsc::UnboundedSender<TimelineCommand>,
}

impl TimelineHandle {
    /// Demande une page plus ancienne ; sans effet si la tâche est terminée.
    pub fn load_older(&self) {
        let _ = self.commands.send(TimelineCommand::LoadOlder);
    }

    /// Met un message texte en file d'envoi ; `false` si la tâche de timeline n'écoute plus.
    pub fn send_text(&self, body: String) -> bool {
        self.command(TimelineCommand::SendText(body))
    }

    /// Transmet une commande à la tâche de timeline ; `false` si elle n'écoute plus.
    pub fn command(&self, command: TimelineCommand) -> bool {
        self.commands.send(command).is_ok()
    }
}

impl Drop for TimelineHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Tâche de vérification de la session : la lâcher (déconnexion) l'interrompt.
pub struct VerificationHandle {
    task: JoinHandle<()>,
    commands: mpsc::UnboundedSender<VerificationCommand>,
}

impl VerificationHandle {
    /// Transmet une commande ; `false` si la tâche n'écoute plus.
    pub fn command(&self, command: VerificationCommand) -> bool {
        self.commands.send(command).is_ok()
    }
}

impl Drop for VerificationHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Suivi des membres du salon affiché : le lâcher l'interrompt.
pub struct MembersHandle {
    task: JoinHandle<()>,
    avatars: mpsc::UnboundedSender<Vec<String>>,
}

impl MembersHandle {
    /// Demande des photos ; elles arrivent avec les autres mises à jour.
    pub fn load_avatars(&self, avatars: Vec<String>) {
        let _ = self.avatars.send(avatars);
    }
}

impl Drop for MembersHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Suivi de la liste des fils du salon affiché : le lâcher l'interrompt.
pub struct ThreadsHandle {
    task: JoinHandle<()>,
    commands: mpsc::UnboundedSender<ThreadsCommand>,
}

impl ThreadsHandle {
    pub fn command(&self, command: ThreadsCommand) {
        let _ = self.commands.send(command);
    }
}

impl Drop for ThreadsHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Suivi des messages épinglés du salon affiché : le lâcher l'interrompt.
pub struct PinsHandle {
    task: JoinHandle<()>,
    commands: mpsc::UnboundedSender<PinCommand>,
}

impl PinsHandle {
    pub fn command(&self, command: PinCommand) {
        let _ = self.commands.send(command);
    }
}

impl Drop for PinsHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
pub struct Bridge {
    runtime: Arc<Runtime>,
    data_dir: PathBuf,
    /// Cache des médias téléchargés, partagé par toutes les timelines (vit côté `matrix`, pas dans l'UI).
    media_cache: Arc<MediaCache>,
    /// Réglage « garder la session », lu à chaque connexion, au démarrage et à la fermeture.
    persist_session: Arc<AtomicBool>,
    active: Arc<Mutex<Option<ActiveSession>>>,
    /// Ouvertures de message direct en vol, par session (compte et appareil) et par destinataire.
    direct_flights: Arc<SingleFlight<DirectKey, RoomId>>,
}

/// Compte, appareil et destinataire d'une ouverture de message direct.
type DirectKey = (Option<String>, Option<String>, UserId);

/// Opérations en vol, une par clé : une demande arrivée pendant qu'une autre tourne attend son résultat au lieu de relancer le travail.
struct SingleFlight<K: Hash + Eq, T: Clone> {
    waiting: Mutex<HashMap<K, Vec<Waiter<T>>>>,
}

type Waiter<T> = oneshot::Sender<Result<T, String>>;

impl<K: Hash + Eq, T: Clone> Default for SingleFlight<K, T> {
    fn default() -> Self {
        Self { waiting: Mutex::default() }
    }
}

/// Opération en vol. À sa destruction, même si l'opération a paniqué, l'entrée est retirée et les demandes en attente sont libérées :
/// avec le résultat s'il existe, sinon par la fermeture de leur canal.
struct Flight<K: Hash + Eq, T: Clone> {
    flights: Arc<SingleFlight<K, T>>,
    key: K,
    outcome: Option<Result<T, String>>,
}

impl<K: Hash + Eq, T: Clone> Drop for Flight<K, T> {
    fn drop(&mut self) {
        let waiters = self.flights.waiting.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.key).unwrap_or_default();
        if let Some(outcome) = &self.outcome {
            for waiter in waiters {
                // Si l'UI a disparu, le résultat est simplement abandonné.
                let _ = waiter.send(outcome.clone());
            }
        }
    }
}

impl<K: Hash + Eq + Clone + Send + 'static, T: Clone + Send + 'static> SingleFlight<K, T> {
    /// Lance `work` sur `runtime` sauf si la clé est déjà en vol ; dans les deux cas, le receveur rend le résultat de l'unique exécution.
    /// L'entrée disparaît dès la fin (succès, erreur ou panique) ; le verrou n'est jamais tenu pendant `work`.
    fn run<F>(self: &Arc<Self>, runtime: &Runtime, key: K, work: F) -> oneshot::Receiver<Result<T, String>>
    where
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        {
            let mut waiting = self.waiting.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(waiters) = waiting.get_mut(&key) {
                waiters.push(tx);
                return rx;
            }
            waiting.insert(key.clone(), vec![tx]);
        }
        let flight = Flight { flights: Arc::clone(self), key, outcome: None };
        runtime.spawn(async move {
            let mut flight = flight;
            flight.outcome = Some(work.await);
        });
        rx
    }
}

/// Session ouverte, à fermer avec l'application si elle n'est pas gardée.
struct ActiveSession {
    client: Client,
    in_memory: bool,
}

fn remember(active: &Mutex<Option<ActiveSession>>, client: &Client, in_memory: bool) {
    *active.lock().unwrap_or_else(PoisonError::into_inner) = Some(ActiveSession { client: client.clone(), in_memory });
}

impl Bridge {
    pub fn new(runtime: Arc<Runtime>, data_dir: PathBuf, persist_session: bool) -> Self {
        Self {
            runtime,
            data_dir,
            media_cache: Arc::new(MediaCache::new()),
            persist_session: Arc::new(AtomicBool::new(persist_session)),
            active: Arc::default(),
            direct_flights: Arc::default(),
        }
    }

    /// Dossier de données de l'application.
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// La session en cours n'est pas touchée : le choix vaut pour la prochaine connexion et pour la fermeture.
    pub fn set_persist_session(&self, persist: bool) {
        self.persist_session.store(persist, Ordering::SeqCst);
    }

    /// Fermeture de l'application, **une fois la fenêtre disparue** (bloquant, une dizaine de secondes au pire) : une session à ne pas
    /// garder est déconnectée, et ce que le disque en contenait est effacé.
    pub fn close(&self) -> Result<(), String> {
        let persist = self.persist_session.load(Ordering::SeqCst);
        let active = self.active.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.runtime.block_on(async {
            let active = active.filter(|session| session.in_memory || !persist);
            if let Some(session) = &active {
                matrix::revoke(&session.client).await;
            }
            let erased = match &active {
                _ if persist => Ok(()),
                Some(session) => matrix::erase_session(&session.client, &self.data_dir).await,
                None => matrix::purge_local_session(&self.data_dir).await,
            };
            erased.map_err(|err| err.to_string())
        })
    }

    /// Lance `future` sur Tokio ; le receveur peut être attendu depuis l'executor GPUI.
    fn run<T, F>(&self, future: F) -> oneshot::Receiver<Result<T, String>>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
    {
        let (tx, rx) = oneshot::channel();
        self.runtime.spawn(async move {
            // Si l'UI a disparu, le résultat est simplement abandonné.
            let _ = tx.send(future.await);
        });
        rx
    }

    pub fn sign_in(&self, request: LoginRequest) -> oneshot::Receiver<SessionResult> {
        let (data_dir, active) = (self.data_dir.clone(), Arc::clone(&self.active));
        let in_memory = !self.persist_session.load(Ordering::SeqCst);
        self.run(async move {
            let LoginRequest { homeserver, username, password } = &request;
            let opened = if in_memory {
                matrix::sign_in_volatile(homeserver, username, password).await
            } else {
                matrix::sign_in(homeserver, username, password, &data_dir).await
            };
            let (client, session) = opened.map_err(|e| e.to_string())?;
            remember(&active, &client, in_memory);
            Ok((client, session))
        })
    }

    /// Dernier homeserver utilisé, mémorisé par la dernière connexion (petit fichier du store local ; appelé à
    /// l'ouverture de l'écran de connexion, jamais pendant un rendu).
    pub fn last_homeserver(&self) -> Option<String> {
        matrix::stored_homeserver(&self.data_dir)
    }

    /// Session gardée, s'il y en a une ; si elle ne doit pas l'être, elle est effacée au lieu d'être rouverte.
    pub fn resume(&self) -> oneshot::Receiver<Result<Option<(Client, Session)>, String>> {
        let (data_dir, active) = (self.data_dir.clone(), Arc::clone(&self.active));
        let persist = self.persist_session.load(Ordering::SeqCst);
        self.run(async move {
            if !persist {
                // Restes d'une session gardée avant le changement de réglage, ou d'un arrêt brutal.
                return matrix::forget_session(&data_dir).await.map(|()| None).map_err(|e| e.to_string());
            }
            let resumed = matrix::resume(&data_dir).await.map_err(|e| e.to_string())?;
            if let Some((client, _)) = &resumed {
                remember(&active, client, false);
            }
            Ok(resumed)
        })
    }

    pub fn logout(&self, client: Client) -> oneshot::Receiver<Result<(), String>> {
        let data_dir = self.data_dir.clone();
        self.active.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.run(async move { matrix::logout(&client, &data_dir).await.map_err(|e| e.to_string()) })
    }

    /// Lance la synchronisation de fond ; les instantanés arrivent sur le receveur.
    pub fn start_sync(&self, client: Client) -> (mpsc::UnboundedReceiver<SyncUpdate>, SyncHandle) {
        let (tx, rx) = mpsc::unbounded_channel();
        let task = self.runtime.spawn(matrix::run_sync(client, move |update| {
            // Receveur disparu : plus personne n'écoute, la tâche sera abandonnée par `SyncHandle`.
            let _ = tx.send(update);
        }));
        (rx, SyncHandle(task))
    }

    /// Déverrouille le Secret Storage ; la clé est consommée et jamais journalisée.
    pub fn recover(&self, client: Client, key: RecoveryKey) -> oneshot::Receiver<Result<(), String>> {
        self.run(async move { matrix::recover(&client, key).await.map_err(|e| e.to_string()) })
    }

    /// Exécute une opération sur les salons (création, départ, invitation…).
    pub fn room_command(&self, client: Client, command: RoomCommand) -> oneshot::Receiver<Result<RoomOutcome, String>> {
        self.run(async move { matrix::run_room_command(&client, command).await })
    }

    /// Exporte ou importe les clés de salon ; la phrase secrète est consommée et jamais journalisée.
    pub fn key_file(&self, client: Client, request: KeyFileRequest) -> oneshot::Receiver<Result<KeyFileReport, String>> {
        self.run(async move { matrix::run_key_file(&client, request).await })
    }

    /// Écoute et mène les vérifications d'appareil ; leurs étapes arrivent sur le receveur.
    pub fn start_verifications(&self, client: Client) -> (mpsc::UnboundedReceiver<VerificationUpdate>, VerificationHandle) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let task = self.runtime.spawn(matrix::run_verifications(client, command_rx, move |update| {
            let _ = tx.send(update);
        }));
        (rx, VerificationHandle { task, commands })
    }

    /// Suit les membres de `room` ; les mises à jour arrivent sur le receveur.
    pub fn watch_members(&self, client: Client, room: RoomId) -> (mpsc::UnboundedReceiver<MembersUpdate>, MembersHandle) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (avatars, asked) = mpsc::unbounded_channel();
        let task = self.runtime.spawn(matrix::run_members(client, room, asked, Arc::clone(&self.media_cache), move |update| {
            let _ = tx.send(update);
        }));
        (rx, MembersHandle { task, avatars })
    }

    pub fn member_card(&self, client: Client, user: UserId) -> oneshot::Receiver<Result<MemberCardVm, String>> {
        let cache = Arc::clone(&self.media_cache);
        self.run(async move { Ok(matrix::member_card(&client, &cache, &user).await) })
    }

    /// Message direct avec `user`, créé s'il n'existe pas.
    pub fn open_direct(&self, client: Client, user: UserId) -> oneshot::Receiver<Result<RoomId, String>> {
        let key = (client.user_id().map(|id| id.to_string()), client.device_id().map(|id| id.to_string()), user.clone());
        self.direct_flights.run(&self.runtime, key, async move { matrix::open_direct(&client, &user).await })
    }

    /// Exécute une commande de la fenêtre « Profil » ; un mot de passe éventuel est consommé et jamais journalisé.
    pub fn profile(&self, client: Client, command: ProfileCommand) -> oneshot::Receiver<Result<ProfileUpdate, String>> {
        let cache = Arc::clone(&self.media_cache);
        self.run(async move { matrix::run_profile(&client, &cache, command).await })
    }

    /// Suit les épingles de `room` ; les mises à jour arrivent sur le receveur.
    pub fn watch_pins(&self, client: Client, room: RoomId) -> (mpsc::UnboundedReceiver<PinsUpdate>, PinsHandle) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let task = self.runtime.spawn(matrix::run_pins(client, room, command_rx, Arc::clone(&self.media_cache), move |update| {
            let _ = tx.send(update);
        }));
        (rx, PinsHandle { task, commands })
    }

    /// Ouvre la timeline d'un salon sur Tokio ; les mises à jour arrivent sur le receveur.
    pub fn open_timeline(
        &self,
        client: Client,
        room: RoomId,
    ) -> (mpsc::UnboundedReceiver<TimelineUpdate>, TimelineHandle) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let cache = Arc::clone(&self.media_cache);
        let task = self.runtime.spawn(matrix::run_timeline(
            client,
            room,
            command_rx,
            cache,
            move |update| {
                let _ = tx.send(update);
            },
        ));
        (rx, TimelineHandle { task, commands })
    }

    /// Ouvre de même le fil dont l'origine est `root`.
    pub fn open_thread(
        &self,
        client: Client,
        room: RoomId,
        root: EventId,
    ) -> (mpsc::UnboundedReceiver<TimelineUpdate>, TimelineHandle) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let task = self.runtime.spawn(matrix::run_thread(client, room, root, command_rx, Arc::clone(&self.media_cache), move |update| {
            let _ = tx.send(update);
        }));
        (rx, TimelineHandle { task, commands })
    }

    /// Suit la liste des fils de `room` ; les mises à jour arrivent sur le receveur.
    pub fn watch_threads(&self, client: Client, room: RoomId) -> (mpsc::UnboundedReceiver<ThreadsUpdate>, ThreadsHandle) {
        let (tx, rx) = mpsc::unbounded_channel();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let task = self.runtime.spawn(matrix::run_threads(client, room, command_rx, move |update| {
            let _ = tx.send(update);
        }));
        (rx, ThreadsHandle { task, commands })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    const HOMESERVER_FILE: &str = "session/homeserver";

    /// Pont sur un dossier où une session a laissé des fichiers. Aucun serveur n'est contacté : le store ne contient pas de session.
    fn bridge(name: &str, persist: bool) -> Bridge {
        let dir = std::env::temp_dir().join(format!("waifu-pont-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("session")).expect("dossier");
        std::fs::write(dir.join(HOMESERVER_FILE), "http://127.0.0.1:1").expect("fichier");
        std::fs::write(dir.join("reglages.txt"), "theme=clair").expect("fichier");
        Bridge::new(Arc::new(Runtime::new().expect("runtime")), dir, persist)
    }

    #[test]
    fn concurrent_requests_for_one_key_run_the_work_once_and_share_its_result() {
        let runtime = Runtime::new().expect("runtime");
        let flights = Arc::new(SingleFlight::<&'static str, u32>::default());
        let runs = Arc::new(AtomicUsize::new(0));
        let (release, gate) = oneshot::channel::<()>();
        let work = |runs: Arc<AtomicUsize>, gate: Option<oneshot::Receiver<()>>| async move {
            runs.fetch_add(1, Ordering::SeqCst);
            if let Some(gate) = gate {
                let _ = gate.await;
            }
            Ok(7)
        };
        let first = flights.run(&runtime, "@a:x", work(Arc::clone(&runs), Some(gate)));
        let second = flights.run(&runtime, "@a:x", work(Arc::clone(&runs), None));
        let other = flights.run(&runtime, "@b:x", work(Arc::clone(&runs), None));
        assert_eq!(runtime.block_on(other), Ok(Ok(7)), "une autre clé ne dépend pas de la première");
        release.send(()).expect("première opération en attente");
        assert_eq!(runtime.block_on(first), Ok(Ok(7)));
        assert_eq!(runtime.block_on(second), Ok(Ok(7)));
        assert_eq!(runs.load(Ordering::SeqCst), 2, "une exécution pour @a:x, une pour @b:x");
    }

    #[test]
    fn the_entry_is_released_after_success_and_after_an_error() {
        let runtime = Runtime::new().expect("runtime");
        let flights = Arc::new(SingleFlight::<&'static str, u32>::default());
        let runs = Arc::new(AtomicUsize::new(0));
        let attempt = |outcome: Result<u32, String>| {
            let runs = Arc::clone(&runs);
            let rx = flights.run(&runtime, "@a:x", async move {
                runs.fetch_add(1, Ordering::SeqCst);
                outcome
            });
            runtime.block_on(rx).expect("réponse")
        };
        assert_eq!(attempt(Err("refus".into())), Err("refus".into()));
        assert_eq!(attempt(Ok(3)), Ok(3), "après une erreur, la demande suivante repart");
        assert_eq!(attempt(Ok(4)), Ok(4), "après un succès aussi");
        assert_eq!(runs.load(Ordering::SeqCst), 3);
        assert!(flights.waiting.lock().expect("verrou").is_empty());
    }

    #[test]
    fn a_panic_releases_the_waiters_and_the_entry() {
        let runtime = Runtime::new().expect("runtime");
        let flights = Arc::new(SingleFlight::<&'static str, u32>::default());
        let (release, gate) = oneshot::channel::<()>();
        let first = flights.run(&runtime, "@a:x", async move {
            assert!(gate.await.is_err(), "panique voulue par le test");
            Ok(0)
        });
        let second = flights.run(&runtime, "@a:x", async { Ok(1) });
        release.send(()).expect("opération en attente");
        assert!(runtime.block_on(first).is_err(), "canal fermé, pas d'attente sans fin");
        assert!(runtime.block_on(second).is_err());
        assert_eq!(runtime.block_on(flights.run(&runtime, "@a:x", async { Ok(2) })), Ok(Ok(2)), "la demande suivante repart");
    }

    #[test]
    fn concurrent_requests_share_the_same_error() {
        let runtime = Runtime::new().expect("runtime");
        let flights = Arc::new(SingleFlight::<&'static str, u32>::default());
        let (release, gate) = oneshot::channel::<()>();
        let first = flights.run(&runtime, "@a:x", async move {
            let _ = gate.await;
            Err("serveur injoignable".to_owned())
        });
        let second = flights.run(&runtime, "@a:x", async { Ok(1) });
        release.send(()).expect("opération en attente");
        assert_eq!(runtime.block_on(first), Ok(Err("serveur injoignable".to_owned())));
        assert_eq!(runtime.block_on(second), Ok(Err("serveur injoignable".to_owned())));
    }

    #[test]
    fn a_session_that_must_not_be_kept_is_erased_at_startup_instead_of_restored() {
        let bridge = bridge("demarrage", false);
        assert_eq!(bridge.last_homeserver().as_deref(), Some("http://127.0.0.1:1"));
        assert!(bridge.resume().blocking_recv().expect("réponse").expect("sans erreur").is_none());
        assert!(!bridge.data_dir().join("session").exists());
        assert_eq!(bridge.last_homeserver(), None);
        assert!(bridge.data_dir().join("reglages.txt").exists(), "les réglages restent");
        let _ = std::fs::remove_dir_all(bridge.data_dir());
    }

    #[test]
    fn closing_erases_the_session_only_when_asked_to() {
        let bridge = bridge("fermeture", true);
        bridge.close().expect("fermeture");
        assert!(bridge.data_dir().join(HOMESERVER_FILE).exists(), "session gardée");
        bridge.set_persist_session(false);
        assert!(bridge.data_dir().join(HOMESERVER_FILE).exists(), "changer le réglage ne touche pas à la session en cours");
        bridge.close().expect("fermeture");
        assert!(!bridge.data_dir().join("session").exists());
        let _ = std::fs::remove_dir_all(bridge.data_dir());
    }
}
