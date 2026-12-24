//! Panneau des membres du salon affiché, et carte de profil ouverte au clic sur l'un d'eux.

use domain::{
    initials, member_rows, mention_text, MemberCardVm, MemberRow, MembersStatus, MembersUpdate, RoomMemberVm, UserId,
};

use super::*;

const PANEL_WIDTH: f32 = 240.0;
/// Hauteur constante d'une ligne, titre de section compris : la liste est virtualisée.
const MEMBER_ROW_HEIGHT: f32 = 40.0;
const CARD_WIDTH: f32 = 320.0;
const CARD_AVATAR: f32 = 64.0;
const CARD_BANNER_HEIGHT: f32 = 80.0;
/// En dessous, le panneau n'est pas ouvert d'office, comme sur le web.
const AUTO_OPEN_WIDTH: f32 = 1024.0;

/// Carte de profil ouverte.
struct MemberCard {
    member: RoomMemberVm,
    /// Coin supérieur droit de la carte.
    anchor: Point<Pixels>,
    /// `None` : pas encore reçu.
    details: Option<MemberCardVm>,
    banner: Option<Arc<Image>>,
    /// Message direct demandé, en attente de réponse.
    opening: bool,
    error: Option<String>,
}

pub(super) struct MembersPanel {
    open: bool,
    /// Salon dont les membres sont suivis.
    room: Option<RoomId>,
    members: Vec<RoomMemberVm>,
    status: MembersStatus,
    rows: Vec<MemberRow>,
    /// Liste ou présence modifiée : `rows` est à refaire au prochain rendu.
    stale: bool,
    /// Photos déjà demandées.
    asked: std::collections::HashSet<String>,
    card: Option<MemberCard>,
    focus: FocusHandle,
    _shortcut: Subscription,
}

impl MembersPanel {
    pub(super) fn new(window: &mut Window, cx: &mut Context<MainView>) -> Self {
        let (this, this_window) = (cx.weak_entity(), window.window_handle());
        // Reçu avant les champs de saisie, quel que soit le focus.
        let shortcut = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == this_window && is_toggle(&event.keystroke) {
                cx.stop_propagation();
                this.update(cx, |this, cx| {
                    if !this.modal.is_open() {
                        this.toggle_members(cx);
                    }
                })
                .ok();
            }
        });
        Self {
            open: window.viewport_size().width >= px(AUTO_OPEN_WIDTH),
            room: None,
            members: Vec::new(),
            status: MembersStatus::Loading,
            rows: Vec::new(),
            stale: false,
            asked: std::collections::HashSet::new(),
            card: None,
            focus: cx.focus_handle(),
            _shortcut: shortcut,
        }
    }

    /// Une présence a changé.
    pub(super) fn presence_changed(&mut self) {
        self.stale = true;
    }
}

/// Ctrl+Maj+M (Cmd+Maj+M sur macOS), comme sur le web.
fn is_toggle(key: &Keystroke) -> bool {
    let m = key.modifiers;
    let command = if cfg!(target_os = "macos") { m.platform && !m.control } else { m.control && !m.platform };
    key.key.eq_ignore_ascii_case("m") && command && m.shift && !m.alt
}

impl MainView {
    pub fn toggle_members(&mut self, cx: &mut Context<Self>) {
        self.members.open = !self.members.open;
        self.watch_members(cx);
        cx.notify();
    }

    /// Suit les membres du salon affiché si le panneau est ouvert, et cesse de suivre ceux du précédent.
    pub(super) fn watch_members(&mut self, cx: &mut Context<Self>) {
        let room = self.timeline.room().filter(|_| self.members.open).cloned();
        if self.members.room == room {
            return;
        }
        self.members.room = room.clone();
        self.members.members.clear();
        self.members.rows.clear();
        self.members.status = MembersStatus::Loading;
        self.members.asked.clear();
        self.members.card = None;
        if self.demo {
            if let Some(room) = room {
                self.apply_members(demo::demo_member_panel(&room), cx);
            }
        } else {
            cx.emit(MainEvent::WatchMembers(room));
        }
    }

