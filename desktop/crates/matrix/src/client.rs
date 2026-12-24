//! Construction du client, connexion, restauration et déconnexion.
//!
//! Persistance : le store SQLite (état + crypto) est chiffré par une phrase secrète aléatoire
//! générée au premier lancement et gardée dans `session/store.key` (permissions 0600). Le jeton
//! d'accès vit **dans** ce store chiffré (valeur personnalisée), jamais dans un fichier en clair.
//! Aucun mot de passe ni jeton n'est journalisé.
//!
//! Limite connue : la phrase secrète est un fichier local, pas encore le trousseau système
//! (prévu par ARCHITECTURE.md §3).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use domain::{Session, UserId};
use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::encryption::{BackupDownloadStrategy, EncryptionSettings};
use matrix_sdk::Client;

use crate::error::{MatrixError, Result};

/// Sous-dossier de `data_dir` contenant le store SQLite et les fichiers de session.
const SESSION_DIR: &str = "session";
const KEY_FILE: &str = "store.key";
const HOMESERVER_FILE: &str = "homeserver";
/// Clé de la valeur personnalisée du store qui contient la session sérialisée.
const SESSION_KEY: &[u8] = b"waifu.matrix_session";
/// Attente maximale de la déconnexion côté serveur quand l'application se ferme ou démarre.
const REVOKE_TIMEOUT: Duration = Duration::from_secs(3);
/// Attente maximale de la fermeture des bases SQLite, puis nombre et espacement des essais d'effacement (2 s en tout).
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
const PURGE_ATTEMPTS: u32 = 20;
const PURGE_RETRY_DELAY: Duration = Duration::from_millis(100);
const DEVICE_NAME: &str = "WaifuChat (natif)";

/// Abonne le cache d'événements du client aux réponses de synchronisation (D-W05-1).
///
/// À faire **avant** la première synchronisation : tout événement reçu avant l'abonnement n'est pas gardé, et la
/// pagination de la timeline repart après lui. Mais **pas avant** que la machine crypto existe (c'est-à-dire avant
/// la connexion ou la restauration de la session) : la tâche de rechiffrement du cache s'arrête pour de bon si elle
/// ne trouve pas la machine à son démarrage (matrix-sdk 0.19.1, `Redecryptor::redecryption_loop`), et plus aucun
/// message indéchiffrable ne serait relu après une réception de clés ou un import. Sans machine, la fonction ne fait
/// donc rien et renvoie `Ok(())` ; l'appelant la rappelle une fois connecté.
///
/// `EventCache::subscribe` (matrix-sdk 0.19.1) renvoie `Result<()>` et ne fait rien si l'abonnement existe déjà
/// (`OnceCell`) : appeler cette fonction plusieurs fois est sans effet et sans erreur. Elle ne peut échouer que si le
/// client a déjà été libéré.
pub(crate) async fn enable_event_cache(client: &Client) -> Result<()> {
    if client.encryption().room_keys_received_stream().await.is_none() {
        return Ok(());
    }
    client
        .event_cache()
        .subscribe()
        .map_err(|err| MatrixError::from(matrix_sdk::Error::from(err)))
}

/// Réglages de chiffrement communs aux deux constructeurs de client (D-W05-3).
///
/// `BackupDownloadStrategy::OneShot` : dès que la clé de la sauvegarde est reçue (importée du Secret Storage par
/// `recover`), le SDK télécharge **toutes** les clés de la sauvegarde, donc l'historique antérieur redevient lisible.
/// Le défaut du SDK (matrix-sdk 0.19.1) est `Manual` : `recover` réussissait mais aucune clé n'était téléchargée.
/// Les autres réglages gardent leur valeur par défaut (pas d'amorçage automatique de la signature croisée ni de
/// création automatique de sauvegarde).
fn encryption_settings() -> EncryptionSettings {
    EncryptionSettings { backup_download_strategy: BackupDownloadStrategy::OneShot, ..EncryptionSettings::default() }
}

fn session_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(SESSION_DIR)
}

