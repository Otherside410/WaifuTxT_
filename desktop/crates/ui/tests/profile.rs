//! Fenêtre « Profil » (GH63) : saisies, cadrage, présence, appareils. Rendu headless, sans réseau ni fichier ; les requêtes sont
//! testées dans `matrix`.

mod common;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use common::open_main;
use domain::{AvatarDraft, DeviceVm, ImageBytes, MediaPayload, Presence, ProfileCommand, ProfileUpdate, ProfileVm};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Entity, Keystroke, TestAppContext, WindowHandle};
use ui::{MainEvent, MainView};

type Handle = WindowHandle<Root>;

#[derive(Default)]
struct Sent {
    commands: Vec<ProfileCommand>,
    sign_out: bool,
    /// Tout événement, tel qu'un journal pourrait l'écrire.
    debug: String,
}

type Log = Rc<RefCell<Sent>>;

fn click(cx: &mut TestAppContext, handle: Handle, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click(id, cx);
        window.render_frame(cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
}

fn fill(cx: &mut TestAppContext, handle: Handle, id: &'static str, text: &'static str) {
    click(cx, handle, id);
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("ctrl-a", cx);
        window.input(text, cx);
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

fn answer(cx: &mut TestAppContext, handle: Handle, view: &Entity<MainView>, command: &ProfileCommand, result: Result<ProfileUpdate, String>) {
    let section = command.section();
    cx.update_window(handle.into(), |_, window, cx| view.update(cx, |view, cx| view.finish_profile(section, result, window, cx)))
        .expect("fenêtre");
    cx.run_until_parked();
}

fn last(log: &Log) -> ProfileCommand {
    log.borrow().commands.last().cloned().expect("une commande")
}

fn picture() -> ImageBytes {
    match ui::demo::demo_avatar_payload().1 {
        MediaPayload::Ready(bytes) => ImageBytes(bytes),
        MediaPayload::Failed(message) => panic!("{message}"),
    }
}

fn devices() -> Vec<DeviceVm> {
    let device = |id: &str, name: &str, current| DeviceVm { id: id.into(), name: name.into(), last_seen: None, current };
    vec![device("ICI", "Natif", true), device("WEB", "Firefox", false)]
}

/// Fenêtre ouverte sur un profil et deux appareils déjà reçus.
fn open_profile(cx: &mut TestAppContext) -> (Handle, Entity<MainView>, Log) {
    let (handle, view) = open_main(cx, false);
    let log = Log::default();
    let sink = Rc::clone(&log);
    cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &MainEvent, _| {
            let mut sent = sink.borrow_mut();
            sent.debug.push_str(&format!("{event:?}"));
            match event {
                MainEvent::Profile(command) => sent.commands.push(command.clone()),
                MainEvent::SignOut => sent.sign_out = true,
                _ => {}
            }
        })
        .detach();
    });
    click(cx, handle, "profile-open");
    assert_eq!(log.borrow().commands, [ProfileCommand::Load, ProfileCommand::LoadDevices]);
    let profile = ProfileVm { display_name: "Alice".into(), bio: "Salut".into(), banner: Some(picture()), ..ProfileVm::default() };
    answer(cx, handle, &view, &ProfileCommand::Load, Ok(ProfileUpdate::Loaded(profile)));
    answer(cx, handle, &view, &ProfileCommand::LoadDevices, Ok(ProfileUpdate::Devices(devices())));
    (handle, view, log)
}

