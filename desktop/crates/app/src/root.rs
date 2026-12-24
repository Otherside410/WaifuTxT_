//! Racine de l'application : choisit l'écran (reprise, connexion, session ouverte) et câble
//! les actions utilisateur vers le [`Bridge`].

use domain::{ConnectionState, DesktopSettings, Session, Settings, TimelineUpdate, VerificationUpdate};
use gpui_kit::*;
use matrix::{Client, SyncUpdate, ThreadsCommand, TimelineCommand};
use ui::settings::AppSettings;
use ui::{LoginEvent, LoginView, MainEvent, MainView, Palette, ThreadCommand};

use crate::bridge::{Bridge, MembersHandle, PinsHandle, SessionResult, SyncHandle, ThreadsHandle, TimelineHandle, VerificationHandle};
use crate::{autostart, settings};

enum Screen {
    /// Reprise de session en cours.
    Restoring,
    SignedOut(Entity<LoginView>),
    SignedIn {
        client: Client,
        main: Entity<MainView>,
        _sync: SyncHandle,
        /// Timeline du salon sélectionné (une seule à la fois).
        timeline: Option<TimelineHandle>,
        verifications: VerificationHandle,
        /// Membres du salon affiché, tant que leur panneau est ouvert.
        members: Option<MembersHandle>,
        /// Fil ouvert dans son panneau.
        thread: Option<TimelineHandle>,
        /// Liste des fils du salon, tant qu'elle est affichée.
        threads: Option<ThreadsHandle>,
        /// Épingles du même salon.
        pins: Option<PinsHandle>,
    },
}

pub struct AppRoot {
    bridge: Bridge,
    screen: Screen,
    /// Derniers réglages enregistrés (ou refusés par le disque), pour n'écrire que les changements.
    settings: Settings,
}

impl AppRoot {
    pub fn new(bridge: Bridge, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let this = Self { bridge, screen: Screen::Restoring, settings: ui::settings::current(cx) };
        cx.observe_global::<AppSettings>(Self::settings_changed).detach();
        let receiver = this.bridge.resume();
        cx.spawn_in(window, async move |this, cx| {
            let outcome = receiver.await.unwrap_or_else(|_| Err("tâche interrompue".to_owned()));
            this.update_in(cx, |this, window, cx| match outcome {
                Ok(Some((client, session))) => this.enter_session(client, session, window, cx),
                Ok(None) => this.show_login(None, window, cx),
                Err(message) => this.show_login(Some(message), window, cx),
            })
            .ok();
        })
        .detach();
        this
    }

    /// Enregistre les réglages modifiés par une vue, déjà appliqués à l'écran.
    fn settings_changed(&mut self, cx: &mut Context<Self>) {
        let settings = ui::settings::current(cx);
        if settings == self.settings {
            return;
        }
        self.bridge.set_persist_session(settings.persist_session);
        let saved = settings::save(self.bridge.data_dir(), &settings);
        self.settings = settings;
        if let Err(err) = saved {
            ui::settings::report_save_error(format!("Réglages non enregistrés : {err}."), cx);
        }
    }

