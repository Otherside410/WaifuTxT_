//! Fenêtre « Profil » : photo, bannière, nom, bio, présence, et liste des appareils. Elle n'exécute rien : chaque action part en
//! [`ProfileEvent::Command`], le résultat revient par [`ProfileView::finish`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use domain::{
    validate_name, validate_profile_text, AccountPassword, AvatarDraft, Crop, DeviceVm, ImageBytes, Presence, ProfileCommand,
    ProfileSection, ProfileUpdate, ProfileVm, MAX_BIO_CHARS, MAX_DEVICE_NAME_CHARS, MAX_DISPLAY_NAME_CHARS, MAX_STATUS_CHARS,
    PRESENCE_CHOICES,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::*;

use crate::main_view::{classify_pick, decodable_image, PickResult};
use crate::theme_gpui::Palette;

const META_TEXT_SIZE: f32 = 11.0;
const AVATAR_SIDE: f32 = 72.0;
const BANNER_HEIGHT: f32 = 80.0;
/// Côté du cadre de recadrage.
const CROP_FRAME: f32 = 280.0;
const ZOOM_STEP: f32 = 1.25;
const NO_PICKER: &str = "Le sélecteur de fichiers du système n'est pas disponible (portail xdg-desktop-portal introuvable ?).";

#[derive(Debug)]
pub enum ProfileEvent {
    Command(ProfileCommand),
    /// Supprimer cet appareil-ci revient à se déconnecter.
    SignOut,
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Profile,
    Devices,
}

/// Photo en cours de cadrage.
struct Cropping {
    draft: AvatarDraft,
    image: Arc<Image>,
    crop: Crop,
    /// Dernière position de la souris, bouton enfoncé.
    drag: Option<Point<Pixels>>,
}

/// Suppression qui attend sa confirmation.
struct Deleting {
    device: DeviceVm,
    password_required: bool,
}

pub struct ProfileView {
    focus: FocusHandle,
    page: Page,
    /// `None` : pas encore reçu.
    profile: Option<ProfileVm>,
    avatar: Option<Arc<Image>>,
    banner: Option<Arc<Image>>,
    name: Entity<InputState>,
    bio: Entity<TextareaState>,
    status: Entity<InputState>,
    presence: Presence,
    cropping: Option<Cropping>,
    devices: Option<Vec<DeviceVm>>,
    renaming: Option<String>,
    device_name: Entity<InputState>,
    deleting: Option<Deleting>,
    password: Entity<InputState>,
    /// Une commande à la fois par partie de la fenêtre.
    busy: HashSet<ProfileSection>,
    notes: HashMap<ProfileSection, Result<&'static str, String>>,
}

impl EventEmitter<ProfileEvent> for ProfileView {}

fn image_of(bytes: &Option<ImageBytes>) -> Option<Arc<Image>> {
    bytes.as_ref().and_then(|bytes| decodable_image(&bytes.0))
}