#[gpui_kit::test]
fn the_name_is_checked_then_sent_and_the_answer_is_shown(cx: &mut TestAppContext) {
    let (handle, view, log) = open_profile(cx);
    fill(cx, handle, "profile-name", "   ");
    click(cx, handle, "name-save");
    assert_eq!(label(cx, handle, "name-note").as_deref(), Some("Le nom ne peut pas être vide."));
    assert_eq!(log.borrow().commands.len(), 2, "rien n'est envoyé");

    fill(cx, handle, "profile-name", " Alice B ");
    click(cx, handle, "name-save");
    let command = ProfileCommand::SetName("Alice B".into());
    assert_eq!(last(&log), command);
    assert_eq!(label(cx, handle, "name-note").as_deref(), Some("En cours…"));
    click(cx, handle, "name-save");
    assert_eq!(log.borrow().commands.len(), 3, "un seul envoi à la fois");
    answer(cx, handle, &view, &command, Err("Serveur injoignable.".into()));
    assert_eq!(label(cx, handle, "name-note").as_deref(), Some("Serveur injoignable."));
    click(cx, handle, "name-save");
    answer(cx, handle, &view, &command, Ok(ProfileUpdate::Saved));
    assert_eq!(label(cx, handle, "name-note").as_deref(), Some("Enregistré."));
}

#[gpui_kit::test]
fn a_profile_that_cannot_be_loaded_can_be_retried(cx: &mut TestAppContext) {
    let (handle, view) = open_main(cx, false);
    click(cx, handle, "profile-open");
    answer(cx, handle, &view, &ProfileCommand::Load, Err("Serveur injoignable.".into()));
    assert_eq!(label(cx, handle, "profile-note").as_deref(), Some("Serveur injoignable."));
    assert_eq!(label(cx, handle, "name-save"), None, "rien à modifier tant que le profil est inconnu");
    click(cx, handle, "profile-retry");
    answer(cx, handle, &view, &ProfileCommand::Load, Ok(ProfileUpdate::Loaded(ProfileVm::default())));
    assert!(label(cx, handle, "name-save").is_some());
}

#[gpui_kit::test]
fn presence_and_status_are_saved_together(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_profile(cx);
    click(cx, handle, "presence-away");
    fill(cx, handle, "profile-status", "Pause");
    click(cx, handle, "presence-save");
    assert_eq!(last(&log), ProfileCommand::SetPresence { presence: Presence::Unavailable, status: "Pause".into() });
}

#[gpui_kit::test]
fn a_photo_is_picked_cropped_then_saved(cx: &mut TestAppContext) {
    let (handle, view, log) = open_profile(cx);
    click(cx, handle, "avatar-pick");
    cx.simulate_path_prompt_response(|_| Some(vec![PathBuf::from("photo.png")]));
    cx.run_until_parked();
    let prepare = ProfileCommand::PrepareAvatar(PathBuf::from("photo.png"));
    assert_eq!(last(&log), prepare);
    let original = ImageBytes(Arc::new(vec![7; 10]));
    let draft = AvatarDraft { original: original.clone(), preview: picture(), size: (64, 64), animated: false };
    answer(cx, handle, &view, &prepare, Ok(ProfileUpdate::AvatarReady(draft)));
    assert!(label(cx, handle, "crop-frame").is_some());
    click(cx, handle, "crop-zoom-in");
    click(cx, handle, "crop-confirm");
    let command = last(&log);
    let ProfileCommand::SetAvatar { original: sent, crop: Some(crop) } = &command else { panic!("{command:?}") };
    assert_eq!(*sent, original, "l'original, pas l'aperçu");
    assert!((crop.square((64, 64)).2 - 51.2).abs() < 0.01, "agrandi d'un cran : {crop:?}");
    answer(cx, handle, &view, &command, Err("Refusé.".into()));
    assert!(label(cx, handle, "crop-frame").is_some(), "le cadrage est gardé après un échec");
    click(cx, handle, "crop-confirm");
    answer(cx, handle, &view, &command, Ok(ProfileUpdate::AvatarSaved(picture())));
    assert_eq!(label(cx, handle, "crop-frame"), None);
    assert_eq!(label(cx, handle, "avatar-note").as_deref(), Some("Photo enregistrée."));
}

#[gpui_kit::test]
fn a_gif_is_sent_without_cropping(cx: &mut TestAppContext) {
    let (handle, view, log) = open_profile(cx);
    let draft = AvatarDraft { original: picture(), preview: picture(), size: (64, 64), animated: true };
    answer(cx, handle, &view, &ProfileCommand::PrepareAvatar(PathBuf::new()), Ok(ProfileUpdate::AvatarReady(draft)));
    click(cx, handle, "crop-zoom-in");
    click(cx, handle, "crop-confirm");
    assert_eq!(last(&log), ProfileCommand::SetAvatar { original: picture(), crop: None });
}

