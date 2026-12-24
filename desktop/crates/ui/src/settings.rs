//! Réglages : état global lu par les vues, et fenêtre « Paramètres ». Un changement s'applique tout de suite à toutes les fenêtres ;
//! l'enregistrement revient à l'application, qui observe [`AppSettings`].

use std::sync::{Arc, OnceLock};

use domain::{Settings, ThemeMode, TypingStyle, WaifuId};
use gpui_kit::component::button::Button;
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::theme::{waifu_by_id, AccentChoice, Surfaces, ACCENT_COLORS, ACCENT_GRADIENTS, WAIFU_OPTIONS};
use crate::theme_gpui::{accent_background, install, Palette};

const VERSION: &str = concat!("WaifuChat ", env!("CARGO_PKG_VERSION"));
const META_TEXT_SIZE: f32 = 11.0;

/// Réglages en vigueur.
#[derive(Clone, Default)]
pub struct AppSettings {
    pub values: Settings,
    /// Dernier enregistrement échoué, à montrer dans la fenêtre.
    pub save_error: Option<String>,
}

impl Global for AppSettings {}

/// Réglages en vigueur ; les valeurs par défaut tant que rien n'a été appliqué.
pub fn current(cx: &App) -> Settings {
    cx.try_global::<AppSettings>().map(|settings| settings.values.clone()).unwrap_or_default()
}

/// Applique `values` : thème, accent et vues sont à jour au prochain rendu.
pub fn apply(values: Settings, cx: &mut App) {
    let accent = AccentChoice::parse(&values.accent).unwrap_or_default();
    install(values.theme, &accent, cx);
    cx.set_global(AppSettings { values, save_error: None });
}

pub fn report_save_error(message: String, cx: &mut App) {
    let values = current(cx);
    cx.set_global(AppSettings { values, save_error: Some(message) });
    cx.refresh_windows();
}

/// Modifie un réglage et l'applique.
pub(crate) fn change(edit: impl FnOnce(&mut Settings), cx: &mut App) {
    let mut values = current(cx);
    edit(&mut values);
    apply(values, cx);
}

/// Illustration embarquée (WebP 480×320 tiré de `src/assets/waifu/`).
pub fn waifu_image(id: WaifuId) -> Arc<Image> {
    static IMAGES: OnceLock<[Arc<Image>; 2]> = OnceLock::new();
    let [miku, airi] = IMAGES.get_or_init(|| {
        [include_bytes!("../assets/waifu/miku.webp").as_slice(), include_bytes!("../assets/waifu/airi.webp").as_slice()]
            .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Webp, bytes.to_vec())))
    });
    match id {
        WaifuId::Miku => miku.clone(),
        WaifuId::Airi => airi.clone(),
    }
}

/// Illustration ronde, de `side` px, nommée pour les lecteurs d'écran.
pub(crate) fn waifu_portrait(element_id: &'static str, id: WaifuId, side: f32) -> impl IntoElement {
    div()
        .id(element_id)
        .size(px(side))
        .flex_none()
        .child(img(waifu_image(id)).size(px(side)).rounded(px(side / 2.0)).object_fit(ObjectFit::Cover))
        .test_support()
        .aria_label(waifu_by_id(id).name)
}

/// Demande de fermeture de la fenêtre.
pub struct SettingsClosed;

pub struct SettingsView {
    focus: FocusHandle,
}

impl EventEmitter<SettingsClosed> for SettingsView {}

