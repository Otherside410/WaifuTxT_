//! Fichier de clés de salon : export et import protégés par une phrase secrète.
//!
//! [`Passphrase`] suit les règles de [`crate::RecoveryKey`] : ni `Clone`, ni affichage en clair, mémoire écrasée à la libération.

use std::fmt;
use std::path::{Path, PathBuf};

/// Longueur minimale d'une phrase secrète d'export, en caractères : le fichier peut être attaqué hors ligne, sans limite d'essais.
pub const MIN_PASSPHRASE_CHARS: usize = 8;
/// Nom proposé pour un export.
pub const KEY_FILE_NAME: &str = "waifuchat-cles.txt";

/// Phrase secrète d'un fichier de clés. Accès au texte uniquement via [`Passphrase::expose`].
pub struct Passphrase(String);

impl Passphrase {
    pub fn new(text: String) -> Self {
        Self(text)
    }

    /// Texte brut, à passer tel quel au SDK ; ne jamais le journaliser ni l'afficher.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Passphrase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Passphrase(<masquée>)")
    }
}

impl Drop for Passphrase {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyFileAction {
    Export,
    Import,
}

/// Export ou import prêt à être exécuté.
#[derive(Debug)]
pub struct KeyFileRequest {
    pub action: KeyFileAction,
    pub path: PathBuf,
    pub passphrase: Passphrase,
    /// Export : remplacer un fichier existant (le sélecteur du système l'a déjà fait confirmer).
    pub overwrite: bool,
}

/// Valide la saisie. `home` sert à développer `~/` ; `confirmation` n'est lue que pour un export. La phrase secrète n'est pas
/// rognée : un espace au bord en fait partie.
pub fn validate_key_file(
    action: KeyFileAction,
    path: &str,
    passphrase: Passphrase,
    confirmation: &Passphrase,
    home: Option<&Path>,
) -> Result<KeyFileRequest, String> {
    let typed = path.trim();
    if typed.is_empty() {
        return Err("Choisis un fichier.".to_owned());
    }
    let path = match (typed.strip_prefix("~/"), home) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(typed),
    };
    if !path.is_absolute() {
        return Err("Indique un chemin complet, par exemple ~/Documents/waifuchat-cles.txt.".to_owned());
    }
    if passphrase.expose().is_empty() {
        return Err("Saisis la phrase secrète.".to_owned());
    }
    if action == KeyFileAction::Export {
        if passphrase.expose().chars().count() < MIN_PASSPHRASE_CHARS {
            return Err(format!("Phrase secrète trop courte : {MIN_PASSPHRASE_CHARS} caractères au moins."));
        }
        if passphrase.expose() != confirmation.expose() {
            return Err("Les deux phrases secrètes ne sont pas identiques.".to_owned());
        }
    }
    Ok(KeyFileRequest { action, path, passphrase, overwrite: false })
}

/// Résultat d'un export ou d'un import réussi.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyFileReport {
    Exported { keys: usize, path: PathBuf },
    /// `total` : clés lues dans le fichier ; `imported` : celles que cet appareil n'avait pas (ou en moins complet).
    Imported { imported: usize, total: usize },
}

impl KeyFileReport {
    pub fn message(&self) -> String {
        let keys = |n: usize| if n > 1 { format!("{n} clés") } else { format!("{n} clé") };
        match self {
            Self::Exported { keys: 0, path } => {
                format!("Fichier écrit ({}), mais cet appareil n'a encore aucune clé.", path.display())
            }
            Self::Exported { keys: n, path } => {
                format!("Export terminé : {} dans {}. Garde le fichier et la phrase secrète en lieu sûr.", keys(*n), path.display())
            }
            Self::Imported { total: 0, .. } => "Le fichier ne contient aucune clé.".to_owned(),
            Self::Imported { imported, total } if imported == total => format!("Import terminé : {}.", keys(*total)),
            Self::Imported { imported, total } => format!(
                "Import terminé : {} sur {total}. Les autres étaient déjà connues de cet appareil, ou inutilisables.",
                keys(*imported)
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret(text: &str) -> Passphrase {
        Passphrase::new(text.to_owned())
    }

    /// Chemin complet sur ce système : Windows exige un lecteur, `/a` y est relatif.
    const FILE: &str = if cfg!(windows) { r"C:\a\cles.txt" } else { "/a/cles.txt" };

    fn home() -> &'static Path {
        Path::new(if cfg!(windows) { r"C:\Users\a" } else { "/home/a" })
    }

    fn check(action: KeyFileAction, path: &str, pass: &str, again: &str) -> Result<PathBuf, String> {
        validate_key_file(action, path, secret(pass), &secret(again), Some(home())).map(|request| request.path)
    }

    #[test]
    fn the_passphrase_never_appears_in_debug_output() {
        let request = validate_key_file(KeyFileAction::Import, FILE, secret("tres-SECRET"), &secret(""), None).expect("valide");
        assert!(!format!("{request:?}").contains("SECRET"));
        assert!(!format!("{:?}", secret("tres-SECRET")).contains("SECRET"));
        assert_eq!(request.passphrase.expose(), "tres-SECRET");
    }

    #[test]
    fn an_export_needs_a_long_enough_confirmed_passphrase() {
        let export = |pass: &str, again: &str| check(KeyFileAction::Export, FILE, pass, again);
        assert_eq!(export("éééééééé", "éééééééé"), Ok(PathBuf::from(FILE)));
        assert!(export("", "").is_err_and(|m| m.contains("Saisis")));
        assert!(export("1234567", "1234567").is_err_and(|m| m.contains("trop courte")));
        assert!(export("12345678", "12345678 ").is_err_and(|m| m.contains("identiques")), "les espaces comptent");
    }

    #[test]
    fn an_import_accepts_any_non_empty_passphrase_without_confirmation() {
        assert!(check(KeyFileAction::Import, FILE, "x", "").is_ok(), "un fichier d'Element peut avoir une phrase courte");
        assert!(check(KeyFileAction::Import, FILE, "", "").is_err_and(|m| m.contains("Saisis")));
    }

    #[test]
    fn a_path_is_complete_and_the_home_folder_is_expanded() {
        let import = |path: &str| check(KeyFileAction::Import, path, "x", "");
        assert_eq!(import(" ~/cles.txt "), Ok(home().join("cles.txt")));
        assert_eq!(import(FILE), Ok(PathBuf::from(FILE)));
        let middle = home().join("~").join("cles.txt");
        assert_eq!(import(&middle.to_string_lossy()), Ok(middle), "seul un « ~/ » initial est développé");
        #[cfg(windows)]
        assert!(import("/a/cles.txt").is_err(), "sans lecteur, le chemin n'est pas complet");
        for refused in ["", "  ", "cles.txt", "./cles.txt", "~autre/cles.txt"] {
            assert!(import(refused).is_err(), "{refused:?}");
        }
    }

    #[test]
    fn reports_say_how_many_keys_were_handled() {
        let imported = |imported, total| KeyFileReport::Imported { imported, total }.message();
        assert_eq!(imported(3, 3), "Import terminé : 3 clés.");
        assert!(imported(1, 5).starts_with("Import terminé : 1 clé sur 5."));
        assert!(imported(0, 0).contains("aucune clé"));
        let exported = |keys| KeyFileReport::Exported { keys, path: "/a/b".into() }.message();
        assert!(exported(2).contains("2 clés dans /a/b") && exported(0).contains("aucune clé"));
    }
}