impl ProfileView {
    /// L'appelant s'abonne, puis appelle [`ProfileView::load`].
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let mut input = |placeholder: &'static str, masked: bool| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).masked(masked))
        };
        let (name, status) = (input("Nom d'affichage", false), input("Ex. En train de coder…", false));
        let (device_name, password) = (input("Nom de l'appareil", false), input("Mot de passe du compte", true));
        let bio = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 5).placeholder("Parle de toi en quelques mots…"));
        Self {
            focus,
            page: Page::Profile,
            profile: None,
            avatar: None,
            banner: None,
            name,
            bio,
            status,
            presence: Presence::Online,
            cropping: None,
            devices: None,
            renaming: None,
            device_name,
            deleting: None,
            password,
            busy: HashSet::new(),
            notes: HashMap::new(),
        }
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        self.send(ProfileCommand::Load, cx);
        self.send(ProfileCommand::LoadDevices, cx);
    }

    fn send(&mut self, command: ProfileCommand, cx: &mut Context<Self>) {
        let section = command.section();
        if self.busy.insert(section) {
            self.notes.remove(&section);
            cx.emit(ProfileEvent::Command(command));
            cx.notify();
        }
    }

    /// Envoie une saisie validée, ou montre pourquoi elle ne l'est pas.
    fn submit(&mut self, section: ProfileSection, command: Result<ProfileCommand, String>, cx: &mut Context<Self>) {
        match command {
            Ok(command) => self.send(command, cx),
            Err(message) => {
                self.notes.insert(section, Err(message));
                cx.notify();
            }
        }
    }

    /// Résultat de la commande en cours dans `section`.
    pub fn finish(
        &mut self,
        section: ProfileSection,
        result: Result<ProfileUpdate, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy.remove(&section);
        match result {
            Ok(update) => self.apply(section, update, window, cx),
            Err(message) => {
                self.notes.insert(section, Err(message));
            }
        }
        cx.notify();
    }

    fn apply(&mut self, section: ProfileSection, update: ProfileUpdate, window: &mut Window, cx: &mut Context<Self>) {
        match update {
            ProfileUpdate::Loaded(profile) => {
                self.name.update(cx, |state, cx| state.set_value(profile.display_name.clone(), window, cx));
                self.bio.update(cx, |state, cx| state.set_value(profile.bio.clone(), window, cx));
                self.status.update(cx, |state, cx| state.set_value(profile.status.clone(), window, cx));
                self.presence = profile.presence;
                self.avatar = image_of(&profile.avatar);
                self.banner = image_of(&profile.banner);
                self.profile = Some(profile);
            }
            ProfileUpdate::AvatarReady(draft) => match decodable_image(&draft.preview.0) {
                Some(image) => self.cropping = Some(Cropping { draft, image, crop: Crop::default(), drag: None }),
                None => {
                    self.notes.insert(section, Err("Image illisible.".to_owned()));
                }
            },
            ProfileUpdate::AvatarSaved(bytes) => {
                self.avatar = decodable_image(&bytes.0);
                self.back_to_page(window, cx);
                self.notes.insert(section, Ok("Photo enregistrée."));
            }
            ProfileUpdate::BannerSaved(bytes) => {
                self.notes.insert(section, Ok(if bytes.is_some() { "Bannière enregistrée." } else { "Bannière retirée." }));
                self.banner = image_of(&bytes);
            }
            ProfileUpdate::Saved => {
                self.notes.insert(section, Ok("Enregistré."));
            }
            ProfileUpdate::Devices(devices) => {
                self.devices = Some(devices);
                if self.deleting.is_some() || self.renaming.is_some() {
                    self.back_to_page(window, cx);
                }
            }
            ProfileUpdate::PasswordRequired(id) => {
                if let Some(deleting) = self.deleting.as_mut().filter(|deleting| deleting.device.id == id) {
                    deleting.password_required = true;
                }
            }
        }
    }

    /// Referme ce qui est ouvert par-dessus la page, et oublie le mot de passe saisi. Le champ ou le bouton qui avait le focus
    /// disparaît : il revient à la fenêtre, sans quoi Échap ne répondrait plus.
    fn back_to_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.deleting = None;
        self.cropping = None;
        self.renaming = None;
        self.password.update(cx, |state, cx| state.set_value("", window, cx));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Échap : ferme ce qui est ouvert par-dessus, puis la fenêtre.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cropping.is_some() && self.is_busy(ProfileSection::Avatar) {
            return;
        }
        if self.deleting.is_some() || self.cropping.is_some() || self.renaming.is_some() {
            self.back_to_page(window, cx);
        } else {
            cx.emit(ProfileEvent::Closed);
        }
    }

    fn pick(&mut self, section: ProfileSection, command: fn(std::path::PathBuf) -> ProfileCommand, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choisir".into()) });
        cx.spawn(async move |this, cx| {
            let outcome = classify_pick(paths.await);
            this.update(cx, |this, cx| match outcome {
                PickResult::Chosen(path) => this.send(command(path), cx),
                PickResult::Cancelled => {}
                PickResult::Unavailable => this.submit(section, Err(NO_PICKER.to_owned()), cx),
            })
            .ok();
        })
        .detach();
    }

    fn confirm_avatar(&mut self, cx: &mut Context<Self>) {
        if let Some(cropping) = &self.cropping {
            let crop = (!cropping.draft.animated).then_some(cropping.crop);
            self.send(ProfileCommand::SetAvatar { original: cropping.draft.original.clone(), crop }, cx);
        }
    }

    fn edit_crop(&mut self, edit: impl FnOnce(Crop, (u32, u32)) -> Crop, cx: &mut Context<Self>) {
        if let Some(cropping) = self.cropping.as_mut().filter(|cropping| !cropping.draft.animated) {
            cropping.crop = edit(cropping.crop, cropping.draft.size);
            cx.notify();
        }
    }

    fn drag_crop(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(cropping) = &mut self.cropping else { return };
        let Some(from) = cropping.drag.filter(|_| event.dragging()) else {
            cropping.drag = None;
            return;
        };
        cropping.drag = Some(event.position);
        let moved = event.position - from;
        self.edit_crop(|crop, size| crop.dragged(f32::from(moved.x) / CROP_FRAME, f32::from(moved.y) / CROP_FRAME, size), cx);
    }

    fn confirm_deletion(&mut self, cx: &mut Context<Self>) {
        let Some(deleting) = &self.deleting else { return };
        if deleting.device.current {
            cx.emit(ProfileEvent::SignOut);
            return;
        }
        let id = deleting.device.id.clone();
        let typed = self.password.read(cx).value();
        if deleting.password_required && typed.is_empty() {
            self.submit(ProfileSection::Devices, Err("Saisis le mot de passe du compte.".to_owned()), cx);
            return;
        }
        let password = deleting.password_required.then(|| AccountPassword::new(typed.to_string()));
        self.send(ProfileCommand::DeleteDevice { id, password }, cx);
    }

    // ───────────────────────── rendu ─────────────────────────

    fn is_busy(&self, section: ProfileSection) -> bool {
        self.busy.contains(&section)
    }

    /// Retour d'une partie de la fenêtre : attente, réussite ou erreur.
    fn note(&self, section: ProfileSection, id: &'static str, p: Palette) -> Option<impl IntoElement> {
        let (text, color) = match self.notes.get(&section) {
            _ if self.is_busy(section) => ("En cours…".to_owned(), p.text_secondary),
            Some(Ok(message)) => ((*message).to_owned(), p.text_secondary),
            Some(Err(message)) => (message.clone(), p.error),
            None => return None,
        };
        let label = SharedString::from(text.clone());
        Some(div().id(id).text_size(px(META_TEXT_SIZE)).text_color(color).child(text).test_support().aria_label(label))
    }

    fn title(text: &'static str, p: Palette) -> Div {
        div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(text)
    }

    fn hint(text: &'static str, p: Palette) -> Div {
        div().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(text)
    }

    fn block() -> Div {
        div().flex_none().flex().flex_col().gap_2()
    }

    fn profile_page(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        if self.profile.is_none() {
            return div()
                .flex()
                .flex_col()
                .gap_2()
                .children(self.note(ProfileSection::Profile, "profile-note", p))
                .child(
                    Button::new("profile-retry")
                        .label("Réessayer")
                        .disabled(self.is_busy(ProfileSection::Profile))
                        .on_click(cx.listener(|this, _, _, cx| this.send(ProfileCommand::Load, cx))),
                )
                .into_any_element();
        }
        let banner = div().relative().h(px(BANNER_HEIGHT)).rounded_md().overflow_hidden().bg(p.field).children(self.banner.clone().map(|image| {
            img(image).id("profile-banner").absolute().top_0().left_0().size_full().rounded_md().object_fit(ObjectFit::Cover).test_support()
        }));
        let round = div().size(px(AVATAR_SIDE)).flex_none().rounded(px(AVATAR_SIDE / 2.0)).bg(p.field).children(self.avatar.clone().map(|image| {
            img(image).id("profile-avatar").size(px(AVATAR_SIDE)).rounded(px(AVATAR_SIDE / 2.0)).object_fit(ObjectFit::Cover).test_support()
        }));
        let (avatar_busy, banner_busy) = (self.is_busy(ProfileSection::Avatar), self.is_busy(ProfileSection::Banner));
        let save = |id: &'static str, section: ProfileSection| Button::new(id).label("Enregistrer").small().disabled(self.is_busy(section));

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                Self::block()
                    .child(Self::title("Bannière", p))
                    .child(banner)
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(Button::new("banner-pick").label("Choisir une bannière…").small().disabled(banner_busy).on_click(cx.listener(
                                |this, _, _, cx| this.pick(ProfileSection::Banner, ProfileCommand::SetBanner, cx),
                            )))
                            .children(self.banner.is_some().then(|| {
                                Button::new("banner-remove")
                                    .label("Retirer")
                                    .small()
                                    .disabled(banner_busy)
                                    .on_click(cx.listener(|this, _, _, cx| this.send(ProfileCommand::RemoveBanner, cx)))
                            })),
                    )
                    .child(Self::hint("PNG, JPEG, WebP ou GIF, 8 Mo au plus. Envoyée telle quelle, visible de tous.", p))
                    .children(self.note(ProfileSection::Banner, "banner-note", p)),
            )
            .child(
                div().flex_none().flex().gap_3().child(round).child(
                    Self::block()
                        .child(Self::title("Photo de profil", p))
                        .child(div().flex().child(
                            Button::new("avatar-pick").label("Choisir une photo…").small().disabled(avatar_busy).on_click(cx.listener(
                                |this, _, _, cx| this.pick(ProfileSection::Avatar, ProfileCommand::PrepareAvatar, cx),
                            )),
                        ))
                        .child(Self::hint("PNG, JPEG ou WebP à recadrer, ou GIF animé envoyé tel quel. 15 Mo au plus.", p))
                        .children(self.note(ProfileSection::Avatar, "avatar-note", p)),
                ),
            )
            .child(
                Self::block()
                    .child(Self::title("Nom d'affichage", p))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.name).id("profile-name").bg(p.field)))
                            .child(save("name-save", ProfileSection::Name).on_click(cx.listener(|this, _, _, cx| {
                                let name = validate_name(&this.name.read(cx).value(), MAX_DISPLAY_NAME_CHARS);
                                this.submit(ProfileSection::Name, name.map(ProfileCommand::SetName), cx);
                            }))),
                    )
                    .children(self.note(ProfileSection::Name, "name-note", p)),
            )
            .child(
                Self::block()
                    .child(Self::title("Bio", p))
                    .child(div().rounded_md().bg(p.field).child(Textarea::new(&self.bio).accessibility_id("profile-bio").aria_label("Bio")))
                    .child(div().flex().child(save("bio-save", ProfileSection::Bio).on_click(cx.listener(|this, _, _, cx| {
                        let bio = validate_profile_text(&this.bio.read(cx).value(), MAX_BIO_CHARS);
                        this.submit(ProfileSection::Bio, bio.map(ProfileCommand::SetBio), cx);
                    }))))
                    .children(self.note(ProfileSection::Bio, "bio-note", p)),
            )
            .child(
                Self::block()
                    .child(Self::title("Présence et statut", p))
                    .child(div().flex().gap_2().children(PRESENCE_CHOICES.map(|(presence, label)| {
                        let id = match presence {
                            Presence::Unavailable => "presence-away",
                            Presence::Offline => "presence-offline",
                            Presence::Online | Presence::Unknown => "presence-online",
                        };
                        let button = Button::new(id).label(label).small();
                        let button = if self.presence == presence { button.primary() } else { button };
                        button.on_click(cx.listener(move |this, _, _, cx| {
                            this.presence = presence;
                            cx.notify();
                        }))
                    })))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&self.status).id("profile-status").bg(p.field)))
                            .child(save("presence-save", ProfileSection::Presence).on_click(cx.listener(|this, _, _, cx| {
                                let presence = this.presence;
                                let status = validate_profile_text(&this.status.read(cx).value(), MAX_STATUS_CHARS);
                                let command = status.map(|status| ProfileCommand::SetPresence { presence, status });
                                this.submit(ProfileSection::Presence, command, cx);
                            }))),
                    )
                    .children(self.note(ProfileSection::Presence, "presence-note", p)),
            )
            .into_any_element()
    }

    fn crop_page(&self, cropping: &Cropping, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let animated = cropping.draft.animated;
        let busy = self.is_busy(ProfileSection::Avatar);
        let (x, y, side) = cropping.crop.square(cropping.draft.size);
        let scale = CROP_FRAME / side;
        let (width, height) = (cropping.draft.size.0 as f32 * scale, cropping.draft.size.1 as f32 * scale);
        let zoom = |id: &'static str, label: &'static str, factor: f32| {
            Button::new(id)
                .label(label)
                .small()
                .disabled(busy || animated)
                .on_click(cx.listener(move |this, _, _, cx| this.edit_crop(|crop, size| crop.zoomed(factor, size), cx)))
        };
        let zoom_buttons = [zoom("crop-zoom-out", "Réduire", 1.0 / ZOOM_STEP), zoom("crop-zoom-in", "Agrandir", ZOOM_STEP)];
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_3()
            .child(
                div()
                    .id("crop-frame")
                    .relative()
                    .size(px(CROP_FRAME))
                    .overflow_hidden()
                    .bg(p.field)
                    .cursor_grab()
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, event: &MouseDownEvent, _, _| {
                        if let Some(cropping) = &mut this.cropping {
                            cropping.drag = Some(event.position);
                        }
                    }))
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| this.drag_crop(event, cx)))
                    .child(img(cropping.image.clone()).absolute().left(px(-x * scale)).top(px(-y * scale)).w(px(width)).h(px(height)))
                    // Ce que montrera l'avatar rond.
                    .child(div().absolute().top_0().left_0().size_full().rounded_full().border_2().border_color(p.accent))
                    .test_support()
                    .aria_label("Cadrage de la photo"),
            )
            .child(Self::hint(
                if animated { "Un GIF est envoyé tel quel, pour garder son animation." } else { "Fais glisser la photo ; le cercle montre l'avatar." },
                p,
            ))
            .child(div().flex().gap_2().children(zoom_buttons))
            .children(self.note(ProfileSection::Avatar, "avatar-note", p))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(Button::new("crop-cancel").label("Annuler").disabled(busy).on_click(cx.listener(|this, _, window, cx| this.back_to_page(window, cx))))
                    .child(
                        Button::new("crop-confirm")
                            .primary()
                            .label("Enregistrer la photo")
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_avatar(cx))),
                    ),
            )
            .into_any_element()
    }

    fn device_row(&self, index: usize, device: &DeviceVm, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.is_busy(ProfileSection::Devices);
        let id = |name: &str| SharedString::from(format!("device-{name}-{index}"));
        let row = div()
            .id(id("row"))
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(if device.current { p.accent } else { p.border });
        let label = SharedString::from(if device.current { format!("{} [cet appareil]", device.name) } else { device.name.clone() });
        let row = if self.renaming.as_ref() == Some(&device.id) {
            let device_id = device.id.clone();
            row.child(div().flex_1().child(Input::new(&self.device_name).id("device-name").small().bg(p.field)))
                .child(Button::new("device-rename-cancel").label("Annuler").small().on_click(cx.listener(|this, _, window, cx| this.back_to_page(window, cx))))
                .child(Button::new("device-rename-save").label("Enregistrer").small().disabled(busy).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let name = validate_name(&this.device_name.read(cx).value(), MAX_DEVICE_NAME_CHARS);
                        let command = name.map(|name| ProfileCommand::RenameDevice { id: device_id.clone(), name });
                        this.submit(ProfileSection::Devices, command, cx);
                    },
                )))
        } else {
            let (renamed, deleted) = (device.clone(), device.clone());
            let details = [Some(device.id.clone()), device.last_seen.clone(), device.current.then(|| "cet appareil".to_owned())];
            row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().text_color(p.text).child(device.name.clone()))
                    .child(
                        div()
                            .text_size(px(META_TEXT_SIZE))
                            .text_color(p.text_secondary)
                            .child(details.into_iter().flatten().collect::<Vec<_>>().join(" · ")),
                    ),
            )
            .child(Button::new(id("rename")).label("Renommer").small().disabled(busy).on_click(cx.listener(move |this, _, window, cx| {
                this.device_name.update(cx, |state, cx| state.set_value(renamed.name.clone(), window, cx));
                this.renaming = Some(renamed.id.clone());
                cx.notify();
            })))
            .child(
                Button::new(id("delete"))
                    .label(if device.current { "Se déconnecter" } else { "Supprimer" })
                    .small()
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.notes.remove(&ProfileSection::Devices);
                        this.deleting = Some(Deleting { device: deleted.clone(), password_required: false });
                        cx.notify();
                    })),
            )
        };
        row.test_support().aria_label(label)
    }

    fn deletion_page(&self, deleting: &Deleting, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.is_busy(ProfileSection::Devices);
        let question = if deleting.device.current { "Déconnecter cet appareil ?" } else { "Supprimer cet appareil ?" };
        let warning = if deleting.device.current {
            "C'est l'appareil que tu utilises : tu seras déconnecté tout de suite, et ses clés de déchiffrement seront effacées. Sans ta \
             clé de récupération ou un autre appareil, l'historique chiffré sera perdu."
        } else {
            "Il sera déconnecté et ne pourra plus lire tes messages. Cette action est définitive."
        };
        div()
            .id("device-confirm")
            .flex()
            .flex_col()
            .gap_3()
            .child(Self::title(question, p))
            .child(div().text_sm().text_color(p.text).child(format!("{} ({})", deleting.device.name, deleting.device.id)))
            .child(
                div()
                    .text_sm()
                    .text_color(if deleting.device.current { p.error } else { p.text_secondary })
                    .child(warning),
            )
            .children(deleting.password_required.then(|| {
                Self::block()
                    .child(Self::hint("Ton serveur demande le mot de passe du compte pour confirmer.", p))
                    .child(Input::new(&self.password).id("device-password").bg(p.field))
            }))
            .children(self.note(ProfileSection::Devices, "devices-note", p))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(Button::new("device-delete-cancel").label("Annuler").disabled(busy).on_click(cx.listener(|this, _, window, cx| this.back_to_page(window, cx))))
                    .child(
                        Button::new("device-delete-confirm")
                            .primary()
                            .label(if deleting.device.current { "Se déconnecter" } else { "Supprimer" })
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_deletion(cx))),
                    ),
            )
            .test_support()
            .aria_label(SharedString::from(warning))
            .into_any_element()
    }

    fn devices_page(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        if let Some(deleting) = &self.deleting {
            return self.deletion_page(deleting, p, cx);
        }
        let rows: Vec<_> = self.devices.iter().flatten().enumerate().map(|(index, device)| self.device_row(index, device, p, cx)).collect();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(Self::hint("Supprime un appareil que tu ne reconnais pas ou que tu n'utilises plus.", p))
            .children(self.note(ProfileSection::Devices, "devices-note", p))
            .children(rows)
            .child(div().flex_none().flex().child(
                Button::new("devices-refresh")
                    .label("Actualiser")
                    .small()
                    .disabled(self.is_busy(ProfileSection::Devices))
                    .on_click(cx.listener(|this, _, _, cx| this.send(ProfileCommand::LoadDevices, cx))),
            ))
            .into_any_element()
    }
}

