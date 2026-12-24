//! Sécurité dans la vue principale : vérification par émojis, export et import des clés de salon.
//! Aucun appel réseau ni accès au disque : une action émet un [`MainEvent`], son résultat revient par `apply_verification` ou
//! `finish_key_file`.

use domain::{
    validate_key_file, validate_user_id, KeyFileAction, KeyFileReport, Passphrase, SasEmoji, VerificationCommand, VerificationStage,
    VerificationUpdate, VerificationVm, KEY_FILE_NAME, MIN_PASSPHRASE_CHARS,
};

use super::*;

const WINDOW_WIDTH: f32 = 460.0;
const DEMO_REFUSAL: &str = "Mode démonstration : aucune connexion.";
const NO_PICKER: &str = "Le sélecteur de fichiers du système n'est pas disponible : saisis le chemin du fichier.";

/// Page affichée par la fenêtre « Sécurité ».
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    KeyFile(KeyFileAction),
}

/// Tout l'état de la sécurité dans [`MainView`].
pub(super) struct SecurityPanel {
    /// Page ouverte et cycle de vie de son opération (libre, occupée, en erreur).
    page: Option<(Page, ModalState)>,
    /// Résultat du dernier export ou import.
    report: Option<String>,
    path: Entity<InputState>,
    passphrase: Entity<InputState>,
    confirmation: Entity<InputState>,
    user: Entity<InputState>,
    /// Fichier désigné dans le sélecteur du système, qui a déjà fait confirmer un éventuel remplacement.
    picked: Option<std::path::PathBuf>,
    focus: FocusHandle,
    /// Cet appareil est-il vérifié ? `None` : pas encore connu.
    session: Option<bool>,
    verification: Option<VerificationVm>,
    /// Réponse envoyée, étape suivante pas encore reçue : les boutons de réponse sont désactivés.
    answered: bool,
    /// Vérification que j'ai abandonnée : ses dernières étapes ne rouvrent pas la fenêtre.
    dismissed: Option<String>,
}

impl SecurityPanel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let mut input = |placeholder: &'static str, secret: bool| {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(secret));
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_security(window, cx);
                }
            })
            .detach();
            input
        };
        Self {
            page: None,
            report: None,
            path: input("~/Documents/waifuchat-cles.txt", false),
            passphrase: input("Phrase secrète", true),
            confirmation: input("Phrase secrète, encore une fois", true),
            user: input("@nom:serveur", false),
            picked: None,
            focus: cx.focus_handle(),
            session: None,
            verification: None,
            answered: false,
            dismissed: None,
        }
    }

    fn state(&mut self) -> Option<&mut ModalState> {
        self.page.as_mut().map(|(_, state)| state)
    }

    fn is_busy(&self) -> bool {
        self.page.as_ref().is_some_and(|(_, state)| state.is_busy())
    }
}

impl MainView {
    /// Démonstration de la vérification : la comparaison d'émojis avec un autre appareil est affichée.
    pub fn demo_verification(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::demo_timeline(window, cx);
        view.apply_verification(VerificationUpdate::Progress(demo::demo_verification()), cx);
        view
    }

    /// Nouvelle étape publiée par la tâche de vérification.
    pub fn apply_verification(&mut self, update: VerificationUpdate, cx: &mut Context<Self>) {
        match update {
            VerificationUpdate::Session(verified) => self.security.session = verified,
            VerificationUpdate::Progress(vm) => {
                if self.security.dismissed.as_ref() == Some(&vm.flow) {
                    return;
                }
                self.security.answered = false;
                // La demande est partie : la fenêtre « Sécurité » laisse la place à celle de la vérification.
                if self.security.page.as_ref().is_some_and(|(page, _)| *page == Page::Home) {
                    self.security.page = None;
                }
                self.security.verification = Some(vm);
            }
            VerificationUpdate::Failed(message) => match self.security.state() {
                Some(state) => state.fail(message),
                None => self.notice = Some(message),
            },
        }
        cx.notify();
    }