    pub fn apply_members(&mut self, update: MembersUpdate, cx: &mut Context<Self>) {
        match update {
            MembersUpdate::List { room, members, presences, status } if self.members.room.as_ref() == Some(&room) => {
                for (user, presence) in presences {
                    if self.timeline.presence_of(user.as_str()) == Presence::Unknown {
                        self.timeline.set_presence(user.as_str(), presence);
                    }
                }
                self.members.members = members;
                self.members.status = status;
                self.members.stale = true;
            }
            MembersUpdate::Avatar { room, key, payload: MediaPayload::Ready(bytes) } if self.members.room.as_ref() == Some(&room) => {
                let Some(image) = decodable_image(&bytes) else { return };
                self.images.insert(key, image);
            }
            // Salon quitté entre-temps, ou photo indisponible : les initiales restent.
            _ => return,
        }
        cx.notify();
    }

    fn open_card(&mut self, index: usize, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(member) = self.members.members.get(index).cloned() else { return };
        let user = member.user_id.clone();
        let anchor = point(window.viewport_size().width - px(PANEL_WIDTH + 8.0), position.y);
        self.members.card = Some(MemberCard { member, anchor, details: None, banner: None, opening: false, error: None });
        window.focus(&self.members.focus, cx);
        if self.demo {
            self.apply_member_card(&user, demo::demo_member_card(), cx);
        } else {
            cx.emit(MainEvent::LoadMemberCard(user));
        }
        cx.notify();
    }

    fn close_card(&mut self, cx: &mut Context<Self>) {
        if self.members.card.take().is_some() {
            cx.notify();
        }
    }

    /// Suite de [`MainEvent::LoadMemberCard`] ; sans effet si une autre carte est ouverte.
    pub fn apply_member_card(&mut self, user: &UserId, details: MemberCardVm, cx: &mut Context<Self>) {
        if let Some(card) = self.members.card.as_mut().filter(|card| card.member.user_id == *user) {
            card.banner = details.banner.as_ref().and_then(decodable_image);
            card.details = Some(details);
            cx.notify();
        }
    }

    fn request_direct(&mut self, cx: &mut Context<Self>) {
        let Some(card) = self.members.card.as_mut().filter(|card| !card.opening) else { return };
        card.opening = true;
        card.error = None;
        let user = card.member.user_id.clone();
        if self.demo {
            let answer = demo::demo_direct(&user);
            self.finish_direct(&user, answer, cx);
        } else {
            cx.emit(MainEvent::OpenDirect(user));
        }
        cx.notify();
    }

    /// Suite de [`MainEvent::OpenDirect`]. Si la carte a été fermée entre-temps, l'utilisateur est passé à autre chose : on ne change
    /// pas de salon sous ses yeux.
    pub fn finish_direct(&mut self, user: &UserId, result: Result<RoomId, String>, cx: &mut Context<Self>) {
        let Some(card) = self.members.card.as_mut().filter(|card| card.member.user_id == *user && card.opening) else { return };
        card.opening = false;
        match result {
            Ok(room) => {
                self.members.card = None;
                self.select(room, cx);
            }
            Err(message) => card.error = Some(message),
        }
        cx.notify();
    }

