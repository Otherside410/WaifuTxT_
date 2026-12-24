//! Point d'entrée de `waifu-desktop` : ouvre la fenêtre principale.

mod bridge;
mod root;
mod settings;
mod update;

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use gpui_kit::*;
use bridge::Bridge;
use root::AppRoot;
use ui::MainView;

/// Nom de l'application, utilisé comme titre de fenêtre.
const APP_TITLE: &str = "WaifuChat";

/// Nom du dossier de données du client natif, sous le dossier de données de l'utilisateur
/// (Linux : `~/.local/share/waifu-desktop-rust/`).
///
/// Volontairement **distinct** de celui de l'app Electron, pour ne jamais écraser sa session.
const DATA_DIR_NAME: &str = "waifu-desktop-rust";

const WINDOW_WIDTH: f32 = 1200.0;
const WINDOW_HEIGHT: f32 = 800.0;

/// Sous Linux, GPUI bascule en mode headless s'il ne trouve aucun serveur d'affichage, puis attend
/// indéfiniment sans ouvrir de fenêtre : on refuse de démarrer plutôt que de rester muet.
#[cfg(target_os = "linux")]
fn has_display() -> bool {
    ["WAYLAND_DISPLAY", "DISPLAY"]
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
}

#[cfg(not(target_os = "linux"))]
fn has_display() -> bool {
    true
}

/// Dossier de données : `<données utilisateur>/waifu-desktop-rust` (jamais celui d'Electron).
fn data_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join(DATA_DIR_NAME))
}

