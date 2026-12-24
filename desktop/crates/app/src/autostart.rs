//! Lancement à l'ouverture de session : entrée XDG sous Linux, clé `Run` du registre sous Windows (par `reg.exe`, sans
//! dépendance). Nom distinct de celui de l'application Electron : les deux peuvent cohabiter.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

const DESKTOP_ENTRY: &str = "waifuchat-natif.desktop";
const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "WaifuChat Native";

/// État actuel ; `None` : système non pris en charge.
pub fn is_enabled() -> Option<bool> {
    if cfg!(target_os = "linux") {
        Some(desktop_entry()?.exists())
    } else if cfg!(windows) {
        Some(reg(&["query", RUN_KEY, "/v", RUN_VALUE]).ok()?)
    } else {
        None
    }
}

/// Active ou désactive le lancement automatique. `Err` : message affichable.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let failed = |err: std::io::Error| format!("Lancement au démarrage inchangé : {err}.");
    let program = program().map_err(failed)?;
    if cfg!(target_os = "linux") {
        let entry = desktop_entry().ok_or("Lancement au démarrage inchangé : dossier de configuration introuvable.")?;
        write_entry(&entry, enabled.then_some(program.as_path())).map_err(failed)
    } else if cfg!(windows) {
        let command = format!("\"{}\"", program.display());
        let arguments: &[&str] = if enabled {
            &["add", RUN_KEY, "/v", RUN_VALUE, "/t", "REG_SZ", "/d", &command, "/f"]
        } else {
            &["delete", RUN_KEY, "/v", RUN_VALUE, "/f"]
        };
        match reg(arguments).map_err(failed)? {
            true => Ok(()),
            false => Err("Lancement au démarrage inchangé : le registre a refusé la modification.".to_owned()),
        }
    } else {
        Err("Le lancement au démarrage n'est pas pris en charge sur ce système.".to_owned())
    }
}

/// Programme à lancer. Une AppImage s'exécute depuis un montage temporaire : `$APPIMAGE` est le chemin stable du fichier.
fn program() -> std::io::Result<PathBuf> {
    match std::env::var_os("APPIMAGE").filter(|path| !path.is_empty()) {
        Some(path) => Ok(path.into()),
        None => std::env::current_exe(),
    }
}

fn desktop_entry() -> Option<PathBuf> {
    dirs::config_dir().map(|dir| dir.join("autostart").join(DESKTOP_ENTRY))
}

/// Écrit l'entrée qui lance `program`, ou la supprime (`None`).
fn write_entry(entry: &Path, program: Option<&Path>) -> std::io::Result<()> {
    let Some(program) = program else {
        return match std::fs::remove_file(entry) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(err),
            _ => Ok(()),
        };
    };
    if let Some(dir) = entry.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(entry, entry_content(program)?)
}

fn entry_content(program: &Path) -> std::io::Result<String> {
    let program = program.to_str().filter(|path| !path.contains(['\n', '\r'])).ok_or(std::io::ErrorKind::InvalidFilename)?;
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName=WaifuChat\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        exec_argument(program)
    ))
}

/// Argument `Exec` : guillemets, `\` devant `"`, `` ` ``, `$` et `\` (doublé, car la valeur elle-même est échappée), `%%` pour `%`.
fn exec_argument(argument: &str) -> String {
    let mut quoted = String::from("\"");
    for c in argument.chars() {
        match c {
            '\\' => quoted.push_str(r"\\\\"),
            '"' | '`' | '$' => {
                quoted.push_str(r"\\");
                quoted.push(c);
            }
            '%' => quoted.push_str("%%"),
            c => quoted.push(c),
        }
    }
    quoted + "\""
}

/// Lance `reg.exe` par son chemin complet, sans fenêtre de console ; `true` s'il a réussi.
fn reg(arguments: &[&str]) -> std::io::Result<bool> {
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
    let mut command = Command::new(PathBuf::from(root).join("System32").join("reg.exe"));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    Ok(command.args(arguments).output()?.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entry_is_written_then_removed() {
        let dir = std::env::temp_dir().join(format!("waifu-autostart-{}", std::process::id()));
        let entry = dir.join("autostart").join(DESKTOP_ENTRY);
        write_entry(&entry, Some(Path::new("/opt/Waifu Chat/app.AppImage"))).expect("écriture");
        let content = std::fs::read_to_string(&entry).expect("entrée");
        assert!(content.starts_with("[Desktop Entry]\nType=Application\n"));
        assert!(content.contains("\nExec=\"/opt/Waifu Chat/app.AppImage\"\n"), "{content}");
        write_entry(&entry, None).expect("suppression");
        assert!(!entry.exists());
        write_entry(&entry, None).expect("déjà absente : sans erreur");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_path_cannot_add_a_command_or_a_line() {
        assert_eq!(exec_argument(r#"/a "b" $HOME `id` 100% \c"#), r#""/a \\"b\\" \\$HOME \\`id\\` 100%% \\\\c""#);
        assert!(entry_content(Path::new("/a\nExec=evil")).is_err());
    }
}