    /// Ouvre l'écran principal : démarre la synchronisation de fond et en écoute les instantanés.
    fn enter_session(
        &mut self,
        client: Client,
        session: Session,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let main = cx.new(|cx| MainView::new(session.user_id.to_string(), window, cx));
        self.connect_desktop(&main, window, cx);

        cx.subscribe_in(&main, window, |this, main, event: &MainEvent, window, cx| match event {
            MainEvent::SignOut => this.sign_out(window, cx),
            MainEvent::SelectRoom(room) => this.open_timeline(main, room.clone(), window, cx),
            MainEvent::SendText { room, body } => {
                let queued = match &this.screen {
                    Screen::SignedIn { timeline: Some(timeline), .. } => {
                        timeline.send_text(body.clone())
                    }
                    _ => false,
                };
                if !queued {
                    // Pas de timeline active : on rend le brouillon à l'utilisateur au lieu de le perdre.
                    let update = TimelineUpdate::SendFailed {
                        room: room.clone(),
                        text: body.clone(),
                        message: "Envoi impossible : la conversation n'est pas prête.".to_owned(),
                    };
                    main.update(cx, |main, cx| main.apply_timeline(update, cx));
                }
            }
            MainEvent::Reply { room, event_id, body } => {
                let queued = this.with_timeline(|t| {
                    t.command(TimelineCommand::Reply {
                        event_id: event_id.to_string(),
                        body: body.clone(),
                    })
                });
                if queued != Some(true) {
                    let update = TimelineUpdate::ReplyFailed {
                        room: room.clone(),
                        event_id: event_id.clone(),
                        text: body.clone(),
                        message: "Réponse impossible : la conversation n'est pas prête.".to_owned(),
                    };
                    main.update(cx, |main, cx| main.apply_timeline(update, cx));
                }
            }
            MainEvent::EditText { room, event_id, body } => {
                let queued = this.with_timeline(|t| {
                    t.command(TimelineCommand::Edit {
                        event_id: event_id.to_string(),
                        body: body.clone(),
                    })
                });
                if queued != Some(true) {
                    let update = TimelineUpdate::EditFailed {
                        room: room.clone(),
                        event_id: event_id.clone(),
                        text: body.clone(),
                        message: "Modification impossible : la conversation n'est pas prête.".to_owned(),
                    };
                    main.update(cx, |main, cx| main.apply_timeline(update, cx));
                }
            }
            MainEvent::Redact { room, event_id } => {
                let queued = this.with_timeline(|t| {
                    t.command(TimelineCommand::Redact { event_id: event_id.to_string() })
                });
                if queued != Some(true) {
                    let update = TimelineUpdate::DeleteFailed {
                        room: room.clone(),
                        event_id: event_id.clone(),
                        message: "Suppression impossible : la conversation n'est pas prête.".to_owned(),
                    };
                    main.update(cx, |main, cx| main.apply_timeline(update, cx));
                }
            }
            MainEvent::ToggleReaction { room, event_id, key } => {
                let queued = this.with_timeline(|t| {
                    t.command(TimelineCommand::ToggleReaction {
                        event_id: event_id.to_string(),
                        key: key.clone(),
                    })
                });
                if queued != Some(true) {
                    let update = TimelineUpdate::ReactionFailed {
                        room: room.clone(),
                        event_id: event_id.clone(),
                        key: key.clone(),
                        message: "Réaction impossible : la conversation n'est pas prête.".to_owned(),
                    };
                    main.update(cx, |main, cx| main.apply_timeline(update, cx));
                }
            }
            MainEvent::SendAttachment { room, path } => {
                let queued = this.with_timeline(|t| {
                    t.command(TimelineCommand::SendAttachment(std::path::PathBuf::from(path)))
                });
                if queued != Some(true) {
                    let update = TimelineUpdate::AttachmentFailed {
                        room: room.clone(),
                        path: path.clone(),
                        message: "Envoi impossible : la conversation n'est pas prête.".to_owned(),
                    };
                    main.update(cx, |main, cx| main.apply_timeline(update, cx));
                }
            }
            MainEvent::MarkRead(_) => {
                this.with_timeline(|t| t.command(TimelineCommand::MarkRead));
            }
            MainEvent::Typing { typing, .. } => {
                this.with_timeline(|t| t.command(TimelineCommand::Typing(*typing)));
            }
            MainEvent::LoadOlder(_) => {
                if let Screen::SignedIn { timeline: Some(timeline), .. } = &this.screen {
                    timeline.load_older();
                }
            }
            MainEvent::Room(command) => {
                let Screen::SignedIn { client, .. } = &this.screen else {
                    return;
                };
                let receiver = this.bridge.room_command(client.clone(), command.clone());
                let (main, command) = (main.downgrade(), command.clone());
                cx.spawn_in(window, async move |_, cx| {
                    let outcome =
                        receiver.await.unwrap_or_else(|_| Err("tâche interrompue".to_owned()));
                    main.update(cx, |main, cx| main.finish_room_command(&command, outcome, cx)).ok();
                })
                .detach();
            }
            MainEvent::Verification(command) => {
                let sent = match &this.screen {
                    Screen::SignedIn { verifications, .. } => verifications.command(command.clone()),
                    _ => false,
                };
                if !sent {
                    let update = VerificationUpdate::Failed("La vérification n'est pas disponible : relance l'application.".to_owned());
                    main.update(cx, |main, cx| main.apply_verification(update, cx));
                }
            }
            MainEvent::KeyFile(handoff) => {
                let (Screen::SignedIn { client, .. }, Some(request)) = (&this.screen, handoff.take()) else {
                    return;
                };
                let receiver = this.bridge.key_file(client.clone(), request);
                let main = main.downgrade();
                cx.spawn_in(window, async move |_, cx| {
                    let outcome =
                        receiver.await.unwrap_or_else(|_| Err("tâche interrompue".to_owned()));
                    main.update_in(cx, |main, window, cx| main.finish_key_file(outcome, window, cx))
                        .ok();
                })
                .detach();
            }
            MainEvent::WatchMembers(room) => this.watch_members(main, room.clone(), window, cx),
            MainEvent::LoadMemberAvatars(avatars) => {
                if let Screen::SignedIn { members: Some(members), .. } = &this.screen {
                    members.load_avatars(avatars.clone());
                }
            }
            MainEvent::LoadMemberCard(user) => {
                let Screen::SignedIn { client, .. } = &this.screen else {
                    return;
                };
                let (receiver, user, main) = (this.bridge.member_card(client.clone(), user.clone()), user.clone(), main.downgrade());
                cx.spawn_in(window, async move |_, cx| {
                    let details = receiver.await.ok().and_then(Result::ok).unwrap_or_default();
                    main.update(cx, |main, cx| main.apply_member_card(&user, details, cx)).ok();
                })
                .detach();
            }
            MainEvent::OpenDirect(user) => {
                let Screen::SignedIn { client, .. } = &this.screen else {
                    return;
                };
                let (receiver, user, main) = (this.bridge.open_direct(client.clone(), user.clone()), user.clone(), main.downgrade());
                cx.spawn_in(window, async move |_, cx| {
                    let outcome = receiver.await.unwrap_or_else(|_| Err("tâche interrompue".to_owned()));
                    main.update(cx, |main, cx| main.finish_direct(&user, outcome, cx)).ok();
                })
                .detach();
            }
            MainEvent::Profile(command) => {
                let Screen::SignedIn { client, .. } = &this.screen else {
                    return;
                };
                let section = command.section();
                let receiver = this.bridge.profile(client.clone(), command.clone());
                let main = main.downgrade();
                cx.spawn_in(window, async move |_, cx| {
                    let outcome = receiver.await.unwrap_or_else(|_| Err("tâche interrompue".to_owned()));
                    main.update_in(cx, |main, window, cx| main.finish_profile(section, outcome, window, cx)).ok();
                })
                .detach();
            }
            MainEvent::SetNotifications(enabled) => {
                let enabled = *enabled;
                // Même réglage que les autres : l'observateur de `AppSettings` l'écrit, une erreur d'écriture s'affiche comme les leurs.
                let mut settings = ui::settings::current(cx);
                settings.notifications = enabled;
                ui::settings::apply(settings, cx);
                this.refresh_desktop_settings(main, None, cx);
            }
            MainEvent::SetAutostart(enabled) => {
                let enabled = *enabled;
                let (this, main) = (cx.weak_entity(), main.clone());
                let change = cx.background_executor().spawn(async move { autostart::set_enabled(enabled) });
                cx.spawn(async move |_, cx| {
                    let error = change.await.err();
                    this.update(cx, |this, cx| this.refresh_desktop_settings(&main, error, cx)).ok();
                })
                .detach();
            }
            MainEvent::OpenThread { room, root } => this.open_thread(main, room.clone(), root.clone(), window, cx),
            MainEvent::CloseThread => {
                if let Screen::SignedIn { thread, .. } = &mut this.screen {
                    *thread = None;
                }
            }
            MainEvent::Thread(command) => {
                if let Screen::SignedIn { thread: Some(thread), .. } = &this.screen {
                    // Une tâche arrêtée l'a déjà annoncé dans le panneau, avec sa raison.
                    thread.command(match command.clone() {
                        ThreadCommand::Send(body) => TimelineCommand::SendText(body),
                        ThreadCommand::Edit { event_id, body } => TimelineCommand::Edit { event_id: event_id.to_string(), body },
                        ThreadCommand::Delete(event_id) => TimelineCommand::Redact { event_id: event_id.to_string() },
                        ThreadCommand::LoadOlder => TimelineCommand::LoadOlder,
                        ThreadCommand::MarkRead => TimelineCommand::MarkRead,
                    });
                }
            }
            MainEvent::WatchThreads(room) => this.watch_threads(main, room.clone(), window, cx),
            MainEvent::MoreThreads => this.threads_command(ThreadsCommand::LoadMore),
            MainEvent::RefreshThreads => this.threads_command(ThreadsCommand::Refresh),
            MainEvent::Pins(command) => {
                if let Screen::SignedIn { pins: Some(pins), .. } = &this.screen {
                    pins.command(command.clone());
                }
            }
            MainEvent::SubmitRecoveryKey(handoff) => {
                let Screen::SignedIn { client, .. } = &this.screen else {
                    return;
                };
                let Some(key) = handoff.take() else {
                    return;
                };
                let receiver = this.bridge.recover(client.clone(), key);
                let main = main.downgrade();
                cx.spawn_in(window, async move |_, cx| {
                    let outcome =
                        receiver.await.unwrap_or_else(|_| Err("tâche interrompue".to_owned()));
                    main.update_in(cx, |main, window, cx| main.finish_recovery(outcome, window, cx))
                        .ok();
                })
                .detach();
            }
        })
        .detach();

        // Avant la synchronisation : une demande de vérification reçue dès la première réponse n'est pas manquée.
        let (mut steps, verifications) = self.bridge.start_verifications(client.clone());
        let weak_main = main.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            while let Some(update) = steps.recv().await {
                if weak_main.update(cx, |main, cx| main.apply_verification(update, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        let (mut updates, sync) = self.bridge.start_sync(client.clone());
        let weak_main = main.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            while let Some(update) = updates.recv().await {
                let alive = weak_main.update_in(cx, |main, window, cx| match update {
                    SyncUpdate::Snapshot { rooms, keys, from_server: false } => {
                        main.apply_local_snapshot(rooms, keys, cx);
                    }
                    SyncUpdate::Snapshot { rooms, keys, from_server: true } => {
                        main.apply_server_snapshot(rooms, keys, cx);
                    }
                    SyncUpdate::Failed(message) => {
                        main.set_connection(ConnectionState::Offline(message), cx);
                    }
                    SyncUpdate::Presence { user_id, state } => main.apply_presence(&user_id, state, cx),
                    SyncUpdate::Message(message) => main.notify_message(&message, window.is_window_active(), cx),
                });
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();

        self.screen = Screen::SignedIn { client, main, _sync: sync, timeline: None, verifications, members: None, thread: None, threads: None, pins: None };
        cx.notify();
    }

    /// Réglages de bureau et clic sur une notification : fenêtre au premier plan, salon ouvert.
    fn connect_desktop(&self, main: &Entity<MainView>, window: &Window, cx: &mut Context<Self>) {
        self.refresh_desktop_settings(main, None, cx);
        let (handle, main) = (window.window_handle(), main.downgrade());
        cx.on_system_notification_response(move |response, cx| {
            handle
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    main.update(cx, |main, cx| main.open_notified_room(&response.tag, cx)).ok();
                })
                .ok();
        });
    }

    /// Relit les réglages (fichier, système) et les montre, avec l'erreur éventuelle du dernier changement.
    fn refresh_desktop_settings(&self, main: &Entity<MainView>, error: Option<String>, cx: &mut Context<Self>) {
        let notifications = ui::settings::current(cx).notifications;
        let main = main.downgrade();
        let autostart = cx.background_executor().spawn(async { autostart::is_enabled() });
        cx.spawn(async move |_, cx| {
            let settings = DesktopSettings { notifications, autostart: autostart.await };
            main.update(cx, |main, cx| main.set_desktop_settings(settings, error, cx)).ok();
        })
        .detach();
    }

    /// Ouvre la timeline de `room` ; l'ancienne tâche est abandonnée (sa dernière réponse, si elle
    /// arrive quand même, est de toute façon ignorée par le domaine : mauvais salon).
    fn open_timeline(
        &mut self,
        main: &Entity<MainView>,
        room: domain::RoomId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Screen::SignedIn { client, timeline, pins, .. } = &mut self.screen else {
            return;
        };
        let (mut pins_updates, handle) = self.bridge.watch_pins(client.clone(), room.clone());
        *pins = Some(handle);
        let weak_main = main.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            while let Some(update) = pins_updates.recv().await {
                if weak_main.update(cx, |main, cx| main.apply_pins(update, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
        let (mut updates, handle) = self.bridge.open_timeline(client.clone(), room);
        *timeline = Some(handle);
        let weak_main = main.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            while let Some(update) = updates.recv().await {
                let alive = weak_main.update(cx, |main, cx| main.apply_timeline(update, cx));
                if alive.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Suit les membres de `room`, ou plus aucun ; l'ancien suivi est interrompu.
    fn watch_members(&mut self, main: &Entity<MainView>, room: Option<domain::RoomId>, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::SignedIn { client, members, .. } = &mut self.screen else {
            return;
        };
        let Some(room) = room else {
            *members = None;
            return;
        };
        let (mut updates, handle) = self.bridge.watch_members(client.clone(), room);
        *members = Some(handle);
        let main = main.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            while let Some(update) = updates.recv().await {
                if main.update(cx, |main, cx| main.apply_members(update, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Ouvre le fil `root` ; le précédent est abandonné, et ses dernières réponses ignorées par la vue.
    fn open_thread(&mut self, main: &Entity<MainView>, room: domain::RoomId, root: domain::EventId, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::SignedIn { client, thread, .. } = &mut self.screen else {
            return;
        };
        let (mut updates, handle) = self.bridge.open_thread(client.clone(), room, root.clone());
        *thread = Some(handle);
        let main = main.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            while let Some(update) = updates.recv().await {
                if main.update(cx, |main, cx| main.apply_thread(&root, update, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Suit les fils de `room`, ou plus aucun ; l'ancien suivi est interrompu.
    fn watch_threads(&mut self, main: &Entity<MainView>, room: Option<domain::RoomId>, window: &mut Window, cx: &mut Context<Self>) {
        let Screen::SignedIn { client, threads, .. } = &mut self.screen else {
            return;
        };
        let Some(room) = room else {
            *threads = None;
            return;
        };
        let (mut updates, handle) = self.bridge.watch_threads(client.clone(), room);
        *threads = Some(handle);
        let main = main.downgrade();
        cx.spawn_in(window, async move |_, cx| {
            while let Some(update) = updates.recv().await {
                if main.update(cx, |main, cx| main.apply_threads(update, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn threads_command(&self, command: ThreadsCommand) {
        if let Screen::SignedIn { threads: Some(threads), .. } = &self.screen {
            threads.command(command);
        }
    }

    /// Applique `f` à la timeline active, s'il y en a une.
    fn with_timeline<R>(&self, f: impl FnOnce(&TimelineHandle) -> R) -> Option<R> {
        match &self.screen {
            Screen::SignedIn { timeline: Some(timeline), .. } => Some(f(timeline)),
            _ => None,
        }
    }

    fn show_login(&mut self, error: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let last_homeserver = self.bridge.last_homeserver();
        let login = cx.new(|cx| LoginView::new(window, cx, last_homeserver.as_deref()));
        if error.is_some() {
            login.update(cx, |view, cx| view.set_error(error, cx));
        }
        cx.subscribe_in(&login, window, |this, login, event: &LoginEvent, window, cx| {
            let LoginEvent::Submit(request) = event;
            let receiver = this.bridge.sign_in(request.clone());
            let login = login.clone();
            cx.spawn_in(window, async move |this, cx| {
                let outcome: SessionResult =
                    receiver.await.unwrap_or_else(|_| Err("tâche interrompue".to_owned()));
                this.update_in(cx, |this, window, cx| match outcome {
                    Ok((client, session)) => this.enter_session(client, session, window, cx),
                    Err(message) => login.update(cx, |view, cx| {
                        view.set_busy(false, cx);
                        view.set_error(Some(message), cx);
                    }),
                })
                .ok();
            })
            .detach();
        })
        .detach();
        self.screen = Screen::SignedOut(login);
        cx.notify();
    }

    fn sign_out(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // On quitte l'écran principal tout de suite : sa synchronisation est ainsi interrompue.
        let Screen::SignedIn { client, .. } = std::mem::replace(&mut self.screen, Screen::Restoring)
        else {
            return;
        };
        let receiver = self.bridge.logout(client);
        cx.spawn_in(window, async move |this, cx| {
            let outcome = receiver.await.unwrap_or_else(|_| Err("tâche interrompue".to_owned()));
            this.update_in(cx, |this, window, cx| {
                this.show_login(outcome.err(), window, cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for AppRoot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        let base = div().size_full().bg(p.background);
        match &self.screen {
            Screen::Restoring => base
                .flex()
                .items_center()
                .justify_center()
                .text_color(p.text_secondary)
                .child("Chargement…")
                .into_any_element(),
            Screen::SignedOut(login) => base.child(login.clone()).into_any_element(),
            Screen::SignedIn { main, .. } => {
                base.child(main.clone()).into_any_element()
            }
        }
    }
}
