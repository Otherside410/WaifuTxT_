//! Frontière GPUI des tokens : `WaifuTheme` devient un global, `Palette` en donne les couleurs aux vues en `Hsla`,
//! et `install` copie les mêmes tokens dans `gpui_component::Theme` pour que `Input`, `Textarea` et `Button` les lisent.

use gpui_kit::component::{Theme, ThemeMode as KitMode, ThemeToken};
use gpui_kit::*;

use crate::theme::{AccentChoice, Rgba, Surfaces, ThemeMode, WaifuTheme};

impl Global for WaifuTheme {}

impl Rgba {
    /// Couleur GPUI équivalente (alpha conservé).
    pub fn hsla(self) -> Hsla {
        gpui_kit::rgba(u32::from_be_bytes([self.0, self.1, self.2, self.3])).into()
    }
}

/// Remplissage d'un accent : uni, ou dégradé de sa première à sa dernière couleur (GPUI n'en accepte que deux).
pub fn accent_background(accent: &AccentChoice) -> Background {
    match accent {
        AccentChoice::Solid(base) => base.hsla().into(),
        AccentChoice::Gradient { angle_deg, stops, base, .. } => match (stops.first(), stops.last()) {
            (Some(from), Some(to)) => {
                linear_gradient(*angle_deg, linear_color_stop(from.1.hsla(), from.0), linear_color_stop(to.1.hsla(), to.0))
            }
            _ => base.hsla().into(),
        },
    }
}

/// Couleurs que lisent les vues de WaifuChat, dérivées du `WaifuTheme` courant.
#[derive(Clone, Copy)]
pub struct Palette {
    pub background: Hsla,
    pub panel: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub text_secondary: Hsla,
    pub accent: Hsla,
    /// Remplissage à la couleur d'accent (dégradé compris), et texte posé dessus.
    pub accent_fill: Background,
    pub on_accent: Hsla,
    pub error: Hsla,
    pub link: Hsla,
    pub mention: Hsla,
    pub mention_bg: Hsla,
    pub info: Hsla,
    /// Fond des champs de saisie (`bg-bg-tertiary`) : posé explicitement, le kit ne rend que 30 % de `input`.
    pub field: Hsla,
    pub scrim: Hsla,
    /// Pastille de présence : en ligne (succès), absent (avertissement), hors ligne (texte secondaire).
    pub presence_online: Hsla,
    pub presence_away: Hsla,
    pub presence_offline: Hsla,
    /// Couleurs des disques d'initiales (repli sans photo), toutes tirées du thème ; choisies par `grouping::avatar_slot`.
    pub avatar_fallbacks: [Hsla; 6],
    /// Initiales posées sur ces disques : toujours foncées, les disques sont clairs dans tous les thèmes.
    pub avatar_text: Hsla,
}

impl Palette {
    /// Sans `install` (tests de vues, harnais), le thème sombre par défaut s'applique.
    pub fn of(cx: &App) -> Self {
        match cx.try_global::<WaifuTheme>() {
            Some(theme) => Self::from_theme(theme),
            None => Self::from_theme(&WaifuTheme::new(ThemeMode::Dark, &AccentChoice::default())),
        }
    }

    pub fn from_theme(t: &WaifuTheme) -> Self {
        let s = &t.surfaces;
        Self {
            background: s.bg_primary.hsla(),
            panel: s.bg_secondary.hsla(),
            hover: s.bg_hover.hsla(),
            selected: s.bg_active.hsla(),
            border: s.border.hsla(),
            text: s.text_primary.hsla(),
            text_secondary: s.text_secondary.hsla(),
            accent: t.accent.base.hsla(),
            accent_fill: accent_background(&t.accent_choice),
            on_accent: t.accent_choice.on_accent().hsla(),
            error: t.error_text().hsla(),
            link: t.accent.link.hsla(),
            mention: t.accent.mention.hsla(),
            mention_bg: t.accent.mention_bg.hsla(),
            info: t.status.info.hsla(),
            field: s.bg_tertiary.hsla(),
            avatar_fallbacks: [
                t.accent.base.hsla(),
                t.status.success.hsla(),
                t.status.info.hsla(),
                t.status.warning.hsla(),
                t.status.danger.hsla(),
                t.accent.link.hsla(),
            ],
            avatar_text: Surfaces::of(ThemeMode::Dark).bg_primary.hsla(),
            presence_online: t.status.success.hsla(),
            presence_away: t.status.warning.hsla(),
            presence_offline: s.text_secondary.hsla(),
            scrim: Rgba::hex_a(0x000000b0).hsla(),
        }
    }
}

