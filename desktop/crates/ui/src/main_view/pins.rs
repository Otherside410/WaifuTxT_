//! Messages épinglés dans la vue principale : bouton des messages, panneau, et retour au message dans la timeline.

use domain::{pins_label, PinnedContent, PinnedVm, PinsUpdate};

use super::*;

const PANEL_WIDTH: f32 = 320.0;
const PINNED_AVATAR: f32 = 28.0;
const PINNED_IMAGE: f32 = 96.0;
/// Pages plus anciennes chargées au plus pour retrouver un message : au-delà (environ 500 messages), l'attente n'aurait pas de fin
/// visible.
const JUMP_PAGES: u32 = 10;

#[derive(Default)]
pub(super) struct PinsPanel {
    open: bool,
    /// Dans l'ordre où elles ont été posées.
    pinned: Vec<EventId>,
    can_pin: bool,
    /// `None` : pas encore reçu.
    messages: Option<Vec<PinnedVm>>,
    /// Message que l'on cherche dans la timeline, et pages encore permises.
    jump: Option<(EventId, u32)>,
}

impl MainView {
    /// Le salon vient d'être (re)demandé, et ses épingles avec lui. Le panneau reste ouvert d'un salon à l'autre, comme sur le web.
    pub(super) fn restart_pins(&mut self, cx: &mut Context<Self>) {
        self.pins = PinsPanel { open: self.pins.open, ..PinsPanel::default() };
        if self.demo {
            if let Some(room) = self.timeline.room().cloned() {
                for update in demo::demo_pins(&room) {
                    self.apply_pins(update, cx);
                }
            }
        } else if self.pins.open {
            cx.emit(MainEvent::Pins(PinCommand::Open));
        }
    }

    fn toggle_pins(&mut self, cx: &mut Context<Self>) {
        self.pins.open = !self.pins.open;
        if !self.demo {
            self.pins.messages = None;
            cx.emit(MainEvent::Pins(if self.pins.open { PinCommand::Open } else { PinCommand::Close }));
        }
        cx.notify();
    }

    pub fn apply_pins(&mut self, update: PinsUpdate, cx: &mut Context<Self>) {
        if self.timeline.room() != Some(update.room()) {
            return;
        }
        match update {
            PinsUpdate::State { pinned, can_pin, .. } => {
                self.pins.pinned = pinned;
                self.pins.can_pin = can_pin;
            }
            PinsUpdate::Messages { messages, .. } => self.pins.messages = Some(messages),
            PinsUpdate::Media { key, payload: MediaPayload::Ready(bytes), .. } => {
                if let Some(image) = decodable_image(&bytes) {
                    self.images.insert(key, image);
                }
            }
            PinsUpdate::Media { .. } => return,
            PinsUpdate::Failed { message, .. } => self.notice = Some(message),
        }
        cx.notify();
    }

    /// Épingle ou désépingle ; l'affichage change quand le serveur a accepté.
    fn send_pin(&mut self, command: PinCommand, cx: &mut Context<Self>) {
        self.notice = None;
        if !self.demo {
            cx.emit(MainEvent::Pins(command));
        } else if let Some(pinned) = domain::edit_pins(&self.pins.pinned, &command) {
            self.pins.messages = Some(demo::demo_pinned_messages(&pinned));
            self.pins.pinned = pinned;
        }
        cx.notify();
    }

    /// Action d'épinglage d'un message de la timeline.
    pub(super) fn pin_command(&self, event: &EventVm) -> Option<PinCommand> {
        domain::pin_action(event, &self.pins.pinned, self.pins.can_pin)
    }

    pub(super) fn pin_button(index: usize, command: PinCommand, cx: &mut Context<Self>) -> Button {
        let label = if matches!(command, PinCommand::Unpin(_)) { "Désépingler" } else { "Épingler" };
        Button::new(SharedString::from(format!("pin-{index}")))
            .label(label)
            .xsmall()
            .on_click(cx.listener(move |this, _, _, cx| this.send_pin(command.clone(), cx)))
    }

    pub(super) fn pins_button(&self, cx: &mut Context<Self>) -> Button {
        let button = Button::new("pins-toggle").label(pins_label(self.pins.pinned.len())).small();
        let button = if self.pins.open { button.primary() } else { button };
        button.on_click(cx.listener(|this, _, _, cx| this.toggle_pins(cx)))
    }

    /// Amène au message `target`, en chargeant au besoin des pages plus anciennes.
    fn jump_to(&mut self, target: EventId, cx: &mut Context<Self>) {
        self.notice = None;
        self.pins.jump = Some((target, JUMP_PAGES));
        self.continue_jump(cx);
    }

    /// Suite de [`Self::jump_to`], à chaque changement de la timeline.
    pub(super) fn continue_jump(&mut self, cx: &mut Context<Self>) {
        let Some((target, pages)) = self.pins.jump.clone() else { return };
        let events = self.timeline.events();
        if let Some((index, event)) = events.iter().enumerate().find(|(_, event)| event.event_id.as_ref() == Some(&target)) {
            self.selected_event = Some(event.id.clone());
            self.list_pinned = false;
            self.scroll.scroll_to_item(index, ScrollStrategy::Center);
            self.pins.jump = None;
        } else if self.timeline.is_loading_older() {
            // La page demandée n'est pas encore là.
        } else if self.timeline.at_start() || pages == 0 || self.timeline.status() != &TimelineStatus::Ready {
            self.stop_jump("Message trop ancien, ou absent de la conversation : il n'a pas pu être affiché ici.");
        } else {
            self.pins.jump = Some((target, pages - 1));
            self.request_older(cx);
        }
        cx.notify();
    }