#[cfg(unix)]
fn private_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)
}

#[cfg(not(unix))]
fn private_dir(path: &Path) -> std::io::Result<()> {
    fs::create_dir_all(path)
}

fn write_private(path: &Path, contents: &str) -> std::io::Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(contents.as_bytes())
}

/// Lit la phrase secrète du store, ou en génère une (32 octets aléatoires, en hexadécimal).
fn store_passphrase(dir: &Path) -> Result<String> {
    let path = dir.join(KEY_FILE);
    if let Ok(existing) = fs::read_to_string(&path) {
        let existing = existing.trim().to_owned();
        if !existing.is_empty() {
            return Ok(existing);
        }
    }
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| MatrixError::Storage(e.to_string()))?;
    let key: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    write_private(&path, &key)?;
    Ok(key)
}

/// Homeserver mémorisé par la dernière connexion, pour reconstruire le client au démarrage.
pub fn stored_homeserver(data_dir: &Path) -> Option<String> {
    let value = fs::read_to_string(session_dir(data_dir).join(HOMESERVER_FILE)).ok()?;
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Construit un client dont l'état et la crypto sont dans `data_dir/session` (SQLite chiffré).
///
/// `homeserver` : nom de serveur (`matrix.org`, résolu par `.well-known`) ou URL `http(s)://…`.
/// Contacte le serveur pour vérifier qu'il existe : à appeler hors du thread UI.
pub async fn build_client(homeserver: &str, data_dir: &Path) -> Result<Client> {
    let homeserver = homeserver.trim();
    if homeserver.is_empty() {
        return Err(MatrixError::InvalidHomeserver);
    }
    let dir = session_dir(data_dir);
    private_dir(&dir)?;
    let passphrase = store_passphrase(&dir)?;

    let client = Client::builder()
        .server_name_or_homeserver_url(homeserver)
        .sqlite_store(&dir, Some(&passphrase))
        .with_encryption_settings(encryption_settings())
        .build()
        .await?;
    Ok(client)
}

/// Rouvre le client d'une session **déjà enregistrée**, sans aucun accès réseau.
///
/// `homeserver_url` est l'URL **résolue** mémorisée par la connexion (voir [`remember_homeserver`]). On utilise
/// `ClientBuilder::homeserver_url`, qui n'interroge pas le serveur, et non `server_name_or_homeserver_url` :
/// ce dernier fait, dans `build()`, une requête de vérification (`/_matrix/client/versions`, et `.well-known`
/// pour un nom de serveur), donc échoue serveur arrêté alors que la session est sur disque (D5/S1). Le serveur
/// n'est contacté qu'ensuite, par la boucle de synchronisation, qui réessaie toute seule.
pub async fn open_stored_client(homeserver_url: &str, data_dir: &Path) -> Result<Client> {
    let homeserver_url = homeserver_url.trim();
    if homeserver_url.is_empty() {
        return Err(MatrixError::InvalidHomeserver);
    }
    let dir = session_dir(data_dir);
    private_dir(&dir)?;
    let passphrase = store_passphrase(&dir)?;

    let client = Client::builder()
        .homeserver_url(homeserver_url)
        .sqlite_store(&dir, Some(&passphrase))
        .with_encryption_settings(encryption_settings())
        .build()
        .await?;
    Ok(client)
}

/// Enregistre la session dans le store chiffré du client (valeur personnalisée), sans la journaliser.
pub(crate) async fn save_session(client: &Client, session: &MatrixSession) -> Result<()> {
    let json = serde_json::to_vec(session).map_err(|e| MatrixError::Storage(e.to_string()))?;
    client
        .state_store()
        .set_custom_value(SESSION_KEY, json)
        .await
        .map_err(|e| MatrixError::Storage(e.to_string()))?;
    Ok(())
}

fn to_session(client: &Client, session: &MatrixSession) -> Session {
    Session {
        user_id: UserId::from(session.meta.user_id.as_str()),
        device_id: session.meta.device_id.to_string(),
        homeserver: client.homeserver().to_string(),
    }
}

/// Connexion par mot de passe ; persiste la session (jeton dans le store chiffré).
pub async fn login(client: &Client, user: &str, password: &str) -> Result<Session> {
    client
        .matrix_auth()
        .login_username(user, password)
        .initial_device_display_name(DEVICE_NAME)
        .send()
        .await?;

    let session = client
        .matrix_auth()
        .session()
        .ok_or_else(|| MatrixError::Other("session absente après connexion".to_owned()))?;

    save_session(client, &session).await?;
    enable_event_cache(client).await?;

    Ok(to_session(client, &session))
}

/// Mémorise le homeserver résolu pour le prochain démarrage (non secret).
pub fn remember_homeserver(client: &Client, data_dir: &Path) -> Result<()> {
    let dir = session_dir(data_dir);
    private_dir(&dir)?;
    write_private(&dir.join(HOMESERVER_FILE), client.homeserver().as_str())?;
    Ok(())
}

/// Restaure la session persistée, sans mot de passe. `Ok(None)` s'il n'y en a pas.
pub async fn restore(client: &Client) -> Result<Option<Session>> {
    let stored = client
        .state_store()
        .get_custom_value(SESSION_KEY)
        .await
        .map_err(|e| MatrixError::Storage(e.to_string()))?;
    let Some(bytes) = stored else {
        return Ok(None);
    };
    let session: MatrixSession = serde_json::from_slice(&bytes)
        .map_err(|_| MatrixError::Storage("session enregistrée illisible".to_owned()))?;

    client.restore_session(session.clone()).await?;
    enable_event_cache(client).await?;
    Ok(Some(to_session(client, &session)))
}

/// Supprime la session locale : store SQLite (état **et clés E2EE locales**), phrase secrète du store
/// et homeserver mémorisé. Sans effet si rien n'existe. Un client ouvert sur ce dossier se ferme d'abord : voir [`erase_session`].
///
/// Windows refuse d'effacer un fichier encore ouvert (erreur 32). Or SQLite se ferme en arrière-plan : `deadpool-sync` confie la
/// fermeture de chaque connexion à un autre fil sans l'attendre, même après `Client::pause`. D'où quelques essais.
pub async fn purge_local_session(data_dir: &Path) -> Result<()> {
    let dir = session_dir(data_dir);
    let mut attempt = 1;
    loop {
        match tokio::fs::remove_dir_all(&dir).await {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) if attempt == PURGE_ATTEMPTS => return Err(e.into()),
            Err(_) => {
                attempt += 1;
                tokio::time::sleep(PURGE_RETRY_DELAY).await;
            }
        }
    }
}