impl SettingsView {
    /// Prend le focus, pour que Échap ferme la fenêtre.
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        Self { focus }
    }

    fn section(title: &'static str, p: Palette) -> Div {
        div().flex_none().flex().flex_col().gap_2().child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title))
    }

    fn hint(text: &'static str, p: Palette) -> Div {
        div().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(text)
    }

    /// Case à choisir, à la souris ou au clavier ; bord à la couleur d'accent si elle est retenue.
    fn choice(
        id: impl Into<ElementId>,
        label: &str,
        selected: bool,
        p: Palette,
        cx: &mut Context<Self>,
        edit: impl Fn(&mut Settings) + 'static,
    ) -> Stateful<Div> {
        div()
            .id(id)
            .border_2()
            .border_color(if selected { p.accent } else { p.border })
            .rounded_md()
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|style| style.border_color(p.text))
            .on_click(cx.listener(move |_, _, _, cx| change(&edit, cx)))
            .aria_label(SharedString::from(if selected { format!("{label} [sélectionné]") } else { label.to_owned() }))
    }

    /// Interrupteur avec son titre et son explication.
    fn switch_row(name: &'static str, detail: &'static str, switch: Switch, p: Palette) -> Div {
        div()
            .flex()
            .items_center()
            .gap_3()
            .child(div().flex_1().min_w_0().child(div().text_sm().text_color(p.text).child(name)).child(Self::hint(detail, p)))
            .child(switch.accessibility_label(name))
    }

    fn themes(settings: &Settings, p: Palette, cx: &mut Context<Self>) -> Div {
        let themes = [("theme-dark", "Sombre", ThemeMode::Dark), ("theme-light", "Clair", ThemeMode::Light), ("theme-oled", "OLED", ThemeMode::Oled)];
        div().flex().gap_2().children(themes.map(|(id, label, mode)| {
            // Aperçu : barre latérale, fond et lignes de texte du thème proposé.
            let s = Surfaces::of(mode);
            let line = |width: f32, color: Hsla| div().h(px(4.0)).w(px(width)).rounded(px(2.0)).bg(color);
            Self::choice(id, label, settings.theme == mode, p, cx, move |settings| settings.theme = mode)
                .flex_1()
                .overflow_hidden()
                .child(
                    div()
                        .h(px(48.0))
                        .flex()
                        .bg(s.bg_primary.hsla())
                        .child(div().w(px(40.0)).h_full().bg(s.bg_secondary.hsla()).border_r_1().border_color(s.border.hsla()))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .p_2()
                                .child(line(40.0, p.accent))
                                .child(line(70.0, s.text_primary.hsla()))
                                .child(line(55.0, s.text_secondary.hsla())),
                        ),
                )
                .child(div().px_2().py_1().text_sm().text_color(p.text).child(label))
                .test_support()
        }))
    }

    fn accents(
        settings: &Settings,
        prefix: &'static str,
        presets: &'static [(&'static str, &'static str)],
        width: f32,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        // Une valeur illisible vaut l'accent par défaut : c'est lui qui est alors montré comme retenu.
        let chosen = AccentChoice::parse(&settings.accent).unwrap_or_default();
        div().flex().flex_wrap().gap_2().children(presets.iter().enumerate().filter_map(|(index, (label, css))| {
            let accent = AccentChoice::parse(css)?;
            let id = SharedString::from(format!("{prefix}-{index}"));
            Some(
                Self::choice(id, label, accent == chosen, p, cx, |settings| settings.accent = (*css).to_owned())
                    .p(px(2.0))
                    .when(accent != chosen, |this| this.border_color(p.panel))
                    .child(div().w(px(width)).h(px(24.0)).rounded_sm().bg(accent_background(&accent)))
                    .test_support(),
            )
        }))
    }

    fn waifus(settings: &Settings, p: Palette, cx: &mut Context<Self>) -> Div {
        let enabled = settings.waifu_enabled;
        div().flex().gap_2().children(WAIFU_OPTIONS.map(|waifu| {
            let id = match waifu.id {
                WaifuId::Miku => "waifu-miku",
                WaifuId::Airi => "waifu-airi",
            };
            Self::choice(id, waifu.name, settings.waifu == waifu.id, p, cx, move |settings| {
                if settings.waifu_enabled {
                    settings.waifu = waifu.id;
                }
            })
            .flex_1()
            .when(!enabled, |this| this.opacity(0.5).cursor_not_allowed())
            .overflow_hidden()
            .child(
                // En absolu : dans un enfant flex, l'image imposerait son ratio et dépasserait la hauteur voulue.
                div()
                    .relative()
                    .h(px(96.0))
                    .child(img(waifu_image(waifu.id)).absolute().top_0().left_0().size_full().object_fit(ObjectFit::Contain)),
            )
            .child(
                div()
                    .px_2()
                    .py_1()
                    .child(div().text_sm().text_color(p.text).child(waifu.name))
                    .child(Self::hint(waifu.tagline, p)),
            )
            .test_support()
        }))
    }

    fn typing_styles(settings: &Settings, p: Palette, cx: &mut Context<Self>) -> Div {
        let shown = settings.typing_waifu().map_or(TypingStyle::Dots, |_| TypingStyle::Waifu);
        let styles = [("typing-dots", "3 points", TypingStyle::Dots), ("typing-waifu", "Waifu", TypingStyle::Waifu)];
        div().flex().gap_2().children(styles.map(|(id, label, style)| {
            let available = style == TypingStyle::Dots || settings.waifu_enabled;
            Self::choice(id, label, shown == style, p, cx, move |settings| {
                if available {
                    settings.typing_style = style;
                }
            })
            .px_3()
            .py_1()
            .text_sm()
            .text_color(p.text)
            .when(!available, |this| this.opacity(0.5).cursor_not_allowed())
            .child(label)
            .test_support()
        }))
    }
}

