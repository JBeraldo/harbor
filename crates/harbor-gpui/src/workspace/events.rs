use super::*;

impl Workspace {
    pub(super) fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Changed => {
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
            Event::RequestDisconnect => {
                let policy = self.policy(cx);
                if let Some(reason) = policy.reason {
                    self.status = reason.into();
                } else if policy.switch == Decision::Confirm {
                    if self.prompting {
                        return;
                    }
                    self.prompting = true;
                    let session = self.connection.as_ref().map(|c| c.session.clone());
                    let answer = window.prompt(
                        PromptLevel::Warning,
                        "Disconnect with unknown transaction state?",
                        Some("Disconnecting may roll back uncommitted changes."),
                        &["Cancel", "Disconnect"],
                        cx,
                    );
                    cx.spawn_in(window, async move |view, cx| {
                        let confirmed = matches!(answer.await, Ok(1));
                        let _ = view.update_in(cx, |this, _, cx| {
                            this.prompting = false;
                            let same_session =
                                session.as_ref().zip(this.connection.as_ref()).is_some_and(
                                    |(old, current)| std::sync::Arc::ptr_eq(old, &current.session),
                                );
                            if confirmed
                                && same_session
                                && this.policy(cx).switch != Decision::Block
                            {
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
            Event::Connected(conn) => self.change_connection(Some(conn), window, cx),
            Event::Disconnected => self.change_connection(None, window, cx),
            Event::BackupDatabase(db) => {
                self.database_file(database::Operation::Backup(db), window, cx)
            }
            Event::SelectDatabase(db) => {
                if !self.busy(cx) && self.may_switch(cx) {
                    self.explorer
                        .update(cx, |e, cx| e.select_database(db, window, cx));
                } else {
                    self.status = "Finish the current operation before changing databases.".into();
                }
            }
            Event::DatabaseFailed => {}
            Event::DatabaseUnknown => {
                self.known = false;
                if let Some(conn) = &mut self.connection {
                    conn.database = None;
                }
                self.explorer.update(cx, |e, cx| e.set_database(None, cx));
                self.update_consoles(window, cx);
            }
            Event::Database(db) => {
                self.known = true;
                if let Some(connection) = &mut self.connection {
                    connection.database = db.clone();
                }
                self.explorer
                    .update(cx, |e, cx| e.set_database(db.clone(), cx));
                self.update_consoles(window, cx);
            }
            Event::NewWindow => open_workspace(false, cx),
            Event::NewConsole(sql) => self.new_console(sql, None, window, cx),
            Event::SaveConsoleAs => self.save_file(true, window, cx),
            Event::RenameConsole => self.rename(window, cx),
            Event::OpenTable {
                database,
                table,
                ddl,
            } => self.open_table(
                TableSpec {
                    database,
                    table,
                    ddl,
                    ..Default::default()
                },
                None,
                window,
                cx,
            ),
            Event::Related(spec) => self.open_table(spec, None, window, cx),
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
        let locked = self.database_busy || self.tabs.iter().any(|t| t.busy(cx)) || self.editing(cx);
        let connect_allowed = self.policy(cx).switch != Decision::Block;
        self.explorer.update(cx, |e, cx| {
            e.set_locked(locked, cx);
            e.set_connect_allowed(connect_allowed, cx);
        });
        let explorer_busy = self.explorer.read(cx).busy();
        let busy_ids: Vec<String> = self
            .tabs
            .iter()
            .filter(|t| t.busy(cx))
            .map(|t| t.id().to_owned())
            .collect();
        for tab in &self.tabs {
            if let Tab::Table { view, .. } = tab {
                view.update(cx, |v, cx| v.set_session_busy(self.database_busy, cx));
            }
            if let Tab::Sql { doc, view } = tab {
                let other_busy =
                    self.database_busy || explorer_busy || busy_ids.iter().any(|id| id != &doc.id);
                view.update(cx, |v, cx| v.set_locked(other_busy, cx));
            }
        }
        cx.notify();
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
                .is_some_and(|state| state.profile_id == conn.profile_id)
                && let Some(mut state) = self.pending.take()
            {
                for (id, spec) in state.tables {
                    self.open_table(spec, Some(id.clone()), window, cx);
                    if self.recover_rows
                        && let Some(draft) = state.staged.remove(&id)
                        && let Some(Tab::Table { view, .. }) =
                            self.tabs.iter().find(|t| t.id() == id)
                    {
                        view.update(cx, |table, cx| table.offer_recovery(draft, cx));
                    }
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
