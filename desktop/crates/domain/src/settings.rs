//! Réglages de l'utilisateur, et leur forme écrite (`cle=valeur`, une ligne chacun ; rien de secret).

/// Mode de thème : sombre par défaut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    #[default]
    Dark,
    Light,
    Oled,
}

/// Illustration « waifu » optionnelle (`src/lib/waifu.ts:1-29`) : `miku` par défaut.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum WaifuId {
    #[default]
    Miku,
    Airi,
}

/// Ce qui accompagne « Alice écrit… ».
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TypingStyle {
    #[default]
    Dots,
    Waifu,
}

/// Accent par défaut, écrit comme sur le web.
pub const DEFAULT_ACCENT: &str = "#ff2d78";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub theme: ThemeMode,
    /// Couleur `#rrggbb` ou `linear-gradient(…)`, comme sur le web. Une valeur que l'interface ne sait pas lire donne l'accent
    /// par défaut.
    pub accent: String,
    /// La waifu remplace mon avatar, sur cet appareil seulement.
    pub waifu_enabled: bool,
    pub waifu: WaifuId,
    pub typing_style: TypingStyle,
    /// Garder la session sur le disque ; sinon elle ne vit que le temps de l'application.
    pub persist_session: bool,
    /// Notifications de bureau pour les nouveaux messages.
    pub notifications: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::default(),
            accent: DEFAULT_ACCENT.to_owned(),
            waifu_enabled: false,
            waifu: WaifuId::default(),
            typing_style: TypingStyle::default(),
            persist_session: true,
            notifications: true,
        }
    }
}

const THEMES: [(ThemeMode, &str); 3] = [(ThemeMode::Dark, "sombre"), (ThemeMode::Light, "clair"), (ThemeMode::Oled, "oled")];
const WAIFUS: [(WaifuId, &str); 2] = [(WaifuId::Miku, "miku"), (WaifuId::Airi, "airi")];
const TYPING_STYLES: [(TypingStyle, &str); 2] = [(TypingStyle::Dots, "points"), (TypingStyle::Waifu, "waifu")];
const SWITCH: [(bool, &str); 2] = [(true, "oui"), (false, "non")];

fn name<T: Copy + PartialEq>(names: &[(T, &'static str)], value: T) -> &'static str {
    names.iter().find(|(known, _)| *known == value).map_or("", |(_, name)| name)
}

/// Remplace `slot` si `text` est une valeur connue ; sinon le défaut reste.
fn read<T: Copy>(names: &[(T, &'static str)], text: &str, slot: &mut T) {
    if let Some((value, _)) = names.iter().find(|(_, name)| *name == text) {
        *slot = *value;
    }
}

impl Settings {
    pub fn to_text(&self) -> String {
        format!(
            "theme={}\naccent={}\nwaifu={}\nwaifu_choisie={}\nfrappe={}\ngarder_session={}\nnotifications={}\n",
            name(&THEMES, self.theme),
            self.accent,
            name(&SWITCH, self.waifu_enabled),
            name(&WAIFUS, self.waifu),
            name(&TYPING_STYLES, self.typing_style),
            name(&SWITCH, self.persist_session),
            name(&SWITCH, self.notifications),
        )
    }

    /// Lit `text` ; une ligne absente, inconnue ou illisible laisse la valeur par défaut, sans gêner les autres.
    pub fn from_text(text: &str) -> Self {
        let mut settings = Self::default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let value = value.trim();
            match key.trim() {
                "theme" => read(&THEMES, value, &mut settings.theme),
                "accent" if !value.is_empty() => settings.accent = value.to_owned(),
                "waifu" => read(&SWITCH, value, &mut settings.waifu_enabled),
                "waifu_choisie" => read(&WAIFUS, value, &mut settings.waifu),
                "frappe" => read(&TYPING_STYLES, value, &mut settings.typing_style),
                "garder_session" => read(&SWITCH, value, &mut settings.persist_session),
                "notifications" => read(&SWITCH, value, &mut settings.notifications),
                _ => {}
            }
        }
        settings
    }

    /// Waifu à montrer pendant la frappe ; comme sur le web, seulement si la personnalisation est activée.
    pub fn typing_waifu(&self) -> Option<WaifuId> {
        (self.waifu_enabled && self.typing_style == TypingStyle::Waifu).then_some(self.waifu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_setting_survives_a_round_trip() {
        for theme in [ThemeMode::Dark, ThemeMode::Light, ThemeMode::Oled] {
            for (flag, waifu, typing_style) in [(true, WaifuId::Airi, TypingStyle::Waifu), (false, WaifuId::Miku, TypingStyle::Dots)] {
                let settings = Settings {
                    theme,
                    accent: "linear-gradient(135deg, #a259ff 0%, #4dabf7 100%)".to_owned(),
                    waifu_enabled: flag,
                    waifu,
                    typing_style,
                    persist_session: !flag,
                    notifications: flag,
                };
                assert_eq!(Settings::from_text(&settings.to_text()), settings);
            }
        }
    }

    #[test]
    fn missing_or_unknown_values_fall_back_one_by_one() {
        assert_eq!(Settings::from_text(""), Settings::default());
        assert!(Settings::default().persist_session, "la session est gardée par défaut");
        let read = Settings::from_text("theme=mauve\nbruit\naccent=\nfutur=1\ngarder_session=peut-être\r\n waifu = oui \r\n");
        assert_eq!(read, Settings { waifu_enabled: true, ..Settings::default() });
    }

    #[test]
    fn the_typing_waifu_needs_the_personalization() {
        let mut settings = Settings { typing_style: TypingStyle::Waifu, waifu: WaifuId::Airi, ..Settings::default() };
        assert_eq!(settings.typing_waifu(), None);
        settings.waifu_enabled = true;
        assert_eq!(settings.typing_waifu(), Some(WaifuId::Airi));
        settings.typing_style = TypingStyle::Dots;
        assert_eq!(settings.typing_waifu(), None);
    }
}
