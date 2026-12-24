//! Sécurité (GH60) : vérification par émojis (étapes, réponses), export et import des clés (saisies, erreurs, secrets). Rendu
//! headless, aucun réseau ni fichier ; le protocole et le format du fichier sont testés dans `matrix`.

mod common;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use common::open_main;
use domain::{
    KeyFileAction, KeyFileReport, KeyFileRequest, SasEmoji, UserId, VerificationCommand, VerificationPeer, VerificationStage,
    VerificationUpdate, VerificationVm,
};
use gpui_kit::base::Root;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext, Entity, Keystroke, TestAppContext, WindowHandle};
use ui::{MainEvent, MainView};

type Handle = WindowHandle<Root>;

/// Chemin complet sur ce système : Windows exige un lecteur, `/tmp` y est relatif.
const FILE: &str = if cfg!(windows) { r"C:\tmp\cles.txt" } else { "/tmp/cles.txt" };

#[derive(Default)]
struct Sent {
    commands: Vec<VerificationCommand>,
    files: Vec<KeyFileRequest>,
    /// Tout événement, tel qu'un journal pourrait l'écrire.
    debug: String,
}

fn open(cx: &mut TestAppContext) -> (Handle, Entity<MainView>, Rc<RefCell<Sent>>) {
    let (handle, view) = open_main(cx, false);
    let sent: Rc<RefCell<Sent>> = Rc::default();
    let sink = Rc::clone(&sent);
    cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &MainEvent, _| {
            let mut sent = sink.borrow_mut();
            sent.debug.push_str(&format!("{event:?}"));
            match event {
                MainEvent::Verification(command) => sent.commands.push(command.clone()),
                MainEvent::KeyFile(handoff) => sent.files.extend(handoff.take()),
                _ => {}
            }
        })
        .detach();
    });
    (handle, view, sent)
}

fn verification(cx: &mut TestAppContext, view: &Entity<MainView>, update: VerificationUpdate) {
    cx.update(|cx| view.update(cx, |view, cx| view.apply_verification(update, cx)));
    cx.run_until_parked();
}

fn step(cx: &mut TestAppContext, view: &Entity<MainView>, stage: VerificationStage) {
    let peer = VerificationPeer { user_id: "@moi:x".into(), device: Some("Element (ABC)".into()), own: true };
    verification(cx, view, VerificationUpdate::Progress(VerificationVm { flow: "f1".into(), peer, stage }));
}

fn click(cx: &mut TestAppContext, handle: Handle, id: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| window.click(id, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn fill(cx: &mut TestAppContext, handle: Handle, id: &'static str, text: &'static str) {
    cx.update_window(handle.into(), |_, window, cx| {
        window.click(id, cx);
        window.press("ctrl-a", cx);
        window.input(text, cx);
    })
    .expect("fenêtre");
    cx.run_until_parked();
}

fn escape(cx: &mut TestAppContext, handle: Handle) {
    let key = Keystroke::parse("escape").expect("touche");
    cx.update_window(handle.into(), |_, window, cx| window.dispatch_keystroke(key, cx)).expect("fenêtre");
    cx.run_until_parked();
}

fn label(cx: &mut TestAppContext, handle: Handle, id: &'static str) -> Option<String> {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.try_find(id).map(|found| found.label().unwrap_or_default().to_owned())
    })
    .expect("fenêtre")
}

fn shown(cx: &mut TestAppContext, handle: Handle, id: &'static str) -> bool {
    label(cx, handle, id).is_some()
}

fn finish(cx: &mut TestAppContext, handle: Handle, view: &Entity<MainView>, result: Result<KeyFileReport, String>) {
    cx.update_window(handle.into(), |_, window, cx| view.update(cx, |view, cx| view.finish_key_file(result, window, cx))).expect("fenêtre");
    cx.run_until_parked();
}

fn emojis() -> Vec<SasEmoji> {
    [("🐧", "Penguin"), ("🎸", "Guitar"), ("🍄", "Mushroom"), ("🚀", "Rocket"), ("🔑", "Key"), ("🌙", "Moon"), ("🐶", "Dog")]
        .map(|(symbol, name)| SasEmoji::new(symbol, name))
        .into()
}