impl Render for SettingsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let settings = current(cx);
        let save_error = cx.try_global::<AppSettings>().and_then(|settings| settings.save_error.clone());
        let waifu_switch = Switch::new("setting-waifu")
            .checked(settings.waifu_enabled)
            .on_click(|enabled, _, cx| change(|settings| settings.waifu_enabled = *enabled, cx));
        let session_switch = Switch::new("setting-volatile")
            .checked(!settings.persist_session)
            .on_click(|volatile, _, cx| change(|settings| settings.persist_session = !*volatile, cx));

        div()
            .id("settings-window")
            .track_focus(&self.focus)
            .absolute()
            .size_full()
            .occlude()
            .bg(p.scrim)
            .flex()
            .items_center()
            .justify_center()
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(SettingsClosed);
                }
            }))
            .child(
                div()
                    .w(px(560.0))
                    .max_h(relative(0.92))
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .bg(p.panel)
                    .border_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .p_4()
                            .child(div().flex_1().text_lg().text_color(p.text).child("Paramètres"))
                            .child(
                                Button::new("settings-close").label("Fermer").on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsClosed))),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px_4()
                            .pb_4()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .children(save_error.map(|message| {
                                let label = SharedString::from(message.clone());
                                div().id("settings-error").text_sm().text_color(p.error).child(message).test_support().aria_label(label)
                            }))
                            .child(
                                Self::section("Apparence", p)
                                    .child(Self::themes(&settings, p, cx))
                                    .child(Self::hint("Couleur d'accent", p))
                                    .child(Self::accents(&settings, "accent-color", &ACCENT_COLORS, 24.0, p, cx))
                                    .child(Self::accents(&settings, "accent-gradient", &ACCENT_GRADIENTS, 48.0, p, cx)),
                            )
                            .child(
                                Self::section("Waifu", p)
                                    .child(Self::switch_row(
                                        "Personnalisation waifu",
                                        "Remplace ton avatar, dans cette application seulement.",
                                        waifu_switch,
                                        p,
                                    ))
                                    .child(Self::waifus(&settings, p, cx)),
                            )
                            .child(
                                Self::section("Indicateur de frappe", p)
                                    .child(Self::hint("Ce qui s'anime quand quelqu'un écrit. Le choix « Waifu » demande la personnalisation.", p))
                                    .child(Self::typing_styles(&settings, p, cx)),
                            )
                            .child(Self::section("Session", p).child(Self::switch_row(
                                "Ne pas garder la session",
                                "À la fermeture, cet appareil est déconnecté et ses données locales effacées, clés de déchiffrement comprises. \
                                 Il te faudra ta clé de récupération pour relire l'historique chiffré.",
                                session_switch,
                                p,
                            )))
                            .child(Self::section("À propos", p).child(
                                div().id("settings-version").text_sm().text_color(p.text_secondary).child(VERSION).test_support().aria_label(VERSION),
                            ))
                            .test_support(),
                    ),
            )
            .test_support()
            .aria_label("Paramètres")
    }
}