impl Render for ProfileView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let (title, body) = match (&self.cropping, self.page) {
            (Some(cropping), _) => ("Cadrer la photo", self.crop_page(cropping, p, cx)),
            (None, Page::Profile) => ("Profil", self.profile_page(p, cx)),
            (None, Page::Devices) => ("Appareils", self.devices_page(p, cx)),
        };
        let tabs = [("tab-profile", "Profil", Page::Profile), ("tab-devices", "Appareils", Page::Devices)].map(|(id, label, page)| {
            let button = Button::new(id).label(label).small();
            let button = if self.page == page { button.primary() } else { button };
            button.on_click(cx.listener(move |this, _, _, cx| {
                this.page = page;
                cx.notify();
            }))
        });
        div()
            .id("profile-window")
            .track_focus(&self.focus)
            .absolute()
            .size_full()
            .occlude()
            .bg(p.scrim)
            .flex()
            .items_center()
            .justify_center()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.dismiss(window, cx);
                }
            }))
            .child(
                div()
                    .w(px(560.0))
                    .max_h(relative(0.94))
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .bg(p.panel)
                    .border_1()
                    .border_color(p.border)
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap_2()
                            .p_4()
                            .child(div().flex_1().text_lg().text_color(p.text).child(title))
                            .children(self.cropping.is_none().then_some(tabs).into_iter().flatten())
                            .child(Button::new("profile-close").label("Fermer").small().on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(ProfileEvent::Closed);
                            }))),
                    )
                    .child(
                        div().id("profile-body").flex_1().min_h_0().overflow_y_scroll().px_4().pb_4().flex().flex_col().child(body).test_support(),
                    ),
            )
            .test_support()
            .aria_label(title)
    }
}
