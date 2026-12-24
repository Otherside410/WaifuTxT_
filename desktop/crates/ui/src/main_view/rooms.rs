//! Gestion des salons dans la vue principale : rail des espaces, liste de l'espace choisi, invitations et fenêtres de saisie.
//! Aucun appel réseau : une action émet [`MainEvent::Room`], son résultat revient par [`MainView::finish_room_command`].

use std::collections::BTreeMap;

use domain::{sections, space_badge, top_spaces, unread_rooms, RoomCommand, RoomOutcome, SectionTitle};

use super::*;
use crate::room_dialog::{comes_from_a_dialog, DialogKind, RoomDialog};

/// Rail des espaces : mêmes mesures que le client web (72 px, icônes de 48 px).
const RAIL_WIDTH: f32 = 72.0;
const RAIL_ICON: f32 = 48.0;
/// Personnes proposées dans « Nouveau message ».
const MAX_CONTACTS: usize = 8;
const DEMO_REFUSAL: &str = "Mode démonstration : aucune connexion.";

impl MainView {
    /// Démonstration de la gestion des salons : un espace choisi avec un sous-espace, des non-lus et une invitation.
    pub fn demo_rooms(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut view = Self::demo_timeline(window, cx);
        view.set_rooms(RoomsState::Ready(demo::demo_organized_rooms()), cx);
        view.selected_space = Some(RoomId::from(demo::SPACE_ID));
        view
    }

    pub fn selected_space(&self) -> Option<&RoomId> {
        self.selected_space.as_ref()
    }

    fn known_rooms(&self) -> &[RoomVm] {
        match &self.rooms {
            RoomsState::Ready(rooms) => rooms,
            _ => &[],
        }
    }

    fn room(&self, id: &RoomId) -> Option<&RoomVm> {
        self.known_rooms().iter().find(|room| &room.id == id)
    }

    /// Ajuste une liste de salons qui vient d'arriver : les salons que l'on vient de marquer lus gardent 0 tant que le compteur
    /// publié est celui d'avant (il est calculé sur des données antérieures à l'accusé de lecture), et un espace qui a disparu
    /// n'est plus choisi.
    pub(super) fn reconcile_rooms(&mut self, rooms: &mut RoomsState) {
        let RoomsState::Ready(list) = rooms else {
            return;
        };
        self.marked_read.retain(|id, before| match list.iter_mut().find(|room| &room.id == id) {
            Some(room) if room.unread == *before => {
                room.unread = 0;
                true
            }
            _ => false,
        });
        let still_there = |space: &RoomId| list.iter().any(|room| &room.id == space && room.invite.is_none());
        if self.selected_space.as_ref().is_some_and(|space| !still_there(space)) {
            self.selected_space = None;
        }
    }

    fn choose_space(&mut self, space: Option<RoomId>, cx: &mut Context<Self>) {
        self.selected_space = space;
        cx.notify();
    }

    fn send_room_command(&mut self, command: RoomCommand, cx: &mut Context<Self>) {
        if self.demo {
            self.fail_room_command(&command, DEMO_REFUSAL.to_owned(), cx);
        } else {
            cx.emit(MainEvent::Room(command));
        }
    }

    /// Échec : dans la fenêtre si la commande en vient (la saisie est gardée), sinon au-dessus du champ de message.
    fn fail_room_command(&mut self, command: &RoomCommand, message: String, cx: &mut Context<Self>) {
        match command {
            RoomCommand::AcceptInvite(room) | RoomCommand::DeclineInvite(room) => {
                self.pending_invites.remove(room);
            }
            // Le prochain instantané remontre les vrais compteurs.
            RoomCommand::MarkRead(rooms) => self.marked_read.retain(|id, _| !rooms.contains(id)),
            _ => {}
        }
        match &mut self.dialog {
            Some(dialog) if comes_from_a_dialog(command) => {
                dialog.state.fail(message);
                self.dialog_input.update(cx, |state, cx| state.set_disabled(false, cx));
            }
            _ => self.notice = Some(message),
        }
        cx.notify();
    }

