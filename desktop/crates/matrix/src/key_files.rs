//! Export et import des clés de salon dans un fichier protégé par une phrase secrète.
//!
//! Format : celui de la spécification Matrix (« Key exports »), écrit par le SDK, le même que celui d'Element et du client web
//! (`-----BEGIN MEGOLM SESSION DATA-----`). Ni la phrase secrète ni les clés ne sont journalisées ou citées dans une erreur.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use domain::{KeyFileAction, KeyFileReport, KeyFileRequest, Passphrase};
use matrix_sdk::encryption::{KeyExportError, RoomKeyImportError};
use matrix_sdk::Client;

const DAMAGED: &str = "Fichier de clés abîmé ou incomplet.";

/// Exécute `request`. `Err` : message affichable.
pub async fn run_key_file(client: &Client, request: KeyFileRequest) -> Result<KeyFileReport, String> {
    let KeyFileRequest { action, path, passphrase, overwrite } = request;
    match action {
        KeyFileAction::Export => export(client, path, passphrase, overwrite).await,
        KeyFileAction::Import => import(client, path, passphrase).await,
    }
}

/// Écrit d'abord un fichier voisin, lisible par moi seul, puis le met en place : un échec ne détruit pas un export précédent.
async fn export(client: &Client, path: PathBuf, passphrase: Passphrase, overwrite: bool) -> Result<KeyFileReport, String> {
    if path.is_dir() {
        return Err("C'est un dossier : ajoute un nom de fichier.".to_owned());
    }
    if path.exists() && !overwrite {
        return Err("Ce fichier existe déjà : choisis un autre nom, ou passe par « Parcourir » pour le remplacer.".to_owned());
    }
    let mut partial = path.clone().into_os_string();
    partial.push(".partiel");
    let partial = PathBuf::from(partial);
    create_private(&partial).map_err(|err| unwritable(&err))?;

    let count = AtomicUsize::new(0);
    let counted = |_: &_| {
        count.fetch_add(1, Ordering::Relaxed);
        true
    };
    let written = client.encryption().export_room_keys(partial.clone(), passphrase.expose(), counted).await;
    drop(passphrase);
    let placed = match written {
        Ok(()) => std::fs::rename(&partial, &path).map_err(|err| unwritable(&err)),
        Err(matrix_sdk::Error::Io(err)) => Err(unwritable(&err)),
        Err(_) => Err("Export impossible : les clés de cet appareil sont illisibles.".to_owned()),
    };
    if placed.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    placed.map(|()| KeyFileReport::Exported { keys: count.into_inner(), path })
}

fn create_private(path: &Path) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map(|_| ())
}

fn unwritable(err: &std::io::Error) -> String {
    match err.kind() {
        ErrorKind::NotFound => "Dossier introuvable.".to_owned(),
        ErrorKind::PermissionDenied => "Écriture refusée dans ce dossier.".to_owned(),
        _ => "Écriture du fichier impossible (disque plein ?).".to_owned(),
    }
}

async fn import(client: &Client, path: PathBuf, passphrase: Passphrase) -> Result<KeyFileReport, String> {
    let client = client.clone();
    // Tâche à part : le SDK 0.19.1 panique sur un fichier tronqué au mauvais endroit, ce qui doit rester un message lisible.
    let task = tokio::spawn(async move { client.encryption().import_room_keys(path, passphrase.expose()).await });
    match task.await {
        Ok(Ok(result)) => Ok(KeyFileReport::Imported { imported: result.imported_count, total: result.total_count }),
        Ok(Err(err)) => Err(import_error(&err)),
        Err(_) => Err(DAMAGED.to_owned()),
    }
}