/// Ferme les bases de `client`, qui n'est plus utilisable ensuite, puis purge la session locale. Lâcher le client ne suffirait pas :
/// ses tâches de fond et ses copies gardent les bases ouvertes.
pub async fn erase_session(client: &Client, data_dir: &Path) -> Result<()> {
    // Fermeture incomplète : l'effacement est tenté quand même, c'est lui qui dira s'il a échoué.
    let _ = tokio::time::timeout(CLOSE_TIMEOUT, client.pause()).await;
    purge_local_session(data_dir).await
}

/// Déconnecte côté serveur (échec réseau toléré) puis purge la session locale, clés comprises.
pub async fn logout(client: &Client, data_dir: &Path) -> Result<()> {
    // Hors ligne ou jeton déjà invalide : on purge quand même le local.
    let _ = client.matrix_auth().logout().await;
    erase_session(client, data_dir).await
}

/// Connexion complète : construit le client, se connecte, mémorise le homeserver.
pub async fn sign_in(
    homeserver: &str,
    user: &str,
    password: &str,
    data_dir: &Path,
) -> Result<(Client, Session)> {
    let client = build_client(homeserver, data_dir).await?;
    let session = login(&client, user, password).await?;
    remember_homeserver(&client, data_dir)?;
    Ok((client, session))
}

