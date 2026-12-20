use super::*;
use gpui_kit::component::{WindowExt, dialog::Cancel};

/// Messages shared by workspace children. Only draft mutations request a
/// recovery write. Activity changes refresh interaction locks independently.
#[derive(Clone)]
pub(crate) enum Event {
    ActivityChanged,
    RowDraftChanged,
    Connected(Connection),
    Disconnected,
    Manage,
    RequestDisconnect,
    Database(Option<String>),
    SelectDatabase(String),
    BackupDatabase(String),
    DatabaseUnknown,
    OpenTable(TableSpec),
    NewConsole(String),
    QuickOpen,
    OpenSql,
    SaveConsole { save_as: bool },
    CloseActiveTab,
    CloseWindow,
    OpenSettings,
    OpenLibrary(crate::console::Panel),
    RenameConsole,
    DockRight(bool),
    HideExplorer,
    OutputLayout(bool, f32),
    Message(String),
}

impl Workspace {
    pub(super) fn listen<T: EventEmitter<Event> + 'static>(
        entity: &Entity<T>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(entity, window, |this, _, event: &Event, window, cx| {
            this.handle(event.clone(), window, cx);
        })
        .detach();
    }

    pub(super) fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        // OS close requests and native menu shortcuts bypass the focus trap.
        // Use the dialog's cancellation handler, including unsaved-profile checks.
        if matches!(event, Event::CloseActiveTab | Event::CloseWindow)
            && window.has_active_dialog(cx)
        {
            window.dispatch_action(Box::new(Cancel), cx);
            return;
        }
        match event {
            Event::Manage | Event::OpenSettings if window.has_active_dialog(cx) => return,
            Event::ActivityChanged => {
                self.sync_controls(cx);
                if self.saves.closing() {
                    self.schedule_save(cx);
                }
            }
            Event::RowDraftChanged => {
                if self.recover_rows || self.saves.closing() {
                    self.schedule_save(cx);
                }
            }
            Event::Manage => {
                let allowed = self.policy(cx).switch != Decision::Block;
                self.explorer.update(cx, |e, cx| {
                    e.set_connect_allowed(allowed, cx);
                    e.manage(window, cx);
                });
            }
            Event::RequestDisconnect => self.request_disconnect(window, cx),
            Event::Connected(conn) => self.change_connection(Some(conn), window, cx),
            Event::Disconnected => self.change_connection(None, window, cx),
            Event::BackupDatabase(db) => self.open_backup(db, window, cx),
            Event::SelectDatabase(db) => {
                if !self.busy(cx) && self.may_switch(cx) {
                    self.explorer
                        .update(cx, |e, cx| e.select_database(db, window, cx));
                } else {
                    self.status = "Finish the current operation before changing databases.".into();
                }
            }
            Event::DatabaseUnknown => self.update_database(None, false, window, cx),
            Event::Database(db) => self.update_database(db, true, window, cx),
            Event::NewConsole(sql) => self.new_console(sql, None, window, cx),
            Event::QuickOpen => self.explorer.update(cx, |e, cx| e.quick_open(window, cx)),
            Event::OpenSql => self.open_file(window, cx),
            Event::SaveConsole { save_as } => self.save_file(save_as, window, cx),
            Event::CloseActiveTab => self.request_close(Some(self.active.clone()), window, cx),
            Event::CloseWindow => self.request_close(None, window, cx),
            Event::OpenSettings => crate::settings::open(window, cx),
            Event::OpenLibrary(panel) => self.open_library(panel, window, cx),
            Event::RenameConsole => self.rename(window, cx),
            Event::OpenTable(spec) => self.open_table(spec, None, window, cx),
            Event::DockRight(right) => {
                self.layout.right = right;
                for tab in &self.tabs {
                    match tab {
                        Tab::Table { view, .. } => {
                            view.update(cx, |v, cx| v.set_dock_right(right, cx))
                        }
                        Tab::Sql { view, .. } => {
                            view.update(cx, |v, cx| v.set_dock_right(right, cx))
                        }
                    }
                }
                self.schedule_save(cx);
            }
            Event::HideExplorer => {
                self.layout.explorer = false;
                self.schedule_save(cx);
            }
            Event::OutputLayout(show, height) => {
                self.layout.output = show;
                self.layout.height = height;
                self.schedule_save(cx);
            }
            Event::Message(message) => {
                self.status = message;
            }
        }
        cx.notify();
    }

    fn request_disconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let policy = self.policy(cx);
        if let Some(reason) = policy.reason {
            self.status = reason.into();
        } else if policy.switch == Decision::Confirm {
            if self.prompting {
                return;
            }
            self.prompting = true;
            let session = self.connection.as_ref().map(|c| c.session.clone());
            let answer = crate::components::confirm(
                window,
                "Disconnect with unknown transaction state?",
                Some("Disconnecting may roll back uncommitted changes."),
                "Disconnect",
                cx,
            );
            cx.spawn_in(window, async move |view, cx| {
                let confirmed = answer.await;
                let _ = view.update_in(cx, |this, _, cx| {
                    this.prompting = false;
                    let same_session = session.as_ref().zip(this.connection.as_ref()).is_some_and(
                        |(old, current)| std::sync::Arc::ptr_eq(old, &current.session),
                    );
                    if confirmed && same_session && this.policy(cx).switch != Decision::Block {
                        this.explorer.update(cx, |e, cx| e.disconnect(cx));
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.explorer.update(cx, |e, cx| e.disconnect(cx));
        }
    }

    fn open_library(
        &mut self,
        target: crate::console::Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.active_tab(), Some(Tab::Sql { .. })) {
            self.new_console(String::new(), None, window, cx);
        }
        if let Some(Tab::Sql { view, .. }) = self.active_tab() {
            view.update(cx, |console, cx| console.toggle_panel(target, window, cx));
        }
    }

    fn update_database(
        &mut self,
        database: Option<String>,
        known: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.known = known;
        if let Some(connection) = &mut self.connection {
            connection.database = database.clone();
        }
        self.explorer
            .update(cx, |e, cx| e.set_database(database, cx));
        self.update_consoles(window, cx);
    }

    pub(super) fn sync_controls(&self, cx: &mut Context<Self>) {
        let activity = self.activity(cx);
        let connect_allowed = self.policy_for(activity).switch != Decision::Block;
        self.explorer.update(cx, |e, cx| {
            e.set_locked(activity.lock_explorer(), cx);
            e.set_connect_allowed(connect_allowed, cx);
        });
        for tab in &self.tabs {
            match tab {
                Tab::Table { view, .. } => {
                    view.update(cx, |v, cx| v.set_session_busy(self.database_busy, cx))
                }
                Tab::Sql { view, .. } => view.update(cx, |v, cx| {
                    v.set_locked(activity.lock_console(v.busy()), cx)
                }),
            }
        }
    }

    fn change_connection(
        &mut self,
        conn: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connection = conn;
        self.known = true;
        self.tabs.retain(|tab| matches!(tab, Tab::Sql { .. }));
        self.beside = None;
        if self.active_tab().is_none() {
            self.active = self.tabs.first().map(|t| t.id().into()).unwrap_or_default();
        }
        self.update_consoles(window, cx);
        if let Some(conn) = &self.connection {
            self.status = format!("Connected to {}", conn.info.profile_name);
            if self
                .pending
                .as_ref()
                .is_some_and(|state| state.matches_connection(conn))
                && let Some(state) = self.pending.take()
            {
                for (id, spec) in state.tables {
                    self.open_table(spec, Some(id), window, cx);
                }
                self.tabs.sort_by_key(|t| {
                    state
                        .tab_order
                        .iter()
                        .position(|id| id == t.id())
                        .unwrap_or(usize::MAX)
                });
                if self.tabs.iter().any(|t| t.id() == state.active) {
                    self.active = state.active;
                }
            }
        } else {
            self.status = "Disconnected".into();
        }
        self.sync_controls(cx);
    }

    fn update_consoles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in &self.tabs {
            if let Tab::Sql { view, .. } = tab {
                view.update(cx, |v, cx| {
                    v.set_connection(self.connection.clone(), window, cx);
                    v.set_database_known(self.known, cx);
                });
            }
        }
    }
}