    /// Résultat d'une commande émise par [`MainEvent::Room`].
    pub fn finish_room_command(&mut self, command: &RoomCommand, result: Result<RoomOutcome, String>, cx: &mut Context<Self>) {
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(message) => return self.fail_room_command(command, message, cx),
        };
        if comes_from_a_dialog(command) {
            self.dialog = None;
        }
        if let RoomCommand::AcceptInvite(room) | RoomCommand::DeclineInvite(room) = command {
            self.pending_invites.remove(room);
        }
        if outcome.warning.is_some() {
            self.notice = outcome.warning;
        }
        self.set_rooms(RoomsState::Ready(outcome.rooms), cx);
        if let Some(open) = outcome.open {
            let is_space = matches!(command, RoomCommand::CreateSpace { .. })
                || self.room(&open).is_some_and(|room| room.kind == RoomKind::Space);
            if is_space {
                self.selected_space = Some(open);
            } else {
                if matches!(command, RoomCommand::OpenDirect(_)) {
                    // Les messages directs se trouvent à l'accueil.
                    self.selected_space = None;
                }
                self.select(open, cx);
            }
        }
        cx.notify();
    }

    fn open_dialog(&mut self, kind: DialogKind, window: &mut Window, cx: &mut Context<Self>) {
        let typed = if let DialogKind::Rename { name, .. } = &kind { name.clone() } else { String::new() };
        let dialog = RoomDialog::new(kind);
        let (placeholder, has_input) = (dialog.placeholder(), dialog.has_input());
        self.dialog = Some(dialog);
        self.dialog_input.update(cx, |state, cx| {
            state.set_disabled(false, cx);
            state.set_placeholder(placeholder, window, cx);
            state.set_value(typed, window, cx);
            if has_input {
                state.focus(window, cx);
            }
        });
        if !has_input {
            window.focus(&self.dialog_focus, cx);
        }
        cx.notify();
    }

    /// Fermeture demandée par l'utilisateur : refusée pendant l'exécution de la commande.
    fn close_dialog(&mut self, cx: &mut Context<Self>) {
        if self.dialog.as_ref().is_some_and(|dialog| !dialog.state.is_busy()) {
            self.dialog = None;
            cx.notify();
        }
    }

    pub(super) fn submit_dialog(&mut self, cx: &mut Context<Self>) {
        let typed = self.dialog_input.read(cx).value();
        let own = self.user_label.clone();
        let Some(dialog) = self.dialog.as_mut().filter(|dialog| !dialog.state.is_busy()) else {
            return;
        };
        match dialog.command(&typed, &own) {
            Ok(command) => {
                dialog.state.start();
                self.dialog_input.update(cx, |state, cx| state.set_disabled(true, cx));
                self.send_room_command(command, cx);
            }
            Err(message) => dialog.state.fail(message),
        }
        cx.notify();
    }

    fn answer_invite(&mut self, room: RoomId, accept: bool, cx: &mut Context<Self>) {
        if self.pending_invites.insert(room.clone()) {
            let command = if accept { RoomCommand::AcceptInvite(room) } else { RoomCommand::DeclineInvite(room) };
            self.send_room_command(command, cx);
            cx.notify();
        }
    }

    /// Marque lus tous les salons non lus de l'espace choisi (ou de l'accueil) ; les pastilles tombent tout de suite.
    fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        let unread = unread_rooms(self.known_rooms(), self.selected_space.as_ref());
        if unread.is_empty() {
            return;
        }
        if let RoomsState::Ready(rooms) = &mut self.rooms {
            for room in rooms.iter_mut().filter(|room| unread.contains(&room.id)) {
                self.marked_read.insert(room.id.clone(), std::mem::take(&mut room.unread));
            }
        }
        self.send_room_command(RoomCommand::MarkRead(unread), cx);
        cx.notify();
    }

    /// Une icône du rail : accueil, espace ou « + ».
    fn rail_icon(id: SharedString, glyph: String, name: String, selected: bool, badge: Badge, p: Palette) -> Stateful<Div> {
        let count = if badge.unread > 99 { "99+".to_owned() } else { badge.unread.to_string() };
        let (mark, detail) = match badge {
            Badge { unread: 0, invites: 0 } => (None, String::new()),
            Badge { unread: 0, invites } => (Some("!".to_owned()), format!(", {invites} invitation(s)")),
            Badge { invites: 0, .. } => (Some(count.clone()), format!(", {count} non lus")),
            Badge { invites, .. } => (Some(count.clone()), format!(", {count} non lus, {invites} invitation(s)")),
        };
        let label = SharedString::from(format!("{name}{detail}{}", if selected { " [sélectionné]" } else { "" }));
        let tooltip = SharedString::from(name);
        div()
            .id(id)
            .relative()
            .flex_none()
            .size(px(RAIL_ICON))
            .rounded(px(if selected { 12.0 } else { RAIL_ICON / 2.0 }))
            .bg(if selected { p.accent } else { p.panel })
            .hover(|style| style.bg(if selected { p.accent } else { p.hover }))
            .flex()
            .items_center()
            .justify_center()
            .text_color(p.text)
            .cursor_pointer()
            .child(glyph)
            .children(mark.map(|mark| {
                div()
                    .absolute()
                    .top(px(-4.0))
                    .right(px(-4.0))
                    .min_w(px(18.0))
                    .h(px(18.0))
                    .px_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(p.error)
                    .text_size(px(META_TEXT_SIZE))
                    .child(mark)
            }))
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .aria_label(label)
    }

    /// Rail vertical : accueil (messages directs et salons sans espace), espaces, création d'un espace.
    pub(super) fn space_rail(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let rooms = self.known_rooms();
        let home = Self::rail_icon(
            "rail-home".into(),
            "MP".to_owned(),
            "Messages directs".to_owned(),
            self.selected_space.is_none(),
            space_badge(rooms, None),
            p,
        )
        .on_click(cx.listener(|this, _, _, cx| this.choose_space(None, cx)))
        .test_support();
        let spaces: Vec<_> = top_spaces(rooms)
            .into_iter()
            .map(|index| {
                let space = &rooms[index];
                let id = space.id.clone();
                Self::rail_icon(
                    SharedString::from(format!("space-{index}")),
                    space.avatar_initials.clone(),
                    space.name.clone(),
                    self.selected_space.as_ref() == Some(&space.id),
                    space_badge(rooms, Some(&space.id)),
                    p,
                )
                .on_click(cx.listener(move |this, _, _, cx| this.choose_space(Some(id.clone()), cx)))
                .test_support()
            })
            .collect();
        let create = Self::rail_icon("space-create".into(), "+".to_owned(), "Créer un espace".to_owned(), false, Badge::default(), p)
            .on_click(cx.listener(|this, _, window, cx| this.open_dialog(DialogKind::CreateSpace, window, cx)))
            .test_support();
        div()
            .id("space-rail")
            .flex_none()
            .w(px(RAIL_WIDTH))
            .h_full()
            .py_3()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .overflow_y_scroll()
            .bg(p.background)
            .border_r_1()
            .border_color(p.border)
            .child(home)
            .child(div().flex_none().w(px(32.0)).h(px(2.0)).bg(p.border))
            .children(spaces)
            .child(create)
            .test_support()
            .aria_label("Espaces")
    }

    /// En-tête de la liste : nom de l'espace choisi et ce que l'on peut y faire, selon mes droits.
    pub(super) fn space_heading(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !matches!(self.rooms, RoomsState::Ready(_)) {
            return None;
        }
        let p = Palette::of(cx);
        let space = self.selected_space.as_ref().and_then(|id| self.room(id));
        let button = |id: &'static str, label: &'static str| Button::new(id).label(label).xsmall();
        let mut actions = Vec::new();
        match space {
            None => actions.push(
                button("direct-new", "Nouveau message")
                    .on_click(cx.listener(|this, _, window, cx| this.open_dialog(DialogKind::Direct, window, cx))),
            ),
            Some(space) => {
                let (id, name) = (space.id.clone(), space.name.clone());
                if space.can_add_rooms {
                    let kind = DialogKind::CreateRoom { space: id.clone(), space_name: name.clone() };
                    actions.push(
                        button("room-create", "Nouveau salon")
                            .on_click(cx.listener(move |this, _, window, cx| this.open_dialog(kind.clone(), window, cx))),
                    );
                }
                actions.extend(self.manage_buttons(("space-rename", "space-leave"), space, cx));
            }
        }
        if !unread_rooms(self.known_rooms(), self.selected_space.as_ref()).is_empty() {
            actions.push(button("mark-all-read", "Tout marquer lu").on_click(cx.listener(|this, _, _, cx| this.mark_all_read(cx))));
        }
        let title = space.map_or("Messages", |space| space.name.as_str()).to_owned();
        Some(
            div()
                .id("space-heading")
                .flex_none()
                .px_3()
                .py_2()
                .flex()
                .flex_col()
                .gap_2()
                .border_b_1()
                .border_color(p.border)
                .child(div().overflow_hidden().whitespace_nowrap().text_ellipsis().text_color(p.text).child(title.clone()))
                .child(div().flex().flex_wrap().gap_1().children(actions))
                .test_support()
                .aria_label(SharedString::from(title))
                .into_any_element(),
        )
    }

    /// Boutons « Renommer » (si j'en ai le droit) et « Quitter » d'un salon ou d'un espace ; `ids` : leurs identifiants.
    fn manage_buttons(&self, ids: (&'static str, &'static str), room: &RoomVm, cx: &mut Context<Self>) -> Vec<Button> {
        let rename = DialogKind::Rename { room: room.id.clone(), name: room.name.clone() };
        let leave = DialogKind::Leave { room: room.id.clone(), name: room.name.clone() };
        [(ids.0, "Renommer", rename, room.can_rename), (ids.1, "Quitter", leave, true)]
            .into_iter()
            .filter(|(.., allowed)| *allowed)
            .map(|(id, label, kind, _)| {
                Button::new(id)
                    .label(label)
                    .xsmall()
                    .on_click(cx.listener(move |this, _, window, cx| this.open_dialog(kind.clone(), window, cx)))
            })
            .collect()
    }

    /// Actions de l'en-tête du salon ouvert.
    pub(super) fn open_room_buttons(&self, room: &RoomId, cx: &mut Context<Self>) -> Vec<Button> {
        self.room(room).map(|room| self.manage_buttons(("room-rename", "room-leave"), room, cx)).unwrap_or_default()
    }

    /// Salons de l'espace choisi (ou de l'accueil), par section.
    pub(super) fn room_sections(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = Palette::of(cx);
        let rooms = self.known_rooms();
        let filter = self.room_filter_text(cx);
        let mut sections = sections(rooms, self.selected_space.as_ref());
        if !filter.is_empty() {
            sections.retain_mut(|section| {
                section.rooms.retain(|&index| super::matches_filter(&rooms[index], &filter));
                !section.rooms.is_empty()
            });
            if sections.is_empty() {
                return div()
                    .id("rooms-no-match")
                    .p_3()
                    .text_sm()
                    .text_color(p.text_secondary)
                    .child("Aucun salon ne correspond.")
                    .test_support()
                    .into_any_element();
            }
        }
        if sections.is_empty() {
            let text = if self.selected_space.is_some() { "Aucun salon dans cet espace." } else { "Aucun salon pour l'instant." };
            return div().p_3().text_sm().text_color(p.text_secondary).child(text).into_any_element();
        }
        let mut column = div().flex().flex_col().gap_1().p_2();
        for section in sections {
            let invitations = section.title == SectionTitle::Invitations;
            column = column.child(Self::section_title(
                match section.title {
                    SectionTitle::Invitations => "INVITATIONS".to_owned(),
                    SectionTitle::Rooms => "SALONS".to_owned(),
                    SectionTitle::Directs => "MESSAGES DIRECTS".to_owned(),
                    SectionTitle::Space(name) => name.to_uppercase(),
                },
                p,
            ));
            for index in section.rooms {
                column = if invitations {
                    column.child(self.invite_row(index, &rooms[index], cx))
                } else {
                    column.child(self.room_row(index, &rooms[index], cx))
                };
            }
        }
        column.into_any_element()
    }

    fn invite_row(&self, index: usize, room: &RoomVm, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let pending = self.pending_invites.contains(&room.id);
        let what = match room.kind {
            RoomKind::Space => "Espace",
            RoomKind::Room => "Salon",
            RoomKind::Dm => "Message direct",
        };
        let detail = match room.invite.as_ref().and_then(|invite| invite.inviter.as_deref()) {
            Some(inviter) => format!("{what} · invité par {inviter}"),
            None => what.to_owned(),
        };
        let answer = |id: String, label: &'static str, accept: bool, cx: &mut Context<Self>| {
            let room = room.id.clone();
            Button::new(SharedString::from(id))
                .label(label)
                .xsmall()
                .disabled(pending)
                .on_click(cx.listener(move |this, _, _, cx| this.answer_invite(room.clone(), accept, cx)))
        };
        let line = |text: String| div().overflow_hidden().whitespace_nowrap().text_ellipsis().child(text);
        div()
            .id(SharedString::from(format!("invite-{index}")))
            .px_2()
            .py_1()
            .flex()
            .flex_col()
            .gap_1()
            .child(line(room.name.clone()).text_sm().text_color(p.text))
            .child(line(detail.clone()).text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary))
            .child(
                div()
                    .flex()
                    .gap_1()
                    .child(answer(format!("invite-accept-{index}"), "Accepter", true, cx).primary())
                    .child(answer(format!("invite-decline-{index}"), "Refuser", false, cx)),
            )
            .test_support()
            .aria_label(SharedString::from(format!("{} ({detail})", room.name)))
    }

    /// Personnes à qui écrire : les auteurs des messages chargés du salon ouvert (identifiant, nom), triés par nom.
    fn contacts(&self) -> Vec<(String, String)> {
        let authors: BTreeMap<_, _> = self
            .timeline
            .events()
            .iter()
            .filter(|event| !event.is_own && !event.sender_id.is_empty())
            .map(|event| ((event.sender_name.to_lowercase(), event.sender_id.clone()), event.sender_name.clone()))
            .collect();
        authors.into_iter().map(|((_, id), name)| (id, name)).take(MAX_CONTACTS).collect()
    }

    pub(super) fn room_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = Palette::of(cx);
        let dialog = self.dialog.as_ref()?;
        let busy = dialog.state.is_busy();
        let error = if let ModalState::Open { error, .. } = &dialog.state { error.clone() } else { None };
        let visibility = dialog.has_visibility().then(|| {
            let choice = |id: &'static str, label: &'static str, public: bool, cx: &mut Context<Self>| {
                let button = Button::new(id).label(label).small().disabled(busy).on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(dialog) = &mut this.dialog {
                        dialog.public = public;
                        cx.notify();
                    }
                }));
                if dialog.public == public { button.primary() } else { button }
            };
            div()
                .id("room-dialog-visibility")
                .flex()
                .items_center()
                .gap_2()
                .child(choice("room-dialog-private", "Privé", false, cx))
                .child(choice("room-dialog-public", "Public", true, cx))
                .child(div().flex_1().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(if dialog.public {
                    "Ouvert à tous, visible dans l'annuaire du serveur."
                } else {
                    "Sur invitation."
                }))
                .test_support()
                .aria_label(if dialog.public { "Public" } else { "Privé" })
        });
        let contacts: Vec<_> = if dialog.kind == DialogKind::Direct { self.contacts() } else { Vec::new() }
            .into_iter()
            .enumerate()
            .map(|(n, (id, name))| {
                Button::new(SharedString::from(format!("contact-{n}"))).label(name).xsmall().disabled(busy).on_click(cx.listener(
                    move |this, _, window, cx| {
                        this.dialog_input.update(cx, |state, cx| state.set_value(id.clone(), window, cx));
                        this.submit_dialog(cx);
                    },
                ))
            })
            .collect();
        let suggestions = (!contacts.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child("Dans le salon ouvert"))
                .child(div().flex().flex_wrap().gap_1().children(contacts))
        });
        Some(
            div()
                .id("room-dialog")
                .track_focus(&self.dialog_focus)
                .absolute()
                .size_full()
                .occlude()
                .bg(p.scrim)
                .flex()
                .items_center()
                .justify_center()
                // Échap : action quand le champ a le focus, simple touche sinon.
                .capture_action(cx.listener(|this, _: &Escape, _, cx| this.close_dialog(cx)))
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.close_dialog(cx);
                    }
                }))
                .child(
                    div()
                        .w(px(420.0))
                        .flex()
                        .flex_col()
                        .gap_3()
                        .p_4()
                        .rounded_lg()
                        .bg(p.panel)
                        .border_1()
                        .border_color(p.border)
                        .child(div().text_lg().text_color(p.text).child(dialog.title()))
                        .child(div().text_sm().text_color(p.text_secondary).child(dialog.message()))
                        .children(dialog.has_input().then(|| Input::new(&self.dialog_input).id("room-dialog-input").bg(p.field)))
                        .children(suggestions)
                        .children(visibility)
                        .children(error.map(|message| {
                            let label = SharedString::from(message.clone());
                            div().id("room-dialog-error").text_sm().text_color(p.error).child(message).test_support().aria_label(label)
                        }))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("room-dialog-cancel")
                                        .label("Annuler")
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.close_dialog(cx))),
                                )
                                .child(
                                    Button::new("room-dialog-confirm")
                                        .primary()
                                        .label(dialog.confirm_label())
                                        .loading(busy)
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, _, cx| this.submit_dialog(cx))),
                                ),
                        ),
                )
                .test_support()
                .aria_label(SharedString::from(format!("{} : {}", dialog.title(), dialog.message())))
                .into_any_element(),
        )
    }
}