/// Connexion dont rien n'est écrit sur le disque : état, clés et jeton restent en mémoire et disparaissent avec le client.
pub async fn sign_in_volatile(homeserver: &str, user: &str, password: &str) -> Result<(Client, Session)> {
    let homeserver = homeserver.trim();
    if homeserver.is_empty() {
        return Err(MatrixError::InvalidHomeserver);
    }
    let client = Client::builder()
        .server_name_or_homeserver_url(homeserver)
        .with_encryption_settings(encryption_settings())
        .build()
        .await?;
    let session = login(&client, user, password).await?;
    Ok((client, session))
}

/// Déconnecte côté serveur, sans insister : hors ligne, l'appareil reste simplement dans la liste des sessions du compte.
pub async fn revoke(client: &Client) {
    let _ = tokio::time::timeout(REVOKE_TIMEOUT, client.matrix_auth().logout()).await;
}

/// Oublie la session gardée sur le disque sans l'ouvrir à l'utilisateur : déconnexion côté serveur si possible, puis purge.
/// Sans effet s'il n'y en a pas.
pub async fn forget_session(data_dir: &Path) -> Result<()> {
    let Some(homeserver) = stored_homeserver(data_dir) else {
        return purge_local_session(data_dir).await;
    };
    // Un store illisible s'efface comme les autres.
    let Ok(client) = open_stored_client(&homeserver, data_dir).await else {
        return purge_local_session(data_dir).await;
    };
    if let Ok(Some(_)) = restore(&client).await {
        revoke(&client).await;
    }
    erase_session(&client, data_dir).await
}