fn kit_mode(mode: ThemeMode) -> KitMode {
    match mode {
        ThemeMode::Light => KitMode::Light,
        ThemeMode::Dark | ThemeMode::Oled => KitMode::Dark,
    }
}

/// Pose le global `WaifuTheme`, passe le kit dans le même mode
/// puis copie les tokens dans ses couleurs (correspondance de `UI-MAPPING.md` §3.3). Peut être rappelée à tout moment :
/// les fenêtres ouvertes sont redessinées.
pub fn install(mode: ThemeMode, accent: &AccentChoice, cx: &mut App) {
    let waifu = WaifuTheme::new(mode, accent);
    Theme::change(kit_mode(mode), None, cx);
    Theme::update(cx, |theme| {
        apply(&waifu, &mut theme.colors);
        if let AccentChoice::Gradient { .. } = accent {
            let fill = accent_background(accent);
            let (base, hover) = (theme.colors.primary, theme.colors.primary_hover);
            theme.tokens.primary = ThemeToken::new(base, fill);
            theme.tokens.button_primary = ThemeToken::new(base, fill);
            theme.tokens.button_primary_active = ThemeToken::new(base, fill);
            theme.tokens.button_primary_hover = ThemeToken::new(hover, fill.opacity(0.9));
        }
    });
    cx.set_global(waifu);
}

/// Champs de `ThemeColor` renseignés par [`apply`] (consignés dans le rapport).
pub fn apply(w: &WaifuTheme, c: &mut gpui_kit::component::ThemeColor) {
    let s = &w.surfaces;
    let (bg1, bg2, bg3) = (s.bg_primary.hsla(), s.bg_secondary.hsla(), s.bg_tertiary.hsla());
    let (hover, active) = (s.bg_hover.hsla(), s.bg_active.hsla());
    let (text, text2, border) = (s.text_primary.hsla(), s.text_secondary.hsla(), s.border.hsla());
    let base = w.accent.base.hsla();
    let accent_hover = w.accent.hover.hsla();

    c.background = bg1;
    c.foreground = text;
    c.border = border;
    c.input = bg3;
    c.muted = bg3;
    c.secondary = bg3;
    c.secondary_hover = hover;
    c.secondary_active = active;
    c.secondary_foreground = text;
    c.muted_foreground = text2;
    c.accent = hover;
    c.accent_foreground = text;
    c.list = bg1;
    c.list_hover = hover;
    c.list_active = active;
    c.primary = base;
    c.primary_hover = accent_hover;
    c.primary_active = base;
    let on_accent = w.accent_choice.on_accent().hsla();
    c.primary_foreground = on_accent;
    c.ring = base;
    c.caret = base;
    c.link = w.accent.link.hsla();
    c.link_hover = w.accent.link_hover.hsla();
    c.selection = w.accent.dim.hsla();
    c.popover = bg2;
    c.popover_foreground = text;
    c.sidebar = bg2;
    c.sidebar_foreground = text;
    c.sidebar_border = border;
    c.title_bar = bg1;
    c.title_bar_border = border;
    c.scrollbar = s.scrollbar_track.hsla();
    c.scrollbar_thumb = s.scrollbar_thumb.hsla();
    c.success = w.status.success.hsla();
    c.danger = w.status.danger.hsla();
    c.warning = w.status.warning.hsla();
    c.info = w.status.info.hsla();

    // Boutons : le kit lit des champs `button*` distincts de `primary` / `secondary`.
    let white = gpui_kit::white();
    c.button = bg3;
    c.button_hover = hover;
    c.button_active = active;
    c.button_foreground = text;
    c.button_primary = base;
    c.button_primary_hover = accent_hover;
    c.button_primary_active = base;
    c.button_primary_foreground = on_accent;
    c.button_secondary = bg3;
    c.button_secondary_hover = hover;
    c.button_secondary_active = active;
    c.button_secondary_foreground = text;
    c.button_danger = c.danger;
    c.button_danger_hover = c.danger;
    c.button_danger_active = c.danger;
    c.button_danger_foreground = white;
}