/// Argument qui lance l'écran principal en démonstration hors ligne (voir [`MainView::demo`]).
const DEMO_FLAG: &str = "--demo-ui";
/// Variante de la démonstration : timeline du salon « général » affichée, modal fermé.
const DEMO_TIMELINE_FLAG: &str = "--demo-timeline";
/// Variante : comme `--demo-timeline`, avec un message déjà envoyé dont l'écho reste « envoi… ».
const DEMO_SEND_FLAG: &str = "--demo-send";
/// Variante : médias de démonstration (images générées, fichier, image chiffrée indisponible, échec d'envoi).
const DEMO_MEDIA_FLAG: &str = "--demo-media";
const DEMO_VIEWER_FLAG: &str = "--demo-viewer";
const DEMO_PRESENCE_FLAG: &str = "--demo-presence";
/// Variante : comme `--demo-timeline`, avec le sélecteur d'émojis déjà ouvert sur le dernier message (et deux récents).
const DEMO_PICKER_FLAG: &str = "--demo-picker";
/// Démonstration des réponses et mentions : réponse reçue, réponse en cours et autocomplétion `@` ouverte.
const DEMO_REPLY_FLAG: &str = "--demo-reply";
/// Variante : comme `--demo-timeline`, fenêtre « Paramètres » ouverte (rien n'est enregistré).
const DEMO_SETTINGS_FLAG: &str = "--demo-settings";
/// Démonstration du Markdown : deux messages mis en forme, le second ouvert en entier.
const DEMO_MARKDOWN_FLAG: &str = "--demo-markdown";
/// Démonstration de la gestion des salons : rail des espaces, sous-espace, invitation, boutons de gestion.
const DEMO_ROOMS_FLAG: &str = "--demo-rooms";
/// Démonstration de la vérification d'appareil : comparaison des émojis.
const DEMO_VERIFICATION_FLAG: &str = "--demo-verification";
/// Variante : comme `--demo-timeline`, fenêtre « Profil » ouverte sur un compte inventé.
const DEMO_PROFILE_FLAG: &str = "--demo-profile";
/// Banc W06 : fait défiler 5 000 messages de démonstration dans une vraie fenêtre, imprime les intervalles entre rendus
/// (médiane / p95 / max) et le nombre de lignes construites par rendu, puis quitte. Ni réseau, ni client Matrix.
const BENCH_TIMELINE_FLAG: &str = "--bench-timeline";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Mise à jour et retour arrière : lignes de commande sans fenêtre (voir `update.rs`).
    match update::parse(&args) {
        Ok(Some(request)) => return update::run(request),
        Ok(None) => {}
        Err(message) => {
            eprintln!("{APP_TITLE} : {message}");
            return ExitCode::FAILURE;
        }
    }
    let demo_presence = args.iter().any(|arg| arg == DEMO_PRESENCE_FLAG);
    let demo_picker = args.iter().any(|arg| arg == DEMO_PICKER_FLAG);
    let demo_reply = args.iter().any(|arg| arg == DEMO_REPLY_FLAG);
    let demo_settings = args.iter().any(|arg| arg == DEMO_SETTINGS_FLAG);
    let demo_markdown = args.iter().any(|arg| arg == DEMO_MARKDOWN_FLAG);
    let demo_rooms = args.iter().any(|arg| arg == DEMO_ROOMS_FLAG);
    let demo_verification = args.iter().any(|arg| arg == DEMO_VERIFICATION_FLAG);
    let demo_profile = args.iter().any(|arg| arg == DEMO_PROFILE_FLAG);
    let demo_viewer = args.iter().any(|arg| arg == DEMO_VIEWER_FLAG);
    let demo_media = demo_viewer || args.iter().any(|arg| arg == DEMO_MEDIA_FLAG);
    let demo_send = args.iter().any(|arg| arg == DEMO_SEND_FLAG);
    let demo_timeline = demo_reply
        || demo_settings
        || demo_markdown
        || demo_rooms
        || demo_verification
        || demo_profile
        || demo_presence
        || demo_picker
        || demo_media
        || demo_send
        || args.iter().any(|arg| arg == DEMO_TIMELINE_FLAG);
    let bench_timeline = args.iter().any(|arg| arg == BENCH_TIMELINE_FLAG);
    let demo = bench_timeline || demo_timeline || args.iter().any(|arg| arg == DEMO_FLAG);

    if !has_display() {
        eprintln!("{APP_TITLE} : aucun affichage détecté (ni WAYLAND_DISPLAY ni DISPLAY) ; impossible d'ouvrir la fenêtre.");
        return ExitCode::FAILURE;
    }

    // Mode démo : ni runtime réseau, ni dossier de données, ni client Matrix.
    let mut preferences = domain::Settings::default();
    let bridge = if demo {
        None
    } else {
        let Some(data_dir) = data_dir() else {
            eprintln!("{APP_TITLE} : dossier de données utilisateur introuvable.");
            return ExitCode::FAILURE;
        };
        preferences = settings::load(&data_dir);
        match tokio::runtime::Runtime::new() {
            Ok(runtime) => Some(Bridge::new(Arc::new(runtime), data_dir, preferences.persist_session)),
            Err(err) => {
                eprintln!("{APP_TITLE} : impossible de démarrer le runtime réseau : {err}");
                return ExitCode::FAILURE;
            }
        }
    };

    let failed = Arc::new(AtomicBool::new(false));
    let failed_in_app = Arc::clone(&failed);

    let closing = bridge.clone();
    gpui_kit::application().run(move |cx| {
        gpui_kit::init(cx);
        ui::settings::apply(preferences, cx);

        let bounds = Bounds::centered(None, size(px(WINDOW_WIDTH), px(WINDOW_HEIGHT)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(APP_TITLE.into()),
                ..Default::default()
            }),
            ..Default::default()
        };

        let opened = match bridge {
            Some(bridge) => gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| AppRoot::new(bridge, window, cx))
            })
            .map(|_| ()),
            None if bench_timeline => {
                gpui_kit::open_window(options, cx, |_, cx| cx.new(ui::TimelineBench::new)).map(|_| ())
            }
            None => gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| {
                    if demo_reply {
                        MainView::demo_reply(window, cx)
                    } else if demo_settings {
                        MainView::demo_settings(window, cx)
                    } else if demo_markdown {
                        MainView::demo_markdown(window, cx)
                    } else if demo_rooms {
                        MainView::demo_rooms(window, cx)
                    } else if demo_verification {
                        MainView::demo_verification(window, cx)
                    } else if demo_profile {
                        MainView::demo_profile(window, cx)
                    } else if demo_picker {
                        MainView::demo_picker(window, cx)
                    } else if demo_presence {
                        MainView::demo_presence(window, cx)
                    } else if demo_viewer {
                        MainView::demo_viewer(window, cx)
                    } else if demo_media {
                        MainView::demo_media(window, cx)
                    } else if demo_send {
                        MainView::demo_send(window, cx)
                    } else if demo_timeline {
                        MainView::demo_timeline(window, cx)
                    } else {
                        MainView::demo(window, cx)
                    }
                })
            })
            .map(|_| ()),
        };

        if let Err(err) = opened {
            eprintln!("{APP_TITLE} : impossible d'ouvrir la fenêtre : {err:#}");
            failed_in_app.store(true, Ordering::SeqCst);
            cx.quit();
        }
    });

    if let Some(Err(err)) = closing.map(|bridge| bridge.close()) {
        eprintln!("{APP_TITLE} : la session n'a pas pu être effacée : {err}");
    }

    if failed.load(Ordering::SeqCst) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
