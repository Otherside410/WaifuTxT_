//! Fenêtre « Paramètres » (GH62) : sections, thème et accent appliqués aussitôt, waifu, indicateur de frappe, session. Rien n'est écrit
//! sur le disque ici : l'enregistrement est testé dans `app`.

mod common;

use common::{close_modal_and_open, open_login, open_main};
use domain::{RoomId, Settings, ThemeMode, TimelineUpdate, TypingStyle, WaifuId, DEFAULT_ACCENT};
use gpui_kit::base::Root;
use gpui_kit::component::ActiveTheme;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{point, px, AppContext, BorrowAppContext, Keystroke, ScrollDelta, TestAppContext, WindowHandle};
use ui::settings::{apply, current, report_save_error, AppSettings};
use ui::theme::{Rgba, Surfaces, ACCENT_GRADIENTS};
use ui::{Palette, WaifuTheme};

type Handle = WindowHandle<Root>;

fn click(cx: &mut TestAppContext, handle: Handle, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
}

fn label(cx: &mut TestAppContext, handle: Handle, id: &'static str) -> Option<String> {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|found| found.label().unwrap_or_default().to_owned())
    })
    .expect("fenêtre")
}

fn settings(cx: &mut TestAppContext) -> Settings {
    cx.update(|cx| current(cx))
}

fn open_settings(cx: &mut TestAppContext) -> Handle {
    let (handle, _view) = open_main(cx, false);
    click(cx, handle, "settings-open");
    handle
}

#[gpui_kit::test]
fn the_window_shows_every_section_and_closes_with_escape_or_its_button(cx: &mut TestAppContext) {
    let handle = open_settings(cx);
    for id in ["theme-dark", "accent-color-0", "accent-gradient-0", "waifu-miku", "typing-dots", "setting-volatile"] {
        assert!(label(cx, handle, id).is_some(), "{id}");
    }
    assert_eq!(label(cx, handle, "settings-version"), Some(format!("WaifuChat {}", env!("CARGO_PKG_VERSION"))));
    assert_eq!(label(cx, handle, "theme-dark").as_deref(), Some("Sombre [sélectionné]"));
    assert_eq!(label(cx, handle, "accent-color-0").as_deref(), Some("Rose (défaut) [sélectionné]"));

    let escape = Keystroke::parse("escape").expect("touche");
    cx.update_window(handle.into(), |_, window, cx| window.dispatch_keystroke(escape, cx)).expect("fenêtre");
    cx.run_until_parked();
    assert_eq!(label(cx, handle, "settings-window"), None);
    click(cx, handle, "settings-open");
    click(cx, handle, "settings-close");
    assert_eq!(label(cx, handle, "settings-window"), None);
    assert_eq!(settings(cx), Settings::default(), "ouvrir et fermer ne change rien");
}

#[gpui_kit::test]
fn a_theme_is_applied_at_once_to_our_views_and_to_the_kit(cx: &mut TestAppContext) {
    let handle = open_settings(cx);
    for (id, mode) in [("theme-light", ThemeMode::Light), ("theme-oled", ThemeMode::Oled), ("theme-dark", ThemeMode::Dark)] {
        click(cx, handle, id);
        let background = Surfaces::of(mode).bg_primary.hsla();
        cx.update(|cx| {
            assert_eq!(current(cx).theme, mode);
            assert_eq!(Palette::of(cx).background, background, "{mode:?}");
            assert_eq!(cx.theme().background, background, "{mode:?}, composants du kit");
            assert_eq!(cx.theme().is_dark(), mode != ThemeMode::Light);
        });
        assert!(label(cx, handle, id).is_some_and(|label| label.ends_with("[sélectionné]")));
    }
}

