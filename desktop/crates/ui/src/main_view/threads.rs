//! Fils dans la vue principale : pastille et bouton des messages, liste des fils du salon, ouverture du panneau d'un fil.

use domain::{replies_label, ThreadBadge, ThreadVm, ThreadsUpdate};

use super::*;
use crate::thread_panel::{ThreadCommand, ThreadPanel, ThreadPanelEvent, THREAD_PANEL_WIDTH};

/// Colonne de droite : le fil ouvert, sinon la liste des fils.
#[derive(Default)]
pub(super) struct ThreadsColumn {
    list_open: bool,
    threads: Vec<ThreadVm>,
    complete: bool,
    loading: bool,
    error: Option<String>,
    panel: Option<Entity<ThreadPanel>>,
}

impl MainView {
    /// Ouvre le fil dont l'origine est `root`, à la place de celui qui l'était.
    pub fn open_thread(&mut self, root: EventId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(room) = self.timeline.room().cloned() else { return };
        let known_root = self.timeline.events().iter().find(|event| event.event_id.as_ref() == Some(&root)).cloned();
        let panel = cx.new(|cx| ThreadPanel::new(room.clone(), root.clone(), known_root, window, cx));
        cx.subscribe(&panel, |this, panel, event: &ThreadPanelEvent, cx| match event {
            ThreadPanelEvent::Closed => this.close_thread(cx),
            ThreadPanelEvent::Reload => {
                if let Some(room) = this.timeline.room().cloned() {
                    cx.emit(MainEvent::OpenThread { room, root: panel.read(cx).root().clone() });
                }
            }
            ThreadPanelEvent::Command(command) if this.demo => this.demo_thread_command(&panel, command, cx),
            ThreadPanelEvent::Command(command) => cx.emit(MainEvent::Thread(command.clone())),
        })
        .detach();
        self.threads.panel = Some(panel.clone());
        if self.demo {
            let events = TimelineUpdate::Events { room, events: demo::demo_thread(&root), at_start: Some(true) };
            panel.update(cx, |panel, cx| panel.apply(events, cx));
        } else {
            cx.emit(MainEvent::OpenThread { room, root });
        }
        cx.notify();
    }

    fn close_thread(&mut self, cx: &mut Context<Self>) {
        if self.threads.panel.take().is_some() {
            if !self.demo {
                cx.emit(MainEvent::CloseThread);
            }
            cx.notify();
        }
    }

    /// Mise à jour du fil `root` ; sans effet s'il n'est plus ouvert.
    pub fn apply_thread(&mut self, root: &EventId, update: TimelineUpdate, cx: &mut Context<Self>) {
        if let Some(panel) = self.threads.panel.clone().filter(|panel| panel.read(cx).root() == root) {
            panel.update(cx, |panel, cx| panel.apply(update, cx));
        }
    }

    /// Changement de salon : tout ce qui concerne les fils du précédent disparaît.
    pub(super) fn leave_threads(&mut self, cx: &mut Context<Self>) {
        self.close_thread(cx);
        if std::mem::take(&mut self.threads).list_open && !self.demo {
            cx.emit(MainEvent::WatchThreads(None));
        }
    }

    fn toggle_threads(&mut self, cx: &mut Context<Self>) {
        // Un fil ouvert cache la liste : le bouton la fait alors réapparaître.
        let covered = self.threads.panel.is_some();
        self.close_thread(cx);
        let open = !self.threads.list_open || covered;
        if open == self.threads.list_open {
            return;
        }
        self.threads.list_open = open;
        self.threads.loading = open;
        self.threads.error = None;
        let room = self.timeline.room().filter(|_| open).cloned();
        if !self.demo {
            cx.emit(MainEvent::WatchThreads(room));
        } else if let Some(room) = room {
            self.apply_threads(demo::demo_threads(&room), cx);
        }
        cx.notify();
    }

    pub fn apply_threads(&mut self, update: ThreadsUpdate, cx: &mut Context<Self>) {
        if !self.threads.list_open || self.timeline.room() != Some(update.room()) {
            return;
        }
        self.threads.loading = false;
        match update {
            ThreadsUpdate::List { threads, complete, .. } => {
                self.threads.threads = threads;
                self.threads.complete = complete;
                self.threads.error = None;
            }
            ThreadsUpdate::Failed { message, .. } => self.threads.error = Some(message),
        }
        cx.notify();
    }

    /// Un fil vient d'apparaître dans la timeline sans être dans la liste ouverte : elle est relue.
    pub(super) fn refresh_threads_if_new(&mut self, cx: &mut Context<Self>) {
        let state = &self.threads;
        let known = |root: &EventId| state.threads.iter().any(|thread| thread.root == *root);
        // Liste incomplète : un fil absent peut simplement être plus ancien.
        if state.list_open && state.complete && !state.loading && self.timeline.thread_roots().any(|root| !known(root)) {
            self.reload_threads(MainEvent::RefreshThreads, cx);
        }
    }

    fn reload_threads(&mut self, request: MainEvent, cx: &mut Context<Self>) {
        if !self.threads.loading && !self.demo {
            self.threads.loading = true;
            self.threads.error = None;
            cx.emit(request);
            cx.notify();
        }
    }