#[gpui_kit::test]
fn a_banner_can_be_removed(cx: &mut TestAppContext) {
    let (handle, view, log) = open_profile(cx);
    click(cx, handle, "banner-remove");
    assert_eq!(last(&log), ProfileCommand::RemoveBanner);
    answer(cx, handle, &view, &ProfileCommand::RemoveBanner, Ok(ProfileUpdate::BannerSaved(None)));
    assert_eq!(label(cx, handle, "banner-remove"), None);
}

#[gpui_kit::test]
fn deleting_a_device_asks_first_then_for_the_password_if_the_server_wants_it(cx: &mut TestAppContext) {
    let (handle, view, log) = open_profile(cx);
    click(cx, handle, "tab-devices");
    click(cx, handle, "device-delete-1");
    assert_eq!(log.borrow().commands.len(), 2, "rien avant la confirmation");
    assert!(label(cx, handle, "device-confirm").is_some_and(|text| text.contains("définitive")));
    click(cx, handle, "device-delete-confirm");
    let first = last(&log);
    assert_eq!(first, ProfileCommand::DeleteDevice { id: "WEB".into(), password: None });
    answer(cx, handle, &view, &first, Ok(ProfileUpdate::PasswordRequired("WEB".into())));
    click(cx, handle, "device-delete-confirm");
    assert_eq!(label(cx, handle, "devices-note").as_deref(), Some("Saisis le mot de passe du compte."));
    fill(cx, handle, "device-password", "tres-SECRET");
    click(cx, handle, "device-delete-confirm");
    match last(&log) {
        ProfileCommand::DeleteDevice { password: Some(password), .. } => assert_eq!(password.expose(), "tres-SECRET"),
        other => panic!("{other:?}"),
    }
    assert!(!log.borrow().debug.contains("SECRET"));
    answer(cx, handle, &view, &first, Ok(ProfileUpdate::Devices(devices()[..1].to_vec())));
    assert_eq!(label(cx, handle, "device-row-0").as_deref(), Some("Natif [cet appareil]"));
    assert_eq!(label(cx, handle, "device-row-1"), None);
}

#[gpui_kit::test]
fn deleting_the_current_device_warns_and_signs_out(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_profile(cx);
    click(cx, handle, "tab-devices");
    click(cx, handle, "device-delete-0");
    assert!(label(cx, handle, "device-confirm").is_some_and(|text| text.contains("clé de récupération")), "avertissement");
    click(cx, handle, "device-delete-cancel");
    assert!(!log.borrow().sign_out);
    click(cx, handle, "device-delete-0");
    click(cx, handle, "device-delete-confirm");
    assert!(log.borrow().sign_out);
    assert_eq!(log.borrow().commands.len(), 2, "une déconnexion, pas une suppression");
}

#[gpui_kit::test]
fn a_device_is_renamed_and_escape_goes_back_one_step_at_a_time(cx: &mut TestAppContext) {
    let (handle, _view, log) = open_profile(cx);
    click(cx, handle, "tab-devices");
    click(cx, handle, "device-rename-1");
    fill(cx, handle, "device-name", "Bureau");
    click(cx, handle, "device-rename-save");
    assert_eq!(last(&log), ProfileCommand::RenameDevice { id: "WEB".into(), name: "Bureau".into() });

    let escape = |cx: &mut TestAppContext| {
        let key = Keystroke::parse("escape").expect("touche");
        cx.update_window(handle.into(), |_, window, cx| window.dispatch_keystroke(key, cx)).expect("fenêtre");
        cx.run_until_parked();
    };
    escape(cx);
    assert_eq!(label(cx, handle, "device-name"), None);
    assert!(label(cx, handle, "profile-window").is_some());
    escape(cx);
    assert_eq!(label(cx, handle, "profile-window"), None);
}