    fn send_verification(&mut self, command: VerificationCommand, cx: &mut Context<Self>) {
        if self.demo {
            self.apply_verification(VerificationUpdate::Failed(DEMO_REFUSAL.to_owned()), cx);
        } else {
            cx.emit(MainEvent::Verification(command));
        }
    }

    fn answer_verification(&mut self, command: VerificationCommand, cx: &mut Context<Self>) {
        self.security.answered = true;
        self.send_verification(command, cx);
        cx.notify();
    }

    /// Ferme la fenêtre de vérification ; si elle n'est pas terminée, l'autre appareil est prévenu.
    fn close_verification(&mut self, cx: &mut Context<Self>) {
        if let Some(vm) = self.security.verification.take() {
            if !vm.stage.is_over() {
                self.security.dismissed = Some(vm.flow.clone());
                self.send_verification(VerificationCommand::Cancel(vm.flow), cx);
            }
        }
        cx.notify();
    }

    fn open_security(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let mut state = ModalState::default();
        state.open();
        self.security.page = Some((page, state));
        self.security.report = None;
        self.security.picked = None;
        self.clear_security_inputs(window, cx);
        window.focus(&self.security.focus, cx);
        cx.notify();
    }

    /// Fermeture demandée par l'utilisateur : refusée pendant une opération.
    fn close_security(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.security.page.is_some() && !self.security.is_busy() {
            self.security.page = None;
            self.clear_security_inputs(window, cx);
            cx.notify();
        }
    }