    /// Insère l'identifiant au curseur du champ de message, sans toucher au texte sélectionné ni au reste du brouillon.
    fn mention_member(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(card) = self.members.card.take() else { return };
        self.composer.update(cx, |state, cx| {
            let text = state.value();
            let mention = mention_text(text.get(..state.cursor()).unwrap_or_default(), &card.member.user_id);
            state.insert(mention, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    pub(super) fn members_button(&self, cx: &mut Context<Self>) -> Button {
        let button = Button::new("members-toggle").label("Membres").small();
        let button = if self.members.open { button.primary() } else { button };
        button.on_click(cx.listener(|this, _, _, cx| this.toggle_members(cx)))
    }

    /// Photo ronde ou initiales colorées, avec la pastille de présence.
    fn member_avatar(&self, member: &RoomMemberVm, side: f32, p: Palette) -> Div {
        let round = px(side / 2.0);
        let image = member.avatar.as_deref().and_then(|mxc| self.images.get(&avatar_key(mxc))).cloned();
        let face = match image {
            Some(image) => img(image).size(px(side)).rounded(round).object_fit(ObjectFit::Cover).into_any_element(),
            None => div()
                .size(px(side))
                .rounded(round)
                .bg(p.avatar_fallbacks[avatar_slot(&member.name, p.avatar_fallbacks.len())])
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(side / 3.0))
                .text_color(p.background)
                .child(initials(&member.name))
                .into_any_element(),
        };
        let dot = presence_color(self.timeline.presence_of(member.user_id.as_str()), &p).map(|color| {
            let ring = PRESENCE_DOT + 2.0;
            div()
                .absolute()
                .right(px(-1.0))
                .bottom(px(-1.0))
                .size(px(ring))
                .rounded(px(ring / 2.0))
                .bg(p.panel)
                .flex()
                .items_center()
                .justify_center()
                .child(div().size(px(PRESENCE_DOT)).rounded(px(PRESENCE_DOT / 2.0)).bg(color))
        });
        div().relative().size(px(side)).flex_none().child(face).children(dot)
    }

    fn member_row(&self, row: usize, index: usize, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let member = &self.members.members[index];
        let presence = self.timeline.presence_of(member.user_id.as_str());
        let reachable = matches!(presence, Presence::Online | Presence::Unavailable);
        let label = match presence.label() {
            Some(presence) => format!("{} ({presence})", member.name),
            None => member.name.clone(),
        };
        div()
            .id(SharedString::from(format!("member-{row}")))
            .w_full()
            .h(px(MEMBER_ROW_HEIGHT))
            .px_2()
            .flex()
            .items_center()
            .gap_2()
            .rounded_md()
            .cursor_pointer()
            .hover(|style| style.bg(p.hover))
            .when(!reachable, |this| this.opacity(0.5))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| this.open_card(index, event.position(), window, cx)))
            .child(self.member_avatar(member, AVATAR_SIZE, p))
            .child(div().flex_1().min_w_0().truncate().text_sm().text_color(p.text).child(member.name.clone()))
            .test_support()
            .aria_label(SharedString::from(label))
            .into_any_element()
    }

    /// Demande les photos des membres visibles qui n'ont pas encore été demandées.
    fn ask_avatars(&mut self, range: &std::ops::Range<usize>, cx: &mut Context<Self>) {
        let mut missing = Vec::new();
        for row in &self.members.rows[range.clone()] {
            let MemberRow::Member(index) = row else { continue };
            let Some(mxc) = &self.members.members[*index].avatar else { continue };
            if !self.images.contains_key(&avatar_key(mxc)) && self.members.asked.insert(mxc.clone()) {
                missing.push(mxc.clone());
            }
        }
        if !missing.is_empty() && !self.demo {
            cx.emit(MainEvent::LoadMemberAvatars(missing));
        }
    }

    pub(super) fn members_panel(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.members.open || self.members.room.is_none() || self.members.room.as_ref() != self.timeline.room() {
            return None;
        }
        let p = Palette::of(cx);
        if std::mem::take(&mut self.members.stale) {
            self.members.rows = member_rows(&self.members.members, |user| self.timeline.presence_of(user.as_str()));
        }
        let title = format!("Membres — {}", self.members.members.len());
        let notice = match &self.members.status {
            MembersStatus::Complete => None,
            MembersStatus::Loading => Some(("Chargement de la liste complète…".to_owned(), p.text_secondary)),
            MembersStatus::Partial(message) => Some((format!("Liste peut-être incomplète. {message}"), p.error)),
        };
        let list = uniform_list(
            "members",
            self.members.rows.len(),
            cx.processor(move |this, range: std::ops::Range<usize>, _, cx| {
                let end = range.end.min(this.members.rows.len());
                let range = range.start.min(end)..end;
                this.ask_avatars(&range, cx);
                range
                    .map(|row| match &this.members.rows[row] {
                        MemberRow::Member(index) => this.member_row(row, *index, p, cx),
                        MemberRow::Section(title) => div()
                            .id(SharedString::from(format!("member-{row}")))
                            .h(px(MEMBER_ROW_HEIGHT))
                            .px_2()
                            .pb_1()
                            .flex()
                            .items_end()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .child(title.clone())
                            .test_support()
                            .aria_label(SharedString::from(title.clone()))
                            .into_any_element(),
                    })
                    .collect::<Vec<_>>()
            }),
        );
        Some(
            div()
                .id("members-panel")
                .w(px(PANEL_WIDTH))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .bg(p.panel)
                .border_l_1()
                .border_color(p.border)
                .child(div().px_3().py_2().border_b_1().border_color(p.border).text_sm().text_color(p.text).child(title.clone()))
                .children(notice.map(|(text, color)| {
                    let label = SharedString::from(text.clone());
                    div().id("members-status").px_3().py_1().text_xs().text_color(color).child(text).test_support().aria_label(label)
                }))
                .child(div().flex_1().min_h_0().p_2().child(list.size_full()))
                .test_support()
                .aria_label(SharedString::from(title))
                .into_any_element(),
        )
    }

    pub(super) fn member_card(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = Palette::of(cx);
        let card = self.members.card.as_ref()?;
        let member = &card.member;
        let own = self.user_label == member.user_id.as_str();
        let presence = self.timeline.presence_of(member.user_id.as_str()).label().unwrap_or("présence inconnue");
        let state = format!("{} · {presence}", member.role.label());
        let banner = div().h(px(CARD_BANNER_HEIGHT)).w_full().relative().overflow_hidden().rounded_t_md().bg(p.accent.opacity(0.5)).children(
            card.banner.clone().map(|image| {
                img(image).id("member-card-banner").absolute().top_0().left_0().size_full().rounded_t_md().object_fit(ObjectFit::Cover).test_support()
            }),
        );
        let details = card.details.clone().unwrap_or_default();
        let text = |id: &'static str, value: String| {
            let label = SharedString::from(value.clone());
            div()
                .id(id)
                .max_h(px(120.0))
                .overflow_y_scroll()
                .pt_2()
                .border_t_1()
                .border_color(p.border)
                .text_size(px(BODY_TEXT_SIZE))
                .text_color(p.text)
                .child(value)
                .test_support()
                .aria_label(label)
        };
        let actions = div()
            .flex()
            .gap_2()
            // S'écrire à soi-même créerait un salon vide.
            .children((!own).then(|| {
                Button::new("member-direct")
                    .primary()
                    .small()
                    .label(if card.opening { "Ouverture…" } else { "Message privé" })
                    .disabled(card.opening)
                    .on_click(cx.listener(|this, _, _, cx| this.request_direct(cx)))
            }))
            .child(
                Button::new("member-mention")
                    .small()
                    .label("Mentionner")
                    .disabled(!self.composer_enabled())
                    .on_click(cx.listener(|this, _, window, cx| this.mention_member(window, cx))),
            );
        let summary = SharedString::from(format!("{} {} {state}", member.name, member.user_id));
        let body = div()
            .id("member-card")
            .track_focus(&self.members.focus)
            .w(px(CARD_WIDTH))
            .flex()
            .flex_col()
            .rounded_md()
            .bg(p.panel)
            .border_1()
            .border_color(p.border)
            .shadow_md()
            .occlude()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    this.close_card(cx);
                }
            }))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.close_card(cx)))
            .child(banner)
            .child(
                div()
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(self.member_avatar(member, CARD_AVATAR, p))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().truncate().text_color(p.text).child(member.name.clone()))
                                    .child(div().truncate().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(member.user_id.to_string()))
                                    .child(div().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).child(state)),
                            ),
                    )
                    .children(details.status.map(|status| text("member-card-status", status)))
                    .children(details.bio.map(|bio| text("member-card-bio", bio)))
                    .children(card.error.clone().map(|message| {
                        let label = SharedString::from(message.clone());
                        div().id("member-card-error").text_sm().text_color(p.error).child(message).test_support().aria_label(label)
                    }))
                    .child(actions),
            )
            .test_support()
            .aria_label(summary);
        Some(
            deferred(anchored().position(card.anchor).anchor(Anchor::TopRight).snap_to_window_with_margin(px(8.0)).child(body))
                .into_any_element(),
        )
    }
}