    /// Démonstration : appliqué sur place, sans réseau.
    fn demo_thread_command(&mut self, panel: &Entity<ThreadPanel>, command: &ThreadCommand, cx: &mut Context<Self>) {
        let ThreadCommand::Send(body) = command else { return };
        let Some(room) = self.timeline.room().cloned() else { return };
        self.demo_sent += 1;
        let events = vec![demo::demo_thread_answer(self.demo_sent, body)];
        panel.update(cx, |panel, cx| panel.apply(TimelineUpdate::Events { room, events, at_start: None }, cx));
    }

    pub(super) fn threads_button(&self, cx: &mut Context<Self>) -> Button {
        let button = Button::new("threads-toggle").label("Fils").small();
        let button = if self.threads.list_open { button.primary() } else { button };
        button.on_click(cx.listener(|this, _, _, cx| this.toggle_threads(cx)))
    }

    /// Pastille « 3 réponses » sous l'origine d'un fil.
    pub(super) fn thread_chip(index: usize, root: EventId, badge: &ThreadBadge, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let text = replies_label(badge.replies);
        let label = match &badge.latest_sender {
            Some(sender) => format!("Fil : {text}, dernière de {sender}"),
            None => format!("Fil : {text}"),
        };
        let tooltip = SharedString::from(label.clone());
        div()
            .id(SharedString::from(format!("thread-{index}")))
            .h(px(REACTION_CHIP_HEIGHT))
            .flex_none()
            .px(px(6.0))
            .flex()
            .items_center()
            .rounded(px(REACTION_CHIP_HEIGHT / 2.0))
            .border_1()
            .border_color(p.accent)
            .hover(|style| style.bg(p.hover))
            .text_size(px(META_TEXT_SIZE))
            .text_color(p.text)
            .cursor_pointer()
            .child(text)
            .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
            .on_click(cx.listener(move |this, _, window, cx| this.open_thread(root.clone(), window, cx)))
            .test_support()
            .aria_label(SharedString::from(label))
    }

    fn thread_row(index: usize, thread: &ThreadVm, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let meta = |text: String| div().text_size(px(META_TEXT_SIZE)).text_color(p.text_secondary).truncate().child(text);
        let replies = replies_label(thread.badge.replies);
        let latest = match &thread.badge.latest_sender {
            Some(sender) => format!("{sender}, {} : {}", thread.latest_time_label, thread.latest_preview),
            None => String::new(),
        };
        let preview = if thread.preview.is_empty() { "(sans texte)".to_owned() } else { thread.preview.clone() };
        let label = format!("{} : {preview} — {replies}", thread.sender_name);
        let root = thread.root.clone();
        div()
            .id(SharedString::from(format!("thread-row-{index}")))
            .flex_none()
            .w_full()
            .px_3()
            .py_2()
            .border_b_1()
            .border_color(p.border)
            .cursor_pointer()
            .hover(|style| style.bg(p.hover))
            .on_click(cx.listener(move |this, _, window, cx| this.open_thread(root.clone(), window, cx)))
            .child(meta(format!("{} · {}", thread.sender_name, thread.time_label)))
            .child(div().text_size(px(BODY_TEXT_SIZE)).text_color(p.text).line_clamp(2).child(preview))
            .child(div().text_size(px(META_TEXT_SIZE)).text_color(p.text).child(replies))
            .child(meta(latest))
            .test_support()
            .aria_label(SharedString::from(label))
    }

    /// Colonne de droite, si un fil ou la liste est ouvert.
    pub(super) fn threads_column(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(panel) = &self.threads.panel {
            return Some(panel.clone().into_any_element());
        }
        if !self.threads.list_open || self.timeline.room().is_none() {
            return None;
        }
        let p = Palette::of(cx);
        let state = &self.threads;
        let (text, color) = match &state.error {
            Some(message) => (Some(format!("Impossible de charger les fils. {message}")), p.error),
            None if state.loading => (Some("Chargement des fils…".to_owned()), p.text_secondary),
            None if state.threads.is_empty() => (Some("Aucun fil dans ce salon.".to_owned()), p.text_secondary),
            None => (None, p.text_secondary),
        };
        let rows: Vec<_> = state.threads.iter().enumerate().map(|(index, thread)| Self::thread_row(index, thread, p, cx)).collect();
        Some(
            div()
                .id("threads-list")
                .w(px(THREAD_PANEL_WIDTH))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .bg(p.panel)
                .border_l_1()
                .border_color(p.border)
                .child(div().flex_none().px_3().py_2().border_b_1().border_color(p.border).text_color(p.text).child("Fils du salon"))
                .children(text.map(|text| {
                    let label = SharedString::from(text.clone());
                    div().id("threads-status").p_3().text_sm().text_color(color).child(text).test_support().aria_label(label)
                }))
                .child(
                    div()
                        .id("threads-rows")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows)
                        .children((state.error.is_some() || (!state.complete && !state.loading)).then(|| {
                            let retry = state.error.is_some();
                            div().p_3().child(
                                Button::new("threads-more")
                                    .label(if retry { "Réessayer" } else { "Fils plus anciens" })
                                    .small()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.reload_threads(if retry { MainEvent::RefreshThreads } else { MainEvent::MoreThreads }, cx);
                                    })),
                            )
                        })),
                )
                .test_support()
                .aria_label("Fils du salon")
                .into_any_element(),
        )
    }
}
