//! Raccourcis clavier de l'application : correspondance touches → action, et liste montrée dans les réglages.

use gpui_kit::Keystroke;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    Fullscreen,
    Settings,
    FindRoom,
    PreviousRoom,
    NextRoom,
    /// Modifier mon dernier message ; n'agit que dans le champ de message vide.
    EditLast,
    /// Fermer ou annuler ce qui est en cours.
    Dismiss,
}

/// Raccourcis, tels qu'affichés à l'utilisateur.
pub const SHORTCUTS: [(&str, &str); 9] = [
    ("F11", "Plein écran"),
    ("Ctrl+,", "Ouvrir ou fermer les réglages"),
    ("Ctrl+K", "Chercher un salon"),
    ("Alt+↑ / Alt+↓", "Salon précédent / suivant"),
    ("↑", "Modifier mon dernier message (champ vide)"),
    ("Échap", "Fermer, ou annuler la modification en cours"),
    ("Entrée", "Envoyer"),
    ("Maj+Entrée", "Aller à la ligne"),
    ("Ctrl+Z", "Annuler la frappe"),
];

/// Raccourci déclenché par `key` ; toute touche de modification en trop l'annule (`Ctrl+Maj+K` n'est pas `Ctrl+K`).
pub fn shortcut_of(key: &Keystroke) -> Option<Shortcut> {
    let m = key.modifiers;
    let none = !(m.control || m.alt || m.shift || m.platform || m.function);
    // Ctrl, ou Cmd sur macOS. Sur certains claviers, « , » demande Maj : elle est alors tolérée.
    let command = if cfg!(target_os = "macos") { m.platform } else { m.control } && !m.alt;
    let alt = m.alt && !(m.control || m.shift || m.platform);
    match key.key.as_str() {
        "f11" if none => Some(Shortcut::Fullscreen),
        "escape" if none => Some(Shortcut::Dismiss),
        "up" if none => Some(Shortcut::EditLast),
        "up" if alt => Some(Shortcut::PreviousRoom),
        "down" if alt => Some(Shortcut::NextRoom),
        "," if command => Some(Shortcut::Settings),
        "k" if command && !m.shift => Some(Shortcut::FindRoom),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(keys: &'static str) -> Option<Shortcut> {
        shortcut_of(&Keystroke::parse(keys).expect("touche"))
    }

    #[test]
    fn each_combination_has_its_action() {
        assert_eq!(of("f11"), Some(Shortcut::Fullscreen));
        assert_eq!(of("escape"), Some(Shortcut::Dismiss));
        assert_eq!(of("up"), Some(Shortcut::EditLast));
        assert_eq!(of("alt-up"), Some(Shortcut::PreviousRoom));
        assert_eq!(of("alt-down"), Some(Shortcut::NextRoom));
        assert_eq!(of("ctrl-,"), Some(Shortcut::Settings));
        assert_eq!(of("ctrl-k"), Some(Shortcut::FindRoom));
    }

    #[test]
    fn ordinary_typing_and_other_combinations_are_left_alone() {
        for keys in ["k", ",", "down", "enter", "shift-up", "ctrl-shift-k", "alt-shift-up", "ctrl-alt-k", "shift-f11", "shift-escape"] {
            assert_eq!(of(keys), None, "{keys}");
        }
    }
}
