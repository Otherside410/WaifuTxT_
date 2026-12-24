//! Panneau d'un fil : message d'origine en tête, réponses, champ de réponse. Il n'exécute rien : chaque action part en
//! [`ThreadPanelEvent::Command`], les messages arrivent par [`ThreadPanel::apply`].

use std::collections::HashMap;
use std::sync::Arc;

use domain::{
    avatar_key, prepare_message, replies_label, split_thread, EventId, EventState, EventVm, FailedAction, MediaKind, MediaPayload, RoomId,
    TimelineState, TimelineStatus, TimelineUpdate,
};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::{Disableable, Sizable};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;

use crate::grouping::{avatar_slot, starts_group, status_suffix};
use crate::main_view::decodable_image;
use crate::theme_gpui::Palette;

pub(crate) const THREAD_PANEL_WIDTH: f32 = 320.0;
const AVATAR_SIDE: f32 = 28.0;
const IMAGE_SIDE: f32 = 160.0;
const BODY_TEXT_SIZE: f32 = 13.0;
const META_TEXT_SIZE: f32 = 11.0;
/// En dessous, la page plus ancienne est demandée d'office : un fil court s'affiche en entier.
const FILL_MESSAGES: usize = 20;

/// Action sur le fil ouvert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadCommand {
    Send(String),
    Edit { event_id: EventId, body: String },
    Delete(EventId),
    LoadOlder,
    /// Lu jusqu'au dernier message du fil ; le reste du salon n'est pas concerné.
    MarkRead,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadPanelEvent {
    Command(ThreadCommand),
    /// Rouvrir le fil après un échec.
    Reload,
    Closed,
}