#[gpui_kit::test]
fn a_solid_or_gradient_accent_fills_the_primary_buttons(cx: &mut TestAppContext) {
    let handle = open_settings(cx);
    click(cx, handle, "accent-color-3");
    cx.update(|cx| {
        assert_eq!(current(cx).accent, "#4dabf7");
        assert_eq!(cx.theme().button_primary, Rgba::hex(0x4dabf7).hsla());
        assert_eq!(cx.theme().tokens.button_primary.background, Rgba::hex(0x4dabf7).hsla().into());
    });
    click(cx, handle, "accent-gradient-1");
    cx.update(|cx| {
        assert_eq!(current(cx).accent, ACCENT_GRADIENTS[1].1);
        let fill = Palette::of(cx).accent_fill;
        assert_ne!(fill, Rgba::hex(0xff2d78).hsla().into(), "un vrai dégradé, pas sa première couleur");
        assert_eq!(cx.theme().tokens.button_primary.background, fill);
        assert_eq!(cx.theme().button_primary, Rgba::hex(0xff2d78).hsla(), "textes et bords : première couleur");
    });
    // Même première couleur que le dégradé : il ne doit rien en rester.
    click(cx, handle, "accent-color-0");
    cx.update(|cx| {
        assert_eq!(current(cx).accent, DEFAULT_ACCENT);
        assert_eq!(cx.theme().tokens.button_primary.background, Rgba::hex(0xff2d78).hsla().into());
    });
}

#[gpui_kit::test]
fn the_waifu_is_opt_in_and_replaces_my_avatar(cx: &mut TestAppContext) {
    let handle = open_settings(cx);
    click(cx, handle, "waifu-airi");
    click(cx, handle, "typing-waifu");
    assert_eq!(settings(cx), Settings::default(), "sans effet tant que la personnalisation est coupée");
    assert_eq!(label(cx, handle, "own-waifu"), None);

    click(cx, handle, "setting-waifu");
    assert_eq!(label(cx, handle, "own-waifu").as_deref(), Some("Miku"));
    click(cx, handle, "waifu-airi");
    assert_eq!(label(cx, handle, "own-waifu").as_deref(), Some("Airi"));
    assert_eq!(settings(cx).waifu, WaifuId::Airi);
    click(cx, handle, "setting-waifu");
    assert_eq!(label(cx, handle, "own-waifu"), None);
}

#[gpui_kit::test]
fn the_typing_indicator_shows_dots_or_the_waifu(cx: &mut TestAppContext) {
    let (handle, view) = open_main(cx, true);
    close_modal_and_open(cx, handle, "room-1");
    assert_eq!(label(cx, handle, "typing-dots-animation"), None, "personne n'écrit");
    let typing = TimelineUpdate::Typing { room: RoomId::from(ui::demo::ROOM_ID), users: vec!["Alice".into()] };
    cx.update(|cx| view.update(cx, |view, cx| view.apply_timeline(typing, cx)));
    assert!(label(cx, handle, "typing-indicator").is_some_and(|label| label == "Alice écrit…"));
    assert!(label(cx, handle, "typing-dots-animation").is_some());
    let waifu = Settings { waifu_enabled: true, typing_style: TypingStyle::Waifu, ..Settings::default() };
    cx.update(|cx| apply(waifu, cx));
    assert_eq!(label(cx, handle, "typing-waifu-image").as_deref(), Some("Miku"));
    assert_eq!(label(cx, handle, "typing-dots-animation"), None);
}

#[gpui_kit::test]
fn keeping_the_session_is_chosen_in_the_settings_or_at_sign_in(cx: &mut TestAppContext) {
    let handle = open_settings(cx);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.scroll("settings-body", ScrollDelta::Pixels(point(px(0.), px(-2000.))), cx);
    })
    .expect("fenêtre");
    click(cx, handle, "setting-volatile");
    assert!(!settings(cx).persist_session);
    let (login, _view) = open_login(cx, None);
    click(cx, login, "login-remember");
    assert!(settings(cx).persist_session);
}

#[gpui_kit::test]
fn an_unreadable_accent_and_a_failed_save_are_harmless(cx: &mut TestAppContext) {
    let handle = open_settings(cx);
    cx.update(|cx| apply(Settings { accent: "chartreuse".into(), ..Settings::default() }, cx));
    assert_eq!(label(cx, handle, "accent-color-0").as_deref(), Some("Rose (défaut) [sélectionné]"));
    cx.update(|cx| {
        assert_eq!(cx.global::<WaifuTheme>().accent.base, Rgba::hex(0xff2d78));
        report_save_error("Réglages non enregistrés : disque plein.".into(), cx);
    });
    assert_eq!(label(cx, handle, "settings-error").as_deref(), Some("Réglages non enregistrés : disque plein."));
    click(cx, handle, "theme-light");
    assert_eq!(label(cx, handle, "settings-error"), None, "effacé au changement suivant");
    cx.update(|cx| cx.update_global(|settings: &mut AppSettings, _| assert_eq!(settings.values.theme, ThemeMode::Light)));
}