/// Messages fixes : rien ne vient du texte de l'erreur, qui pourrait citer le contenu déchiffré.
fn import_error(err: &RoomKeyImportError) -> String {
    match err {
        RoomKeyImportError::Export(KeyExportError::InvalidMac) => "Phrase secrète incorrecte (ou fichier modifié).",
        RoomKeyImportError::Export(KeyExportError::InvalidHeaders) => "Ce n'est pas un fichier de clés Matrix.",
        RoomKeyImportError::Export(KeyExportError::UnsupportedVersion) => "Version de fichier de clés non prise en charge.",
        // L'ouverture du fichier et un contenu trop court donnent la même variante : seul le genre d'erreur les distingue.
        RoomKeyImportError::Io(err) | RoomKeyImportError::Export(KeyExportError::Io(err)) => match err.kind() {
            ErrorKind::NotFound => "Fichier introuvable.",
            ErrorKind::PermissionDenied | ErrorKind::IsADirectory => "Fichier illisible.",
            _ => DAMAGED,
        },
        RoomKeyImportError::Export(_) => DAMAGED,
        _ => "Import impossible : le stockage local des clés ne répond pas.",
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::resume;
    use crate::test_support::{seed_store, temp_dir, DEAD_HOMESERVER};

    /// Export produit par le client web (`src/lib/megolmKeyFile.ts`, même code de format qu'Element Web) à partir d'une clé
    /// publique de test de `matrix-sdk-crypto` : elle n'ouvre aucun vrai salon.
    const WEB_EXPORT: &str = include_str!("../tests/data/web-room-keys.txt");
    const WEB_PASSPHRASE: &str = "phrase de test web";

    async fn client(name: &str) -> (Client, PathBuf) {
        let dir = temp_dir(name);
        seed_store(&dir, DEAD_HOMESERVER).await;
        let (client, _) = resume(&dir).await.expect("reprise hors ligne").expect("session");
        (client, dir)
    }

    fn request(action: KeyFileAction, path: &Path, passphrase: &str) -> KeyFileRequest {
        KeyFileRequest { action, path: path.to_owned(), passphrase: Passphrase::new(passphrase.to_owned()), overwrite: false }
    }

    #[tokio::test]
    async fn a_web_export_is_imported_then_exported_again_for_another_device() {
        let ((first, first_dir), (second, second_dir)) = (client("keys-first").await, client("keys-second").await);
        let (web, native) = (first_dir.join("web.txt"), first_dir.join("natif.txt"));
        std::fs::write(&web, WEB_EXPORT).expect("fichier");

        let import = || request(KeyFileAction::Import, &web, WEB_PASSPHRASE);
        assert_eq!(run_key_file(&first, import()).await, Ok(KeyFileReport::Imported { imported: 1, total: 1 }));
        assert_eq!(run_key_file(&first, import()).await, Ok(KeyFileReport::Imported { imported: 0, total: 1 }), "déjà connue");

        let exported = run_key_file(&first, request(KeyFileAction::Export, &native, "autre phrase")).await;
        assert_eq!(exported, Ok(KeyFileReport::Exported { keys: 1, path: native.clone() }));
        let text = std::fs::read_to_string(&native).expect("export");
        assert!(text.starts_with("-----BEGIN MEGOLM SESSION DATA-----\n") && text.ends_with("\n-----END MEGOLM SESSION DATA-----"));
        assert!(!text.contains("autre phrase") && !text.contains("!test:localhost"));
        assert!(!first_dir.join("natif.txt.partiel").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&native).expect("métadonnées").permissions().mode() & 0o777, 0o600);
        }

        let imported = run_key_file(&second, request(KeyFileAction::Import, &native, "autre phrase")).await;
        assert_eq!(imported, Ok(KeyFileReport::Imported { imported: 1, total: 1 }));
        for dir in [first_dir, second_dir] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn a_refused_import_explains_why_without_leaking_the_passphrase() {
        let (client, dir) = client("keys-errors").await;
        let file = dir.join("cles.txt");
        let lines: Vec<&str> = WEB_EXPORT.lines().collect();
        let payload = lines[1..lines.len() - 1].concat();
        let armored = |payload: &str| format!("{}\n{payload}\n{}", lines[0], lines[lines.len() - 1]);
        for (content, passphrase, expected) in [
            (WEB_EXPORT.to_owned(), "mauvaise-SECRET", "Phrase secrète incorrecte"),
            ("bonjour".to_owned(), WEB_PASSPHRASE, "pas un fichier de clés"),
            (armored("%%%"), WEB_PASSPHRASE, "abîmé"),
            (armored(&payload[..60]), WEB_PASSPHRASE, ""),
            (armored(""), WEB_PASSPHRASE, "abîmé"),
        ] {
            std::fs::write(&file, content).expect("fichier");
            let error = run_key_file(&client, request(KeyFileAction::Import, &file, passphrase)).await.expect_err("refus");
            // Tronqué, il peut aussi se lire comme une mauvaise phrase secrète : seul compte un refus propre.
            assert!(error.contains(expected) && !error.contains("SECRET"), "{expected} / {error}");
        }
        let missing = run_key_file(&client, request(KeyFileAction::Import, &dir.join("absent"), "x")).await;
        assert_eq!(missing, Err("Fichier introuvable.".to_owned()));
        assert!(run_key_file(&client, request(KeyFileAction::Import, &dir, "x")).await.is_err(), "un dossier");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_export_never_replaces_a_file_unless_asked_to() {
        let (client, dir) = client("keys-overwrite").await;
        let file = dir.join("cles.txt");
        std::fs::write(&file, "précieux").expect("fichier");
        let refused = run_key_file(&client, request(KeyFileAction::Export, &file, "phrase secrète")).await;
        assert!(refused.is_err_and(|m| m.contains("existe déjà")));
        assert_eq!(std::fs::read_to_string(&file).expect("lecture"), "précieux");

        let confirmed = KeyFileRequest { overwrite: true, ..request(KeyFileAction::Export, &file, "phrase secrète") };
        assert_eq!(run_key_file(&client, confirmed).await, Ok(KeyFileReport::Exported { keys: 0, path: file.clone() }));
        assert!(std::fs::read_to_string(&file).expect("lecture").starts_with("-----BEGIN"));
        let nowhere = run_key_file(&client, request(KeyFileAction::Export, &dir.join("absent/cles.txt"), "phrase secrète")).await;
        assert_eq!(nowhere, Err("Dossier introuvable.".to_owned()));
        assert!(run_key_file(&client, request(KeyFileAction::Export, &dir, "phrase secrète")).await.is_err_and(|m| m.contains("dossier")));
        let _ = std::fs::remove_dir_all(dir);
    }
}