/// Reprise au démarrage : `Ok(None)` s'il n'y a pas de session enregistrée. **Ne touche pas au réseau** :
/// une session valide sur disque s'ouvre serveur arrêté ; la synchronisation rattrape ensuite (D5/S1).
pub async fn resume(data_dir: &Path) -> Result<Option<(Client, Session)>> {
    let Some(homeserver) = stored_homeserver(data_dir) else {
        return Ok(None);
    };
    let client = open_stored_client(&homeserver, data_dir).await?;
    Ok(restore(&client).await?.map(|session| (client, session)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("waifu-matrix-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    /// D5/S1 : une session valide sur disque s'ouvre **serveur injoignable**, et les salons du store sont publiés.
    ///
    /// Assertion de **comportement**, pas de durée (D9) : le serveur est un port local fermé (connexion refusée aussitôt).
    /// Si `resume` faisait un appel réseau de vérification, il renverrait `Err` et `expect` casserait. Échoue donc si
    /// `resume` repasse par `build_client` (`server_name_or_homeserver_url`) : cette voie interroge `/versions` avant de
    /// restaurer la session (mesuré : `Err(Unreachable)`). Les salons sont lus par `local_snapshot`, l'instantané que
    /// `run_sync` publie avant tout accès réseau : `from_server == false`, les deux salons du store.
    ///
    /// La durée est seulement **rapportée** : ouvrir un store chiffré par phrase secrète coûte du calcul (PBKDF2, de
    /// l'ordre de 5 s en profil debug, bien plus sous charge), donc un seuil de temps mural rend le test rouge sans
    /// qu'aucun comportement ne soit cassé. L'exigence « reprise rapide » (D5), si elle doit être vérifiée, relève
    /// d'un banc dédié (médiane sur N passes, marge explicite), pas de ce test fonctionnel.
    ///
    /// Pourquoi pas un compteur de connexions sur un faux serveur : mesuré, le SDK lance après la reprise des requêtes
    /// de fond (`GET /_matrix/client/versions`, 2 en moins de 300 ms) ; leur date dépend de l'ordonnancement, donc
    /// « 0 connexion » ne serait pas une assertion stable.
    #[tokio::test]
    async fn a_stored_session_opens_offline_and_publishes_the_rooms_of_the_store() {
        use crate::sync::{local_snapshot, SyncUpdate};
        use crate::test_support::{seed_store, temp_dir, DEAD_HOMESERVER};

        let dir = temp_dir("resume");
        seed_store(&dir, DEAD_HOMESERVER).await;

        let started = std::time::Instant::now();
        let (client, session) = resume(&dir)
            .await
            .expect("la reprise ne doit pas exiger le réseau")
            .expect("une session est enregistrée");
        let elapsed = started.elapsed();
        println!("[D9] reprise hors ligne : {elapsed:?} (durée rapportée, non bloquante)");

        assert_eq!(session.user_id.as_str(), "@alice:localhost");
        assert_eq!(session.homeserver.trim_end_matches('/'), DEAD_HOMESERVER);

        match local_snapshot(&client).await {
            SyncUpdate::Snapshot { rooms, from_server, .. } => {
                assert!(!from_server, "l'instantané initial vient du store local, pas du serveur");
                let mut ids: Vec<String> = rooms.iter().map(|room| room.id.to_string()).collect();
                ids.sort();
                assert_eq!(ids, ["!deux:localhost", "!un:localhost"], "salons du store local");
            }
            other => panic!("attendu l'instantané local, obtenu {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    /// D-W05-1 : le cache d'événements est abonné dès que la session est restaurée (avant toute synchronisation),
    /// pas avant (sans machine crypto, la tâche de rechiffrement du SDK s'arrêterait pour de bon), et s'abonner de
    /// nouveau est sans effet ni erreur (retour en ligne, ouverture d'un salon).
    ///
    /// Échoue si l'appel est retiré de `restore` : `has_subscribed()` serait faux après `resume`.
    #[tokio::test]
    async fn the_event_cache_is_subscribed_once_the_session_is_restored_and_resubscribing_is_harmless() {
        use crate::test_support::{seed_store, temp_dir, DEAD_HOMESERVER};

        let dir = temp_dir("event-cache");
        seed_store(&dir, DEAD_HOMESERVER).await;

        // Client ouvert mais session pas encore restaurée : pas de machine crypto, donc on n'abonne pas.
        let opened = open_stored_client(DEAD_HOMESERVER, &dir).await.expect("ouverture du store");
        enable_event_cache(&opened).await.expect("sans machine crypto : sans effet, sans erreur");
        assert!(!opened.event_cache().has_subscribed(), "pas d'abonnement avant la restauration de la session");
        drop(opened);

        let (client, _) = resume(&dir).await.expect("reprise hors ligne").expect("session enregistrée");
        assert!(client.event_cache().has_subscribed(), "abonné dès la reprise, avant toute synchronisation");
        for _ in 0..3 {
            enable_event_cache(&client).await.expect("un nouvel abonnement n'est pas une erreur");
        }
        client.event_cache().subscribe().expect("l'appel direct du SDK reste un succès");
        assert!(client.event_cache().has_subscribed());
        let _ = fs::remove_dir_all(&dir);
    }

    /// D-W05-3 : la stratégie de téléchargement des clés de sauvegarde est `OneShot`, sur les DEUX constructeurs.
    ///
    /// Limite assumée : `matrix-sdk` 0.19.1 ne permet pas de relire les réglages d'un client construit
    /// (`Encryption::settings` est `pub(crate)`). Le test vérifie donc (1) la valeur de `encryption_settings()` et
    /// (2) que `build_client` et `open_stored_client` l'appellent chacun, en lisant le code de ce fichier. Il échoue
    /// si l'un des deux appels est retiré ou si la valeur change ; le comportement réel est couvert par le test
    /// d'intégration `the_recovery_key_alone_unlocks_an_earlier_message_on_a_new_device`.
    #[test]
    fn both_client_constructors_download_backed_up_room_keys_one_shot() {
        let settings = encryption_settings();
        assert_eq!(settings.backup_download_strategy, BackupDownloadStrategy::OneShot);
        assert!(!settings.auto_enable_backups && !settings.auto_enable_cross_signing, "les autres réglages restent au défaut");

        let source = include_str!("client.rs");
        // Le motif est assemblé pour ne pas se retrouver lui-même dans le texte de ce test.
        let call = [".with_encryption_", "settings(encryption_settings())"].concat();
        let start = |name: &str| source.find(&format!("pub async fn {name}(")).unwrap_or_else(|| panic!("{name} introuvable"));
        let (build, open, save) = (start("build_client"), start("open_stored_client"), source.find("pub(crate) async fn save_session").expect("save_session"));
        assert!(build < open && open < save, "ordre des fonctions inattendu dans client.rs");
        assert_eq!(source[build..open].matches(&call).count(), 1, "`build_client` doit régler `OneShot`");
        assert_eq!(source[open..save].matches(&call).count(), 1, "`open_stored_client` doit régler `OneShot`");
    }

    #[tokio::test]
    async fn without_a_stored_session_resume_still_returns_none_offline() {
        use crate::test_support::{temp_dir, DEAD_HOMESERVER};
        let dir = temp_dir("nosession");
        // Un homeserver mémorisé mais aucune session dans le store : pas de reprise, pas d'erreur réseau.
        private_dir(&session_dir(&dir)).expect("dossier");
        write_private(&session_dir(&dir).join(HOMESERVER_FILE), DEAD_HOMESERVER).expect("fichier");
        assert!(resume(&dir).await.expect("pas d'erreur").is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn passphrase_is_generated_then_reused_with_private_mode() {
        let dir = temp_dir("pass");
        private_dir(&dir).expect("dossier");
        let first = store_passphrase(&dir).expect("génération");
        assert_eq!(first.len(), 64);
        assert_eq!(store_passphrase(&dir).expect("relecture"), first);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join(KEY_FILE)).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn purge_removes_store_key_and_homeserver_and_is_idempotent() {
        let dir = temp_dir("purge");
        let session = session_dir(&dir);
        private_dir(&session).expect("dossier");
        for name in [KEY_FILE, HOMESERVER_FILE, "matrix-sdk-crypto.sqlite3"] {
            fs::write(session.join(name), "x").expect("fichier");
        }
        purge_local_session(&dir).await.expect("purge");
        assert!(!session.exists());
        assert_eq!(stored_homeserver(&dir), None);
        purge_local_session(&dir).await.expect("seconde purge sans effet");
        let _ = fs::remove_dir_all(&dir);
    }

    /// Un effacement refusé un instant (fichier encore ouvert sous Windows, ici un dossier protégé) n'est pas un échec.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_purge_refused_for_a_moment_is_tried_again() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("purge-retry");
        let locked = session_dir(&dir).join("occupe");
        fs::create_dir_all(&locked).expect("dossier");
        fs::write(locked.join("base.sqlite3"), "x").expect("fichier");
        let allow = |mode| fs::set_permissions(&locked, fs::Permissions::from_mode(mode)).expect("droits");
        allow(0o500);
        let (purged, ()) = tokio::join!(purge_local_session(&dir), async {
            tokio::time::sleep(PURGE_RETRY_DELAY * 3).await;
            // Déjà effacé si le test tourne en administrateur, que ces droits n'arrêtent pas.
            if locked.exists() {
                allow(0o700);
            }
        });
        purged.expect("effacé après quelques essais");
        assert!(!session_dir(&dir).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Windows n'efface pas une base ouverte : après une déconnexion, plus aucune ne doit l'être, même si une copie du client vit
    /// encore. Vérifié là où le système permet de lister les fichiers ouverts.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn signing_out_closes_the_databases_even_if_the_client_is_still_held() {
        use crate::test_support::{seed_store, temp_dir, DEAD_HOMESERVER};
        let open_files = |dir: &Path| {
            let links = fs::read_dir("/proc/self/fd").expect("fichiers ouverts").flatten();
            links.filter_map(|fd| fs::read_link(fd.path()).ok()).filter(|path| path.starts_with(dir)).count()
        };
        let dir = temp_dir("close-stores");
        seed_store(&dir, DEAD_HOMESERVER).await;
        let (client, _) = resume(&dir).await.expect("reprise").expect("session");
        assert!(open_files(&dir) > 0, "bases ouvertes avant la déconnexion");
        erase_session(&client, &dir).await.expect("effacement");
        assert!(!session_dir(&dir).exists());
        for _ in 0..50 {
            if open_files(&dir) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(open_files(&dir), 0, "bases encore ouvertes");
        drop(client);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stored_homeserver_is_none_without_file() {
        assert_eq!(stored_homeserver(&temp_dir("none")), None);
    }

    #[tokio::test]
    async fn build_client_rejects_empty_homeserver() {
        let dir = temp_dir("empty");
        assert!(matches!(build_client("  ", &dir).await, Err(MatrixError::InvalidHomeserver)));
    }

    #[tokio::test]
    async fn build_client_fails_cleanly_on_unknown_host() {
        let dir = temp_dir("nohost");
        let err = build_client("https://waifu-test.invalid", &dir).await.expect_err("hôte inexistant");
        assert!(
            matches!(err, MatrixError::Unreachable | MatrixError::BadServerResponse),
            "erreur inattendue : {err}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn build_client_rejects_garbage_url() {
        let dir = temp_dir("garbage");
        assert!(build_client("http://", &dir).await.is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Faux homeserver sur la boucle locale : accepte toute connexion et note les requêtes reçues.
    fn login_server() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Read};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("port local");
        let url = format!("http://{}", listener.local_addr().expect("adresse"));
        let requests = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(&stream);
                let (mut request, mut length) = (String::new(), 0);
                let _ = reader.read_line(&mut request);
                for line in reader.by_ref().lines().map_while(std::result::Result::ok).take_while(|line| !line.is_empty()) {
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                }
                let _ = reader.read_exact(&mut vec![0; length]);
                let body = if request.contains("/versions") {
                    r#"{"versions":["v1.1","v1.11"]}"#
                } else if request.contains("/login") {
                    r#"{"user_id":"@alice:localhost","device_id":"VOLATILE","access_token":"jeton-de-test-factice"}"#
                } else {
                    "{}"
                };
                seen.lock().expect("requêtes").push(request);
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close", body.len());
                let _ = (&stream).write_all(format!("{head}\r\n\r\n{body}").as_bytes());
            }
        });
        (url, requests)
    }

    fn logouts(requests: &std::sync::Mutex<Vec<String>>) -> usize {
        requests.lock().expect("requêtes").iter().filter(|request| request.contains("/logout")).count()
    }

    #[tokio::test]
    async fn a_volatile_session_works_and_is_closed_on_the_server() {
        let (url, requests) = login_server();
        let (client, session) = sign_in_volatile(&url, "alice", "mot-de-passe-de-test").await.expect("connexion");
        assert_eq!((session.user_id.as_str(), session.device_id.as_str()), ("@alice:localhost", "VOLATILE"));
        assert!(client.event_cache().has_subscribed(), "mêmes services qu'une session gardée");
        assert_eq!(logouts(&requests), 0);
        revoke(&client).await;
        assert_eq!(logouts(&requests), 1);
        assert!(matches!(sign_in_volatile(" ", "alice", "x").await, Err(MatrixError::InvalidHomeserver)));
    }

    #[tokio::test]
    async fn forgetting_a_session_revokes_it_then_erases_it_even_offline() {
        use crate::test_support::{seed_store, temp_dir, DEAD_HOMESERVER};
        let (url, requests) = login_server();
        for (name, homeserver, expected) in [("forget-online", url.as_str(), 1), ("forget-offline", DEAD_HOMESERVER, 1)] {
            let dir = temp_dir(name);
            seed_store(&dir, homeserver).await;
            fs::write(dir.join("reglages.txt"), "garder_session=non").expect("fichier voisin");
            forget_session(&dir).await.expect("oubli");
            assert_eq!(logouts(&requests), expected, "{name}");
            assert!(!session_dir(&dir).exists(), "{name}");
            assert!(dir.join("reglages.txt").exists(), "seule la session est effacée");
            assert!(resume(&dir).await.expect("sans erreur").is_none());
            forget_session(&dir).await.expect("déjà oubliée : sans effet");
            let _ = fs::remove_dir_all(&dir);
        }
    }
}