pub struct ThreadPanel {
    root: EventId,
    /// Origine déjà affichée ailleurs, en attendant celle du fil.
    known_root: Option<EventVm>,
    timeline: TimelineState,
    /// Dernier échec de lecture, effacé par la lecture suivante.
    error: Option<String>,
    images: HashMap<String, Arc<Image>>,
    composer: Entity<TextareaState>,
    editing: Option<EventId>,
    pending_delete: Option<EventId>,
    /// Texte à remettre dans le champ au prochain rendu, qui a la fenêtre.
    restore: Option<String>,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

impl EventEmitter<ThreadPanelEvent> for ThreadPanel {}

impl ThreadPanel {
    /// Fil `root` du salon `room` ; le champ de réponse prend le focus.
    pub fn new(room: RoomId, root: EventId, known_root: Option<EventVm>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer =
            cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 4).placeholder("Répondre dans le fil").submit_on_enter(true));
        cx.subscribe_in(&composer, window, |this, _, event: &InputEvent, window, cx| match event {
            InputEvent::PressEnter { shift: false, .. } => this.submit(window, cx),
            InputEvent::Change => cx.notify(),
            _ => {}
        })
        .detach();
        composer.update(cx, |state, cx| state.focus(window, cx));
        let mut timeline = TimelineState::default();
        timeline.select(room);
        Self {
            root,
            known_root,
            timeline,
            error: None,
            images: HashMap::new(),
            composer,
            editing: None,
            pending_delete: None,
            restore: None,
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    pub fn root(&self) -> &EventId {
        &self.root
    }

    pub fn apply(&mut self, update: TimelineUpdate, cx: &mut Context<Self>) {
        // Un fil court se charge en entier ; après un échec, c'est à l'utilisateur de relancer.
        let more = matches!(update, TimelineUpdate::Events { at_start: Some(false), .. });
        match &update {
            TimelineUpdate::Failed { message, .. } => self.error = Some(message.clone()),
            TimelineUpdate::Events { .. } => self.error = None,
            TimelineUpdate::SendFailed { text, .. } => self.restore = Some(text.clone()),
            TimelineUpdate::EditFailed { event_id, text, .. } => {
                self.editing = Some(event_id.clone());
                self.restore = Some(text.clone());
            }
            TimelineUpdate::Media { key, payload: MediaPayload::Ready(bytes), .. } => {
                if let Some(image) = decodable_image(bytes) {
                    self.images.insert(key.clone(), image);
                }
            }
            _ => {}
        }
        let was_empty = self.timeline.events().is_empty();
        let at_bottom = self.at_bottom();
        let applied = self.timeline.apply(update);
        if applied.ignored {
            return;
        }
        if at_bottom && (was_empty || applied.merge.appended > 0) {
            self.scroll.scroll_to_bottom();
        }
        if more && self.timeline.events().len() < FILL_MESSAGES {
            self.load_older(cx);
        }
        if self.timeline.needs_read_receipt(at_bottom) {
            cx.emit(ThreadPanelEvent::Command(ThreadCommand::MarkRead));
        }
        cx.notify();
    }

    fn at_bottom(&self) -> bool {
        self.scroll.offset().y <= -self.scroll.max_offset().y + px(4.0)
    }

    fn load_older(&mut self, cx: &mut Context<Self>) {
        if self.timeline.begin_older() {
            cx.emit(ThreadPanelEvent::Command(ThreadCommand::LoadOlder));
            cx.notify();
        }
    }

    /// Répondre a un sens tant que le fil est suivi ; sinon le texte serait perdu.
    fn can_submit(&self, cx: &App) -> bool {
        !matches!(self.timeline.status(), TimelineStatus::Failed(_)) && prepare_message(&self.composer.read(cx).value()).is_some()
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.timeline.retry();
        cx.emit(ThreadPanelEvent::Reload);
        cx.notify();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_submit(cx) {
            return;
        }
        let Some(body) = prepare_message(&self.composer.read(cx).value()) else {
            return;
        };
        let command = match self.editing.take() {
            Some(event_id) => ThreadCommand::Edit { event_id, body },
            None => ThreadCommand::Send(body),
        };
        self.timeline.clear_send_failure();
        self.set_draft("", window, cx);
        self.scroll.scroll_to_bottom();
        cx.emit(ThreadPanelEvent::Command(command));
    }

    /// Remplace le texte du champ, curseur à la fin.
    fn set_draft(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |state, cx| {
            state.set_value(text.to_owned(), window, cx);
            state.set_selected_range(text.len()..text.len(), cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Échap : abandonne la suppression ou la modification en cours, sinon ferme le fil.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_delete.take().is_some() {
            self.composer.update(cx, |state, cx| state.focus(window, cx));
        } else if self.editing.take().is_some() {
            self.set_draft("", window, cx);
        } else {
            cx.emit(ThreadPanelEvent::Closed);
        }
        cx.notify();
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(event_id) = self.pending_delete.take() {
            cx.emit(ThreadPanelEvent::Command(ThreadCommand::Delete(event_id)));
            self.composer.update(cx, |state, cx| state.focus(window, cx));
            cx.notify();
        }
    }

    fn message(&self, id: String, event: &EventVm, head: bool, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let avatar = event.sender_avatar.as_deref().and_then(|mxc| self.images.get(&avatar_key(mxc))).cloned();
        let face = match avatar {
            Some(image) => img(image).size(px(AVATAR_SIDE)).rounded(px(AVATAR_SIDE / 2.0)).object_fit(ObjectFit::Cover).into_any_element(),
            None => div()
                .size(px(AVATAR_SIDE))
                .rounded(px(AVATAR_SIDE / 2.0))
                .bg(p.avatar_fallbacks[avatar_slot(&event.sender_name, p.avatar_fallbacks.len())])
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(META_TEXT_SIZE))
                .text_color(p.background)
                .child(event.sender_initials.clone())
                .into_any_element(),
        };
        let status = status_suffix(event.state, event.edited, None);
        let body = match &event.media {
            Some(media) => media.with_caption(&event.body, &media.summary()),
            None => event.body.clone(),
        };
        let image = event.media.as_ref().filter(|media| media.kind == MediaKind::Image).and_then(|media| self.images.get(&media.key)).cloned();
        let actions = event.event_id.clone().filter(|_| event.can_edit_or_delete()).map(|event_id| {
            let (edit_id, body) = (event_id.clone(), event.body.clone());
            div()
                .flex()
                .gap_1()
                .opacity(0.0)
                .group_hover("thread-message", |style| style.opacity(1.0))
                .children(event.media.is_none().then(|| {
                    Button::new(SharedString::from(format!("{id}-edit"))).label("Modifier").xsmall().on_click(cx.listener(
                        move |this, _, window, cx| {
                            this.pending_delete = None;
                            this.editing = Some(edit_id.clone());
                            this.set_draft(&body, window, cx);
                        },
                    ))
                }))
                .child(Button::new(SharedString::from(format!("{id}-delete"))).label("Supprimer").xsmall().on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.pending_delete = Some(event_id.clone());
                        cx.notify();
                    },
                )))
        });
        let failed = matches!(event.state, EventState::Indechiffrable | EventState::EchecEnvoi);
        let deleted = event.state == EventState::Supprime;
        let label = format!("{} : {body}{}", event.sender_name, status.as_deref().map(|s| format!(" [{s}]")).unwrap_or_default());
        div()
            .id(SharedString::from(id))
            .group("thread-message")
            .flex_none()
            .flex()
            .gap_2()
            .px_3()
            .py_1()
            .hover(|style| style.bg(p.hover))
            .child(div().w(px(AVATAR_SIDE)).flex_none().children(head.then_some(face)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .when(event.state == EventState::Local || deleted, |this| this.opacity(0.6))
                    .children(head.then(|| {
                        div()
                            .flex()
                            .gap_2()
                            .items_baseline()
                            .child(div().min_w_0().truncate().text_size(px(BODY_TEXT_SIZE)).text_color(p.text).child(event.sender_name.clone()))
                            .child(
                                div().flex_none().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(event.time_label.clone()),
                            )
                    }))
                    .children(image.map(|image| img(image).size(px(IMAGE_SIDE)).rounded_md().object_fit(ObjectFit::Cover)))
                    .child(
                        div()
                            .text_size(px(BODY_TEXT_SIZE))
                            .text_color(if failed { p.error } else { p.text_secondary })
                            .when(deleted, |this| this.italic())
                            .child(body),
                    )
                    .children(status.map(|status| div().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(status)))
                    .children(actions),
            )
            .test_support()
            .aria_label(SharedString::from(label))
    }

