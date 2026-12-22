use super::*;
use gpui_kit::component::{WindowExt, dialog::Cancel};

/// Messages shared by workspace children. Only draft mutations request a
/// recovery write. Activity changes refresh interaction locks independently.
#[derive(Clone)]
pub(crate) enum Event {
    ActivityChanged,
    RowDraftChanged,
    Connect(Connection),
    Connected(Connection),
    Disconnected,
    Manage,
    RequestDisconnect,
    Database(Option<String>),
    SelectDatabase(String),
    BackupDatabase(String),
    DatabaseUnknown,
    OpenTable(TableSpec),
    FollowTable(gpui::EntityId, TableSpec),
    PageChanged {
        table: gpui::EntityId,
        previous: std::sync::Arc<crate::tables::PageLocation>,
        restore: Option<(std::sync::Arc<crate::tables::PageLocation>, bool)>,
    },
    NewConsole(String),
    QuickOpen,
    OpenSql,
    SaveConsole {
        save_as: bool,
    },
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
        source: SourceId,
        entity: &Entity<T>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(entity, window, move |this, _, event: &Event, window, cx| {
            this.handle_from(source, event.clone(), window, cx);
        })
        .detach();
    }

    pub(super) fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        self.handle_from(self.active_source(), event, window, cx);
    }

    fn handle_from(
        &mut self,
        source: SourceId,
        event: Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(owner) = self.sources.get(&source) else {
            return;
        };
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
                for tab in self.tabs.iter().filter(|tab| tab.source() == source) {
                    if let Tab::Sql { view, .. } = tab {
                        view.update(cx, |console, cx| console.refresh_completions_if_stale(cx));
                    }
                }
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
                // A manual login can originate in any restored explorer.
                for other in self.sources.values() {
                    other.explorer.update(cx, |e, _| e.skip_startup());
                }
                let allowed = !self.prompting && !self.editing(cx);
                owner.explorer.update(cx, |e, cx| {
                    e.set_connect_allowed(allowed, cx);
                    e.manage(window, cx);
                });
            }
            Event::RequestDisconnect => self.request_disconnect(source, window, cx),
            Event::Connect(conn) => self.connect(source, conn, window, cx),
            Event::Connected(conn) => self.change_connection(source, Some(conn), window, cx),
            Event::Disconnected => self.change_connection(source, None, window, cx),
            Event::BackupDatabase(db) => self.open_backup(source, db, window, cx),
            Event::SelectDatabase(db) => {
                if !self.activity_for(source, cx).busy() && self.may_switch(cx) {
                    self.sources[&source]
                        .explorer
                        .update(cx, |e, cx| e.select_database(db, window, cx));
                } else {
                    self.status = "Finish the current operation before changing databases.".into();
                }
            }
            Event::DatabaseUnknown => self.update_database(source, None, false, window, cx),
            Event::Database(db) => self.update_database(source, db, true, window, cx),
            Event::NewConsole(sql) => self.new_console(source, sql, window, cx),
            Event::QuickOpen => self.sources[&source]
                .explorer
                .update(cx, |e, cx| e.quick_open(window, cx)),
            Event::OpenSql => self.open_file(window, cx),
            Event::SaveConsole { save_as } => self.save_file(save_as, window, cx),
            Event::CloseActiveTab => self.request_close(Some(self.active.clone()), window, cx),
            Event::CloseWindow => self.request_close(None, window, cx),
            Event::OpenSettings => crate::settings::open(window, cx),
            Event::OpenLibrary(panel) => self.open_library(panel, window, cx),
            Event::RenameConsole => self.rename(window, cx),
            Event::OpenTable(spec) => self.open_table(source, spec, None, window, cx),
            Event::FollowTable(origin, spec) => {
                if let Some(id) = self.table_id(source, origin)
                    && self.may_switch(cx)
                {
                    self.active = id;
                    self.table_focus.focus(window, cx);
                    self.open_table(source, spec, None, window, cx);
                }
            }
            Event::PageChanged {
                table,
                previous,
                restore,
            } => {
                self.sources
                    .get_mut(&source)
                    .unwrap()
                    .history
                    .page_changed(table, previous, restore);
            }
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
                self.status = if self.sources.len() > 1 {
                    format!("{} · {message}", self.source_label(source))
                } else {
                    message
                };
            }
        }
        cx.notify();
    }

    fn request_disconnect(
        &mut self,
        source: SourceId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let policy = self.policy(source, cx);
        if let Some(reason) = policy.reason {
            self.status = reason.into();
        } else if policy.switch == Decision::Confirm {
            if self.prompting {
                return;
            }
            self.prompting = true;
            let session = self.sources[&source]
                .connection
                .as_ref()
                .map(|c| c.session.clone());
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
                    let same_session = session
                        .as_ref()
                        .zip(
                            this.sources
                                .get(&source)
                                .and_then(|s| s.connection.as_ref()),
                        )
                        .is_some_and(|(old, current)| {
                            std::sync::Arc::ptr_eq(old, &current.session)
                        });
                    if confirmed
                        && same_session
                        && this.policy(source, cx).switch != Decision::Block
                    {
                        this.sources[&source]
                            .explorer
                            .update(cx, |e, cx| e.disconnect(cx));
                    }
                    cx.notify();
                });
            })
            .detach();
        } else {
            self.sources[&source]
                .explorer
                .update(cx, |e, cx| e.disconnect(cx));
        }
    }

    fn open_library(
        &mut self,
        target: crate::console::Panel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.active_tab(), Some(Tab::Sql { .. })) {
            self.new_console(self.active_source(), String::new(), window, cx);
        }
        if let Some(Tab::Sql { view, .. }) = self.active_tab() {
            view.update(cx, |console, cx| console.toggle_panel(target, window, cx));
        }
    }

    fn update_database(
        &mut self,
        source: SourceId,
        database: Option<String>,
        known: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = self.sources.get_mut(&source).unwrap();
        owner.known = known;
        if let Some(connection) = &mut owner.connection {
            connection.database = database.clone();
        }
        owner
            .explorer
            .update(cx, |e, cx| e.set_database(database, cx));
        self.update_consoles(source, window, cx);
    }

    pub(super) fn sync_controls(&self, cx: &mut Context<Self>) {
        let activities = self.activities(cx);
        for (&id, owner) in &self.sources {
            let activity = activities[&id];
            let mutations = self.policy_for(id, activity).switch != Decision::Block;
            owner.explorer.update(cx, |e, cx| {
                e.set_heading(Some(self.source_label(id)), cx);
                e.set_locked(activity.lock_explorer(), cx);
                e.set_mutations_allowed(mutations, cx);
            });
        }
        for tab in &self.tabs {
            let id = tab.source();
            let owner = &self.sources[&id];
            let activity = activities[&id];
            match tab {
                Tab::Table { view, .. } => {
                    view.update(cx, |v, cx| v.set_session_busy(owner.database_busy, cx))
                }
                Tab::Sql { view, .. } => view.update(cx, |v, cx| {
                    v.set_locked(activity.lock_console(v.busy()), cx)
                }),
            }
        }
    }
}