#[gpui_kit::test]
fn a_received_request_is_accepted_compared_and_confirmed(cx: &mut TestAppContext) {
    let (handle, view, sent) = open(cx);
    step(cx, &view, VerificationStage::Requested);
    assert_eq!(label(cx, handle, "verification-window").as_deref(), Some("Demande de vérification : ton appareil Element (ABC)"));
    click(cx, handle, "verification-accept");
    click(cx, handle, "verification-accept");
    assert_eq!(sent.borrow().commands, [VerificationCommand::Accept("f1".into())], "une seule réponse, même en cliquant deux fois");

    step(cx, &view, VerificationStage::Waiting);
    assert!(!shown(cx, handle, "verification-match"), "rien à confirmer avant d'avoir vu les émojis");
    step(cx, &view, VerificationStage::Compare { emojis: emojis(), decimals: (1, 2, 3) });
    assert_eq!(label(cx, handle, "sas-emoji-0").as_deref(), Some("🐧 Manchot"));
    assert_eq!(label(cx, handle, "sas-emoji-6").as_deref(), Some("🐶 Chien"));
    assert!(!shown(cx, handle, "sas-decimals"));
    click(cx, handle, "verification-match");
    assert_eq!(sent.borrow().commands.last(), Some(&VerificationCommand::Confirm("f1".into())));

    step(cx, &view, VerificationStage::Confirmed);
    assert!(!shown(cx, handle, "verification-match"));
    step(cx, &view, VerificationStage::Done);
    assert!(label(cx, handle, "verification-window").unwrap_or_default().starts_with("Vérification réussie"));
    let before = sent.borrow().commands.len();
    click(cx, handle, "verification-close");
    assert!(!shown(cx, handle, "verification-window"));
    assert_eq!(sent.borrow().commands.len(), before, "fermer une vérification terminée n'annule rien");
}

#[gpui_kit::test]
fn different_emojis_are_reported_and_the_reason_is_shown(cx: &mut TestAppContext) {
    let (handle, view, sent) = open(cx);
    step(cx, &view, VerificationStage::Compare { emojis: emojis(), decimals: (1, 2, 3) });
    click(cx, handle, "verification-mismatch");
    assert_eq!(sent.borrow().commands, [VerificationCommand::Mismatch("f1".into())]);
    step(cx, &view, VerificationStage::Cancelled("Les émojis ne correspondent pas".into()));
    assert_eq!(label(cx, handle, "verification-reason").as_deref(), Some("Les émojis ne correspondent pas"));
    assert!(!shown(cx, handle, "verification-match"));
}

#[gpui_kit::test]
fn three_numbers_replace_missing_emojis(cx: &mut TestAppContext) {
    let (handle, view, _sent) = open(cx);
    step(cx, &view, VerificationStage::Compare { emojis: Vec::new(), decimals: (1234, 5678, 9012) });
    assert_eq!(label(cx, handle, "sas-decimals").as_deref(), Some("1234 · 5678 · 9012"));
    assert!(shown(cx, handle, "verification-match"));
}

#[gpui_kit::test]
fn a_verification_closed_midway_is_cancelled_and_does_not_come_back(cx: &mut TestAppContext) {
    let (handle, view, sent) = open(cx);
    step(cx, &view, VerificationStage::Requested);
    escape(cx, handle);
    assert!(shown(cx, handle, "verification-window"), "Échap ne refuse pas une demande par mégarde");
    click(cx, handle, "verification-close");
    assert_eq!(sent.borrow().commands, [VerificationCommand::Cancel("f1".into())]);
    step(cx, &view, VerificationStage::Cancelled("Tu as annulé la vérification.".into()));
    assert!(!shown(cx, handle, "verification-window"));
}

#[gpui_kit::test]
fn a_verification_is_requested_from_my_devices_or_from_a_person(cx: &mut TestAppContext) {
    let (handle, view, sent) = open(cx);
    verification(cx, &view, VerificationUpdate::Session(Some(false)));
    click(cx, handle, "security-open");
    assert!(label(cx, handle, "security-session").unwrap_or_default().contains("n'est pas vérifié"));
    click(cx, handle, "verify-own");
    click(cx, handle, "verify-own");
    escape(cx, handle);
    assert!(shown(cx, handle, "security-window"), "ouverte tant que la demande n'est pas partie");
    assert_eq!(sent.borrow().commands, [VerificationCommand::StartOwn]);
    verification(cx, &view, VerificationUpdate::Failed("Aucun autre appareil".into()));
    assert_eq!(label(cx, handle, "security-error").as_deref(), Some("Aucun autre appareil"));

    fill(cx, handle, "verify-user-input", "bob");
    click(cx, handle, "verify-user");
    assert!(label(cx, handle, "security-error").unwrap_or_default().contains("@nom:serveur"));
    fill(cx, handle, "verify-user-input", "@bob:x.org");
    click(cx, handle, "verify-user");
    assert_eq!(sent.borrow().commands.last(), Some(&VerificationCommand::StartUser(UserId::from("@bob:x.org"))));
    step(cx, &view, VerificationStage::Waiting);
    assert!(!shown(cx, handle, "security-window") && shown(cx, handle, "verification-window"));

    verification(cx, &view, VerificationUpdate::Session(Some(true)));
    click(cx, handle, "verification-close");
    click(cx, handle, "security-open");
    assert_eq!(label(cx, handle, "security-session").as_deref(), Some("Cet appareil est vérifié."));
}