    /// Abandonne la recherche en cours, s'il y en a une, en disant pourquoi.
    pub(super) fn stop_jump(&mut self, reason: &str) {
        if self.pins.jump.take().is_some() {
            self.notice = Some(reason.to_owned());
        }
    }

    fn pinned_row(&self, index: usize, pinned: &PinnedVm, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let meta = |text: String| div().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(text);
        let (name, body, readable) = match &pinned.content {
            PinnedContent::Loading => (None, "Chargement…".to_owned(), false),
            PinnedContent::Missing => (None, "Message introuvable".to_owned(), false),
            PinnedContent::Unavailable => (None, "Message non chargé : serveur injoignable".to_owned(), false),
            PinnedContent::Message(event) => {
                let body = match &event.media {
                    Some(media) => media.with_caption(&event.body, &media.summary()),
                    None => event.body.clone(),
                };
                (Some(event.sender_name.clone()), body, event.state != EventState::Supprime)
            }
        };
        let event = match &pinned.content {
            PinnedContent::Message(event) => Some(event),
            _ => None,
        };
        let face = event.map(|event| {
            let round = px(PINNED_AVATAR / 2.0);
            match event.sender_avatar.as_deref().and_then(|mxc| self.images.get(&avatar_key(mxc))) {
                Some(image) => img(image.clone()).size(px(PINNED_AVATAR)).rounded(round).object_fit(ObjectFit::Cover).into_any_element(),
                None => div()
                    .size(px(PINNED_AVATAR))
                    .rounded(round)
                    .bg(p.avatar_fallbacks[avatar_slot(&event.sender_name, p.avatar_fallbacks.len())])
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(META_TEXT_SIZE))
                    .text_color(p.background)
                    .child(event.sender_initials.clone())
                    .into_any_element(),
            }
        });
        let image = event.and_then(|event| event.media.as_ref()).filter(|media| media.kind == MediaKind::Image);
        let image = image.and_then(|media| self.images.get(&media.key)).cloned();
        let label = match &name {
            Some(name) => format!("{name} : {body}"),
            None => body.clone(),
        };
        let (target, unpinned) = (pinned.event_id.clone(), pinned.event_id.clone());
        div()
            .id(SharedString::from(format!("pinned-{index}")))
            .flex_none()
            .w_full()
            .px_3()
            .py_2()
            .flex()
            .gap_2()
            .border_b_1()
            .border_color(p.border)
            .when(readable, |this| {
                this.cursor_pointer()
                    .hover(|style| style.bg(p.hover))
                    .on_click(cx.listener(move |this, _, _, cx| this.jump_to(target.clone(), cx)))
            })
            .child(div().w(px(PINNED_AVATAR)).flex_none().children(face))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!readable, |this| this.opacity(0.6))
                    .children(name.map(|name| {
                        div()
                            .flex()
                            .gap_2()
                            .items_baseline()
                            .child(div().min_w_0().truncate().text_size(px(BODY_TEXT_SIZE)).text_color(p.text).child(name))
                            .child(meta(pinned.date_label.clone()).flex_none())
                    }))
                    .children(image.map(|image| img(image).size(px(PINNED_IMAGE)).rounded_md().object_fit(ObjectFit::Cover)))
                    .child(div().text_size(px(BODY_TEXT_SIZE)).text_color(p.text_secondary).line_clamp(3).child(body)),
            )
            .children(self.pins.can_pin.then(|| {
                Button::new(SharedString::from(format!("unpin-{index}"))).label("Retirer").tooltip("Désépingler").xsmall().on_click(
                    cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.send_pin(PinCommand::Unpin(unpinned.clone()), cx);
                    }),
                )
            }))
            .test_support()
            .aria_label(SharedString::from(label))
    }

    pub(super) fn pins_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.pins.open || self.timeline.room().is_none() {
            return None;
        }
        let p = Palette::of(cx);
        let status = match &self.pins.messages {
            _ if self.pins.pinned.is_empty() => Some("Aucun message épinglé."),
            None => Some("Chargement des messages épinglés…"),
            Some(_) => None,
        };
        let messages = self.pins.messages.as_deref().unwrap_or_default();
        let rows: Vec<_> = messages.iter().enumerate().map(|(index, pinned)| self.pinned_row(index, pinned, p, cx)).collect();
        Some(
            div()
                .id("pins-panel")
                .w(px(PANEL_WIDTH))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .bg(p.panel)
                .border_l_1()
                .border_color(p.border)
                .child(div().flex_none().px_3().py_2().border_b_1().border_color(p.border).text_color(p.text).child("Messages épinglés"))
                .children(status.map(|text| {
                    div().id("pins-status").p_3().text_sm().text_color(p.text_secondary).child(text).test_support().aria_label(text)
                }))
                .child(div().id("pins-rows").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().children(rows))
                .test_support()
                .aria_label("Messages épinglés")
                .into_any_element(),
        )
    }
}