    /// Ligne d'information ou d'erreur, avec ses boutons.
    fn notice(id: &'static str, text: String, color: Hsla, buttons: Vec<Button>) -> impl IntoElement {
        let label = SharedString::from(text.clone());
        div()
            .id(id)
            .flex_none()
            .px_3()
            .py_1()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().text_size(px(META_TEXT_SIZE)).text_color(color).child(text))
            .children(buttons)
            .test_support()
            .aria_label(label)
    }

    fn messages(&self, p: Palette, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let (loaded_root, replies) = split_thread(self.timeline.events(), &self.root);
        let mut children = Vec::new();
        if let Some(root) = loaded_root.or(self.known_root.as_ref()) {
            children.push(self.message("thread-root".to_owned(), root, true, p, cx).into_any_element());
        }
        let count = u32::try_from(replies.len()).unwrap_or(u32::MAX);
        let (text, color) = match self.timeline.status() {
            _ if self.error.is_some() => (format!("Lecture du fil impossible : {}", self.error.as_deref().unwrap_or_default()), p.error),
            // Son message est dans `error`.
            TimelineStatus::Failed(_) | TimelineStatus::Idle | TimelineStatus::Loading => ("Chargement du fil…".to_owned(), p.text_secondary),
            TimelineStatus::Ready if replies.is_empty() && self.timeline.at_start() => {
                ("Pas encore de réponse : la première créera le fil.".to_owned(), p.text_secondary)
            }
            // Tant que tout n'est pas chargé, le compte serait faux.
            TimelineStatus::Ready if self.timeline.at_start() => (replies_label(count), p.text_secondary),
            TimelineStatus::Ready if self.timeline.is_loading_older() => ("Chargement des réponses…".to_owned(), p.text_secondary),
            TimelineStatus::Ready => ("Il y a des réponses plus anciennes.".to_owned(), p.text_secondary),
        };
        let more = matches!(self.timeline.status(), TimelineStatus::Ready) && !self.timeline.at_start();
        let button = if self.error.is_some() {
            let retry = Button::new("thread-reload").label("Réessayer").xsmall();
            Some(retry.on_click(cx.listener(|this, _, _, cx| this.reload(cx))))
        } else {
            more.then(|| {
                Button::new("thread-older")
                    .label("Charger")
                    .xsmall()
                    .disabled(self.timeline.is_loading_older())
                    .on_click(cx.listener(|this, _, _, cx| this.load_older(cx)))
            })
        };
        children.push(Self::notice("thread-status", text, color, button.into_iter().collect()).into_any_element());
        for (index, reply) in replies.iter().enumerate() {
            let head = starts_group(index.checked_sub(1).map(|previous| replies[previous]), reply);
            children.push(self.message(format!("thread-event-{index}"), reply, head, p, cx).into_any_element());
        }
        children
    }

    /// Au-dessus du champ : confirmation, modification en cours ou échec.
    fn banner(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let cancel = |id: &'static str, cx: &mut Context<Self>| {
            Button::new(id).label("Annuler").xsmall().on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx)))
        };
        if self.pending_delete.is_some() {
            let confirm = Button::new("thread-delete-confirm")
                .primary()
                .label("Supprimer")
                .xsmall()
                .on_click(cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)));
            let buttons = vec![cancel("thread-delete-cancel", cx), confirm];
            return Some(Self::notice("thread-delete-bar", "Supprimer ce message ?".to_owned(), p.text, buttons).into_any_element());
        }
        if self.editing.is_some() {
            let buttons = vec![cancel("thread-edit-cancel", cx)];
            return Some(Self::notice("thread-edit-bar", "Modification du message".to_owned(), p.text_secondary, buttons).into_any_element());
        }
        let failure = self.timeline.send_failure()?;
        // Un envoi ou une modification refusés sont déjà revenus dans le champ : Entrée les renvoie.
        let retry = match &failure.action {
            FailedAction::Delete(event_id) => {
                let event_id = event_id.clone();
                Some(Button::new("thread-retry").label("Réessayer").xsmall().on_click(cx.listener(move |this, _, _, cx| {
                    this.timeline.clear_send_failure();
                    cx.emit(ThreadPanelEvent::Command(ThreadCommand::Delete(event_id.clone())));
                    cx.notify();
                })))
            }
            _ => None,
        };
        Some(Self::notice("thread-error", failure.message.clone(), p.error, retry.into_iter().collect()).into_any_element())
    }
}