#[gpui_kit::test]
fn an_export_checks_the_passphrase_and_never_exposes_it(cx: &mut TestAppContext) {
    let (handle, view, sent) = open(cx);
    click(cx, handle, "security-open");
    click(cx, handle, "keys-export");
    click(cx, handle, "security-submit");
    assert_eq!(label(cx, handle, "security-error").as_deref(), Some("Choisis un fichier."));
    fill(cx, handle, "keys-path", FILE);
    fill(cx, handle, "keys-passphrase", "tres-SECRET");
    fill(cx, handle, "keys-confirmation", "autre");
    click(cx, handle, "security-submit");
    assert!(label(cx, handle, "security-error").unwrap_or_default().contains("identiques"));
    assert!(sent.borrow().files.is_empty());

    fill(cx, handle, "keys-confirmation", "tres-SECRET");
    click(cx, handle, "security-submit");
    {
        let sent = sent.borrow();
        let request = sent.files.first().expect("demande");
        assert_eq!((request.action, &request.path, request.overwrite), (KeyFileAction::Export, &PathBuf::from(FILE), false));
        assert_eq!(request.passphrase.expose(), "tres-SECRET");
        assert!(!sent.debug.contains("SECRET"), "{}", sent.debug);
    }
    finish(cx, handle, &view, Err("Dossier introuvable.".into()));
    assert_eq!(label(cx, handle, "security-error").as_deref(), Some("Dossier introuvable."));
    click(cx, handle, "security-submit");
    assert_eq!(sent.borrow().files.len(), 2, "la saisie est gardée après un échec : on peut réessayer");

    finish(cx, handle, &view, Ok(KeyFileReport::Exported { keys: 3, path: FILE.into() }));
    assert!(label(cx, handle, "security-report").unwrap_or_default().contains(&format!("3 clés dans {FILE}")));
    fill(cx, handle, "keys-path", FILE);
    click(cx, handle, "security-submit");
    assert_eq!(label(cx, handle, "security-error").as_deref(), Some("Saisis la phrase secrète."), "phrases effacées après l'export");
    assert!(!shown(cx, handle, "security-report"));
}

#[gpui_kit::test]
fn a_file_chosen_in_the_system_picker_may_be_replaced(cx: &mut TestAppContext) {
    let (handle, _view, sent) = open(cx);
    click(cx, handle, "security-open");
    click(cx, handle, "keys-export");
    click(cx, handle, "keys-browse");
    assert!(cx.did_prompt_for_new_path());
    cx.simulate_new_path_selection(|_| Some(PathBuf::from(FILE)));
    cx.run_until_parked();
    fill(cx, handle, "keys-passphrase", "phrase secrète");
    fill(cx, handle, "keys-confirmation", "phrase secrète");
    click(cx, handle, "security-submit");
    let sent = sent.borrow();
    assert_eq!(sent.files.iter().map(|f| (f.path.clone(), f.overwrite)).collect::<Vec<_>>(), [(PathBuf::from(FILE), true)]);
}

#[gpui_kit::test]
fn an_import_reports_its_result_and_closing_forgets_the_passphrase(cx: &mut TestAppContext) {
    let (handle, view, sent) = open(cx);
    click(cx, handle, "security-open");
    click(cx, handle, "keys-import");
    assert!(!shown(cx, handle, "keys-confirmation"), "rien à confirmer pour un import");
    click(cx, handle, "keys-browse");
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories);
        Some(vec![PathBuf::from(FILE)])
    });
    cx.run_until_parked();
    fill(cx, handle, "keys-passphrase", "x");
    click(cx, handle, "security-submit");
    assert_eq!(sent.borrow().files.first().map(|f| (f.action, f.path.clone())), Some((KeyFileAction::Import, FILE.into())));
    escape(cx, handle);
    assert!(shown(cx, handle, "security-window"), "pas de fermeture pendant l'import");
    finish(cx, handle, &view, Err("Phrase secrète incorrecte (ou fichier modifié).".into()));
    assert!(label(cx, handle, "security-error").unwrap_or_default().contains("incorrecte"));
    click(cx, handle, "security-submit");
    finish(cx, handle, &view, Ok(KeyFileReport::Imported { imported: 2, total: 5 }));
    assert!(label(cx, handle, "security-report").unwrap_or_default().starts_with("Import terminé : 2 clés sur 5."));

    fill(cx, handle, "keys-passphrase", "oublie-moi");
    escape(cx, handle);
    assert!(!shown(cx, handle, "security-window"));
    click(cx, handle, "security-open");
    click(cx, handle, "keys-import");
    fill(cx, handle, "keys-path", FILE);
    click(cx, handle, "security-submit");
    assert_eq!(label(cx, handle, "security-error").as_deref(), Some("Saisis la phrase secrète."));
}

#[gpui_kit::test]
fn the_demonstration_touches_neither_files_nor_devices(cx: &mut TestAppContext) {
    let (handle, _view) = open_main(cx, true);
    click(cx, handle, "recovery-cancel");
    click(cx, handle, "security-open");
    click(cx, handle, "verify-own");
    assert_eq!(label(cx, handle, "security-error").as_deref(), Some("Mode démonstration : aucune connexion."));
}
