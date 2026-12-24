//! Cadre de la fenêtre : barre de titre dessinée par l'application (réduire, agrandir, fermer) et F11. La bordure et les
//! zones de redimensionnement viennent de `Root`, que `gpui_kit::open_window` pose autour de toute vue.
//!
//! Sous Linux, le système peut imposer ses propres décorations (X11 sans compositeur, certains compositeurs Wayland) : la barre
//! maison disparaît alors, pour ne pas en montrer deux.

use gpui_kit::component::TitleBar;
use gpui_kit::*;

use crate::shortcuts::{shortcut_of, Shortcut};
use crate::theme_gpui::Palette;

pub struct WindowFrame {
    content: AnyView,
    _keys: Subscription,
}

impl WindowFrame {
    /// Encadre `content`, la vue de l'application.
    pub fn new(content: impl Into<AnyView>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Avant tout champ de saisie, et même sans élément focalisé.
        let this_window = window.window_handle();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == this_window && shortcut_of(&event.keystroke) == Some(Shortcut::Fullscreen) {
                window.toggle_fullscreen();
                window.refresh();
                cx.stop_propagation();
            }
        });
        Self { content: content.into(), _keys: keys }
    }

    /// Options de fenêtre qui vont avec ce cadre.
    pub fn window_options(title: &str) -> WindowOptions {
        let options = TitleBar::window_options();
        WindowOptions {
            titlebar: options.titlebar.map(|titlebar| TitlebarOptions { title: Some(title.to_owned().into()), ..titlebar }),
            window_decorations: Some(WindowDecorations::Client),
            ..options
        }
    }

    /// Barre visible ? Pas en plein écran, ni si le système dessine la sienne (Linux).
    fn shows_title_bar(window: &Window) -> bool {
        let system_bar = cfg!(target_os = "linux") && matches!(window.window_decorations(), Decorations::Server);
        !window.is_fullscreen() && !system_bar
    }
}

impl Render for WindowFrame {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let bar = Self::shows_title_bar(window).then(|| {
            TitleBar::new().child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text_secondary).child("WaifuChat"))
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.background)
            .children(bar)
            .child(div().id("window-content").flex_1().min_h_0().w_full().child(self.content.clone()).test_support())
    }
}