impl Render for ThreadPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        if let Some(text) = self.restore.take() {
            // On ne piétine pas ce que l'utilisateur a déjà retapé entre-temps.
            if self.composer.read(cx).value().is_empty() {
                self.composer.update(cx, |state, cx| state.set_value(text, window, cx));
            }
        }
        let blank = !self.can_submit(cx);
        div()
            .id("thread-panel")
            .track_focus(&self.focus)
            .w(px(THREAD_PANEL_WIDTH))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(p.panel)
            .border_l_1()
            .border_color(p.border)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.dismiss(window, cx);
                }
            }))
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(p.border)
                    .child(div().flex_1().text_color(p.text).child("Fil"))
                    .child(
                        Button::new("thread-close")
                            .label("Fermer")
                            .small()
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ThreadPanelEvent::Closed))),
                    ),
            )
            .child(
                div()
                    .id("thread-messages")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .py_2()
                    .flex()
                    .flex_col()
                    .children(self.messages(p, cx))
                    .test_support(),
            )
            .children(self.banner(p, cx))
            .child(
                div().flex_none().p_3().border_t_1().border_color(p.border).child(
                    div()
                        .id("thread-composer")
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .rounded_lg()
                        .bg(p.field)
                        .child(
                            Textarea::new(&self.composer)
                                .appearance(false)
                                .accessibility_id("thread-input")
                                .aria_label("Réponse dans le fil"),
                        )
                        .child(
                            div().flex().justify_end().child(
                                Button::new("thread-send")
                                    .primary()
                                    .label(if self.editing.is_some() { "Enregistrer" } else { "Répondre" })
                                    .small()
                                    .disabled(blank)
                                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                            ),
                        )
                        .test_support(),
                ),
            )
            .test_support()
            .aria_label("Fil de discussion")
    }
}
