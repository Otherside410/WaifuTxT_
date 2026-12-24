//! Fichier des réglages, dans le dossier de données, hors du dossier de session : une déconnexion ne l'efface pas.

use std::path::Path;

use domain::Settings;

const SETTINGS_FILE: &str = "reglages.txt";

/// Fichier absent ou illisible : valeurs par défaut.
pub fn load(data_dir: &Path) -> Settings {
    std::fs::read_to_string(data_dir.join(SETTINGS_FILE)).map(|text| Settings::from_text(&text)).unwrap_or_default()
}

/// Écrit à côté puis met en place : un arrêt en pleine écriture ne perd pas les réglages précédents.
pub fn save(data_dir: &Path, settings: &Settings) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let partial = data_dir.join(format!("{SETTINGS_FILE}.partiel"));
    std::fs::write(&partial, settings.to_text())?;
    std::fs::rename(&partial, data_dir.join(SETTINGS_FILE))
}

#[cfg(test)]
mod tests {
    use domain::ThemeMode;

    use super::*;

    #[test]
    fn settings_are_found_again_at_the_next_start() {
        let dir = std::env::temp_dir().join(format!("waifu-reglages-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load(&dir), Settings::default(), "premier lancement");
        let mut chosen = Settings { theme: ThemeMode::Light, persist_session: false, notifications: false, ..Settings::default() };
        save(&dir, &chosen).expect("écriture");
        assert_eq!(load(&dir), chosen);
        chosen.theme = ThemeMode::Oled;
        save(&dir, &chosen).expect("remplacement");
        assert_eq!(load(&dir), chosen);
        std::fs::write(dir.join(SETTINGS_FILE), [0xff, 0x00]).expect("écriture");
        assert_eq!(load(&dir), Settings::default(), "fichier illisible");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