    /// Vide les champs, phrases secrètes comprises : elles ne survivent pas à la fenêtre.
    fn clear_security_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = &self.security;
        for input in [&panel.path, &panel.passphrase, &panel.confirmation, &panel.user].map(Clone::clone) {
            input.update(cx, |state, cx| {
                state.set_disabled(false, cx);
                state.set_value("", window, cx);
            });
        }
    }

    /// Entrée ou bouton principal de la page ouverte.
    fn submit_security(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        match self.security.page.as_ref().map(|(page, _)| *page) {
            _ if self.security.is_busy() => {}
            Some(Page::Home) => {
                let typed = self.security.user.read(cx).value();
                match validate_user_id(&typed) {
                    Ok(user) => self.start_verification(VerificationCommand::StartUser(user), cx),
                    Err(message) => self.fail_security(message, cx),
                }
            }
            Some(Page::KeyFile(action)) => self.submit_key_file(action, cx),
            None => {}
        }
    }

    fn fail_security(&mut self, message: String, cx: &mut Context<Self>) {
        if let Some(state) = self.security.state() {
            state.fail(message);
        }
        cx.notify();
    }

    fn start_verification(&mut self, command: VerificationCommand, cx: &mut Context<Self>) {
        if let Some(state) = self.security.state() {
            state.start();
        }
        self.send_verification(command, cx);
        cx.notify();
    }

    fn submit_key_file(&mut self, action: KeyFileAction, cx: &mut Context<Self>) {
        let read = |input: &Entity<InputState>| input.read(cx).value();
        let panel = &self.security;
        let path = read(&panel.path);
        let (passphrase, confirmation) = (Passphrase::new(read(&panel.passphrase).to_string()), Passphrase::new(read(&panel.confirmation).to_string()));
        let request = validate_key_file(action, &path, passphrase, &confirmation, std::env::home_dir().as_deref());
        self.security.report = None;
        match request {
            Err(message) => self.fail_security(message, cx),
            Ok(_) if self.demo => self.fail_security(DEMO_REFUSAL.to_owned(), cx),
            Ok(mut request) => {
                request.overwrite = self.security.picked.as_ref() == Some(&request.path);
                if let Some(state) = self.security.state() {
                    state.start();
                }
                cx.emit(MainEvent::KeyFile(Handoff::new(request)));
                cx.notify();
            }
        }
    }

    /// Résultat d'un export ou d'un import. Succès : les phrases secrètes sont effacées ; échec : la saisie reste, pour corriger.
    pub fn finish_key_file(&mut self, result: Result<KeyFileReport, String>, window: &mut Window, cx: &mut Context<Self>) {
        match result {
            Ok(report) => {
                if let Some(state) = self.security.state() {
                    // Libre de nouveau, sans erreur, fenêtre toujours ouverte pour montrer le résultat.
                    state.succeed();
                    state.open();
                }
                self.security.picked = None;
                self.clear_security_inputs(window, cx);
                self.security.report = Some(report.message());
            }
            Err(message) => self.fail_security(message, cx),
        }
        cx.notify();
    }

    /// Sélecteur du système : fichier à créer pour un export, fichier existant pour un import.
    fn browse_key_file(&mut self, action: KeyFileAction, window: &mut Window, cx: &mut Context<Self>) {
        let home = std::env::home_dir().unwrap_or_default();
        let (new_path, existing) = match action {
            KeyFileAction::Export => (Some(cx.prompt_for_new_path(&home, Some(KEY_FILE_NAME))), None),
            KeyFileAction::Import => {
                let options = PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Importer".into()) };
                (None, Some(cx.prompt_for_paths(options)))
            }
        };
        cx.spawn_in(window, async move |this, cx| {
            let outcome = match (new_path, existing) {
                (Some(path), _) => classify_pick(path.await.map(|result| result.map(|path| path.map(|path| vec![path])))),
                (_, Some(paths)) => classify_pick(paths.await),
                _ => return,
            };
            this.update_in(cx, |this, window, cx| match outcome {
                PickResult::Chosen(path) => {
                    let shown = path.to_string_lossy().into_owned();
                    this.security.path.update(cx, |state, cx| state.set_value(shown, window, cx));
                    this.security.picked = Some(path);
                    cx.notify();
                }
                PickResult::Cancelled => {}
                PickResult::Unavailable => this.fail_security(NO_PICKER.to_owned(), cx),
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn security_button(&self, cx: &mut Context<Self>) -> Button {
        Button::new("security-open").label("Sécurité").on_click(cx.listener(|this, _, window, cx| this.open_security(Page::Home, window, cx)))
    }

    /// Cadre commun aux deux fenêtres : voile, panneau centré, titre.
    fn security_frame(id: &'static str, title: &'static str, p: Palette, content: Vec<AnyElement>) -> Stateful<Div> {
        div()
            .id(id)
            .absolute()
            .size_full()
            .occlude()
            .bg(p.scrim)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w(px(WINDOW_WIDTH))
                    .flex()
                    .flex_col()
                    .gap_3()
                    .p_4()
                    .rounded_lg()
                    .bg(p.panel)
                    .border_1()
                    .border_color(p.border)
                    .child(div().text_lg().text_color(p.text).child(title))
                    .children(content),
            )
    }

    fn paragraph(text: impl Into<SharedString>, color: Hsla) -> AnyElement {
        div().text_sm().text_color(color).child(text.into()).into_any_element()
    }

    fn message(id: &'static str, text: String, color: Hsla) -> AnyElement {
        let label = SharedString::from(text.clone());
        div().id(id).text_sm().text_color(color).child(text).test_support().aria_label(label).into_any_element()
    }

    pub(super) fn security_window(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = Palette::of(cx);
        let (page, state) = self.security.page.as_ref()?;
        let busy = state.is_busy();
        let (title, mut content) = match page {
            Page::Home => ("Sécurité", self.security_home(busy, p, cx)),
            Page::KeyFile(action) => (
                match action {
                    KeyFileAction::Export => "Exporter les clés de salon",
                    KeyFileAction::Import => "Importer des clés de salon",
                },
                self.key_file_page(*action, busy, p, cx),
            ),
        };
        if let ModalState::Open { error: Some(message), .. } = state {
            content.push(Self::message("security-error", message.clone(), p.error));
        }
        if let Some(report) = &self.security.report {
            content.push(Self::message("security-report", report.clone(), p.presence_online));
        }
        let close = Button::new("security-close")
            .label("Fermer")
            .disabled(busy)
            .on_click(cx.listener(|this, _, window, cx| this.close_security(window, cx)));
        let submit = match page {
            Page::Home => None,
            Page::KeyFile(action) => Some(if *action == KeyFileAction::Export { "Exporter" } else { "Importer" }),
        }
        .map(|label| {
            Button::new("security-submit")
                .primary()
                .label(label)
                .loading(busy)
                .disabled(busy)
                .on_click(cx.listener(|this, _, window, cx| this.submit_security(window, cx)))
        });
        content.push(div().flex().justify_end().gap_2().child(close).children(submit).into_any_element());
        Some(
            Self::security_frame("security-window", title, p, content)
                .track_focus(&self.security.focus)
                // Échap : action quand un champ a le focus, simple touche sinon.
                .capture_action(cx.listener(|this, _: &Escape, window, cx| this.close_security(window, cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_security(window, cx);
                    }
                }))
                .test_support()
                .aria_label(title)
                .into_any_element(),
        )
    }

    fn security_home(&self, busy: bool, p: Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (session, color) = match self.security.session {
            Some(true) => ("Cet appareil est vérifié.", p.presence_online),
            Some(false) => ("Cet appareil n'est pas vérifié : tes contacts ne peuvent pas savoir qu'il est à toi.", p.presence_away),
            None => ("État de cet appareil pas encore connu.", p.text_secondary),
        };
        let open = |id: &'static str, label: &'static str, action: KeyFileAction, cx: &mut Context<Self>| {
            Button::new(id)
                .label(label)
                .small()
                .disabled(busy)
                .on_click(cx.listener(move |this, _, window, cx| this.open_security(Page::KeyFile(action), window, cx)))
        };
        vec![
            Self::message("security-session", session.to_owned(), color),
            Button::new("verify-own")
                .primary()
                .label("Vérifier avec un autre de mes appareils")
                .loading(busy)
                .disabled(busy)
                .on_click(cx.listener(|this, _, _, cx| this.start_verification(VerificationCommand::StartOwn, cx)))
                .into_any_element(),
            Self::paragraph("Ou vérifier une personne (une conversation directe est créée si vous n'en avez pas) :", p.text_secondary),
            div()
                .flex()
                .gap_2()
                .child(div().flex_1().child(Input::new(&self.security.user).id("verify-user-input").bg(p.field).disabled(busy)))
                .child(
                    Button::new("verify-user")
                        .label("Vérifier")
                        .disabled(busy)
                        .on_click(cx.listener(|this, _, window, cx| this.submit_security(window, cx))),
                )
                .into_any_element(),
            Self::paragraph("Clés de salon : un fichier protégé par une phrase secrète, au format d'Element.", p.text_secondary),
            div()
                .flex()
                .gap_2()
                .child(open("keys-export", "Exporter les clés…", KeyFileAction::Export, cx))
                .child(open("keys-import", "Importer des clés…", KeyFileAction::Import, cx))
                .into_any_element(),
        ]
    }

    fn key_file_page(&self, action: KeyFileAction, busy: bool, p: Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let field = |id: &'static str, input: &Entity<InputState>| Input::new(input).id(id).bg(p.field).disabled(busy);
        let export = action == KeyFileAction::Export;
        let explanation = if export {
            format!(
                "Le fichier permet de lire tes anciens messages chiffrés. Choisis une phrase secrète d'au moins {MIN_PASSPHRASE_CHARS} \
                 caractères : sans elle, il est inutilisable."
            )
        } else {
            "Choisis un fichier exporté depuis WaifuChat ou Element, et saisis sa phrase secrète.".to_owned()
        };
        let mut content = vec![
            Self::paragraph(explanation, p.text_secondary),
            div()
                .flex()
                .gap_2()
                .child(div().flex_1().child(field("keys-path", &self.security.path)))
                .child(
                    Button::new("keys-browse")
                        .label("Parcourir…")
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| this.browse_key_file(action, window, cx))),
                )
                .into_any_element(),
            field("keys-passphrase", &self.security.passphrase).into_any_element(),
        ];
        if export {
            content.push(field("keys-confirmation", &self.security.confirmation).into_any_element());
        }
        content
    }

    /// Fenêtre de la vérification en cours, au-dessus de tout le reste.
    pub(super) fn verification_window(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = Palette::of(cx);
        let vm = self.security.verification.as_ref()?;
        let answered = self.security.answered;
        let who = vm.peer.label();
        let answer = |id: &'static str, label: &'static str, command: VerificationCommand, cx: &mut Context<Self>| {
            Button::new(id)
                .label(label)
                .disabled(answered)
                .on_click(cx.listener(move |this, _, _, cx| this.answer_verification(command.clone(), cx)))
        };
        let close = |label: &'static str, cx: &mut Context<Self>| {
            Button::new("verification-close").label(label).on_click(cx.listener(|this, _, _, cx| this.close_verification(cx)))
        };
        let flow = || vm.flow.clone();
        let (title, mut content, buttons) = match &vm.stage {
            VerificationStage::Requested => (
                "Demande de vérification",
                vec![
                    Self::paragraph(format!("Demande reçue de {who}."), p.text),
                    Self::paragraph("Accepte seulement si tu attends cette demande et que tu peux voir l'autre écran.", p.text_secondary),
                ],
                vec![close("Refuser", cx), answer("verification-accept", "Accepter", VerificationCommand::Accept(flow()), cx).primary()],
            ),
            VerificationStage::Waiting => (
                "Vérification en cours",
                vec![Self::paragraph(format!("En attente de {who}. Accepte la demande sur l'autre écran, puis compare les émojis."), p.text)],
                vec![close("Annuler", cx)],
            ),
            VerificationStage::Compare { emojis, decimals } => (
                "Compare les deux écrans",
                vec![
                    Self::paragraph(format!("L'autre écran ({who}) doit montrer la même suite, dans le même ordre."), p.text),
                    Self::sas_code(emojis, *decimals, p),
                ],
                vec![
                    close("Annuler", cx),
                    answer("verification-mismatch", "Ils sont différents", VerificationCommand::Mismatch(flow()), cx),
                    answer("verification-match", "Ils sont identiques", VerificationCommand::Confirm(flow()), cx).primary(),
                ],
            ),
            VerificationStage::Confirmed => (
                "Vérification en cours",
                vec![Self::paragraph(format!("Tu as confirmé. En attente de la confirmation de {who}."), p.text)],
                vec![close("Annuler", cx)],
            ),
            VerificationStage::Done => (
                "Vérification réussie",
                vec![Self::paragraph(format!("{} : identité confirmée.", upper_first(&who)), p.presence_online)],
                vec![close("Fermer", cx).primary()],
            ),
            VerificationStage::Cancelled(reason) => (
                "Vérification interrompue",
                vec![Self::message("verification-reason", reason.clone(), p.error)],
                vec![close("Fermer", cx)],
            ),
        };
        content.push(div().flex().justify_end().gap_2().children(buttons).into_any_element());
        Some(
            Self::security_frame("verification-window", title, p, content)
                .test_support()
                .aria_label(SharedString::from(format!("{title} : {who}")))
                .into_any_element(),
        )
    }

    /// Les sept émojis avec leur nom ; à défaut (l'autre appareil n'en propose pas), les trois nombres.
    fn sas_code(emojis: &[SasEmoji], (a, b, c): (u16, u16, u16), p: Palette) -> AnyElement {
        if emojis.is_empty() {
            let code = format!("{a} · {b} · {c}");
            let label = SharedString::from(code.clone());
            return div().id("sas-decimals").text_xl().text_color(p.text).child(code).test_support().aria_label(label).into_any_element();
        }
        div()
            .flex()
            .flex_wrap()
            .justify_center()
            .gap_2()
            .children(emojis.iter().enumerate().map(|(n, emoji)| {
                div()
                    .id(SharedString::from(format!("sas-emoji-{n}")))
                    .w(px(96.0))
                    .py_2()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .rounded_md()
                    .bg(p.field)
                    .child(div().text_size(px(28.0)).child(emoji.symbol.clone()))
                    .child(div().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(emoji.name.clone()))
                    .test_support()
                    .aria_label(SharedString::from(format!("{} {}", emoji.symbol, emoji.name)))
            }))
            .into_any_element()
    }
}

fn upper_first(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}
