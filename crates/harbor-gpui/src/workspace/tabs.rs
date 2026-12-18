use super::*;

#[derive(Clone, Copy)]
pub(super) enum CloseTabs {
    Left,
    Right,
    Others,
    All,
}

pub(super) enum Tab {
    Sql {
        doc: Document,
        view: Entity<Console>,
    },
    Table {
        id: String,
        view: Entity<TableView>,
    },
}

impl Tab {
    pub(super) fn id(&self) -> &str {
        match self {
            Self::Sql { doc, .. } => &doc.id,
            Self::Table { id, .. } => id,
        }
    }
    pub(super) fn dirty(&self, cx: &App) -> bool {
        match self {
            Self::Sql { doc, view } => view.read(cx).editor.read(cx).value().as_ref() != doc.saved,
            Self::Table { view, .. } => view.read(cx).dirty() || view.read(cx).editing(),
        }
    }
    pub(super) fn busy(&self, cx: &App) -> bool {
        match self {
            Self::Sql { view, .. } => view.read(cx).busy(),
            Self::Table { view, .. } => view.read(cx).busy(),
        }
    }
    pub(super) fn label(&self, cx: &App) -> String {
        match self {
            Self::Sql { doc, .. } => doc.name.clone(),
            Self::Table { view, .. } => {
                let t = view.read(cx).spec();
                format!("{} · {}", t.table, t.qualifier())
            }
        }
    }
}

impl Workspace {
    pub(super) fn select(&mut self, id: String, beside: bool, cx: &mut Context<Self>) {
        if !self.may_switch(cx) {
            return;
        }
        if beside {
            if self.active != id
                && matches!(self.active_tab(), Some(Tab::Table { .. }))
                && self
                    .tabs
                    .iter()
                    .any(|t| t.id() == id && matches!(t, Tab::Table { .. }))
            {
                self.beside = Some(id);
            }
        } else {
            self.active = id;
            self.beside = None;
            self.renaming = None;
            if let Some(Tab::Sql { view, .. }) = self.active_tab() {
                view.update(cx, |console, cx| console.activate(self.layout.height, cx));
            }
        }
        cx.notify();
    }

    fn insert_tab(&mut self, tab: Tab) {
        let i = self
            .tabs
            .iter()
            .position(|t| t.id() == self.active)
            .map_or(self.tabs.len(), |i| i + 1);
        self.active = tab.id().to_owned();
        self.beside = None;
        self.renaming = None;
        self.tabs.insert(i, tab);
    }

    pub(super) fn new_console(
        &mut self,
        sql: String,
        name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.may_switch(cx) {
            return;
        }
        let name = name.unwrap_or_else(|| {
            let mut n = 0;
            loop {
                let name = if n == 0 {
                    "console.sql".into()
                } else {
                    format!("console_{n}.sql")
                };
                if !self
                    .tabs
                    .iter()
                    .any(|t| matches!(t,Tab::Sql{doc,..} if doc.name==name))
                {
                    break name;
                }
                n += 1;
            }
        });
        let focus_editor = !self.tabs.is_empty();
        self.add_document(
            Document {
                id: Uuid::new_v4().to_string(),
                name,
                ..Default::default()
            },
            sql,
            window,
            cx,
        );
        if let Some(Tab::Sql { view, .. }) = self.active_tab() {
            view.update(cx, |console, cx| {
                console.activate(self.layout.height, cx);
                if focus_editor {
                    console.start_writing(window, cx);
                }
            });
        }
        self.schedule_save(cx);
    }

    pub(super) fn add_document(
        &mut self,
        doc: Document,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| Console::new(sql, self.connection.clone(), window, cx));
        view.update(cx, |v, cx| {
            v.set_database_known(self.known, cx);
            v.set_layout(self.layout.output, self.layout.height, cx);
            v.set_dock_right(self.layout.right, cx);
        });
        Self::listen(&view, window, cx);
        cx.subscribe(
            &view.read(cx).editor.clone(),
            |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    if this.recover || this.saves.closing() {
                        this.schedule_save(cx);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        self.insert_tab(Tab::Sql { doc, view });
        self.sync_controls(cx);
        cx.notify();
    }

    pub(super) fn open_table(
        &mut self,
        spec: TableSpec,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.may_switch(cx) {
            return;
        }
        let Some(conn) = self.connection.clone() else {
            return;
        };
        if spec.equality_filters.is_empty() {
            for tab in &self.tabs {
                if let Tab::Table { id, view } = tab {
                    let current = view.read(cx).spec();
                    if current.table == spec.table
                        && current.database == spec.database
                        && current.schema == spec.schema
                        && current.view == spec.view
                        && current.equality_filters.is_empty()
                    {
                        view.update(cx, |v, cx| {
                            if spec.ddl {
                                v.show_ddl(window, cx);
                            } else {
                                v.show_data(window, cx);
                            }
                        });
                        self.select(id.clone(), false, cx);
                        return;
                    }
                }
            }
        }
        let draft = if self.recover_rows && conn.can_edit_rows(&spec) {
            self.waiting_drafts
                .iter()
                .find(|(_, draft)| draft.matches(&conn, &spec))
                .map(|(key, _)| key.clone())
                .and_then(|key| self.waiting_drafts.remove(&key))
        } else {
            None
        };
        let view = cx.new(|cx| TableView::new(spec, conn, window, cx));
        if let Some(draft) = draft {
            view.update(cx, |table, cx| table.offer_recovery(draft, cx));
        }
        view.update(cx, |v, cx| v.set_dock_right(self.layout.right, cx));
        Self::listen(&view, window, cx);
        let id = id.unwrap_or_else(|| Uuid::new_v4().to_string());
        self.insert_tab(Tab::Table { id, view });
        self.sync_controls(cx);
        self.schedule_save(cx);
        cx.notify();
    }

    pub(super) fn request_close_group(
        &mut self,
        target: &str,
        direction: CloseTabs,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id() == target) else {
            return;
        };
        let ids: Vec<String> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(i, _)| match direction {
                CloseTabs::Left => *i < index,
                CloseTabs::Right => *i > index,
                CloseTabs::Others => *i != index,
                CloseTabs::All => true,
            })
            .map(|(_, tab)| tab.id().to_owned())
            .collect();
        if ids.is_empty() || self.prompting || self.saves.pending() {
            return;
        }
        if self.file_busy
            || self
                .tabs
                .iter()
                .any(|tab| ids.iter().any(|id| id == tab.id()) && tab.busy(cx))
        {
            self.status = "Wait for the current operation to finish before closing.".into();
            cx.notify();
            return;
        }
        if !self
            .tabs
            .iter()
            .any(|tab| ids.iter().any(|id| id == tab.id()) && tab.dirty(cx))
        {
            self.finish_close_group(ids, window, cx);
            return;
        }
        self.prompting = true;
        let answer = crate::components::confirm(
            window,
            "Close selected tabs and discard unsaved changes?",
            None,
            "Discard and close",
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let discard = answer.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.prompting = false;
                if discard {
                    this.finish_close_group(ids, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_close_group(
        &mut self,
        ids: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_busy
            || self
                .tabs
                .iter()
                .any(|tab| ids.iter().any(|id| id == tab.id()) && tab.busy(cx))
        {
            return;
        }
        for id in ids {
            self.finish_close(Some(id), window, cx);
        }
    }

    pub(super) fn request_close(
        &mut self,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.prompting || self.saves.pending() {
            return;
        }
        let targets = || {
            self.tabs
                .iter()
                .filter(|t| id.as_ref().is_none_or(|id| t.id() == id))
        };
        if self.database_busy
            || self.file_busy
            || targets().any(|t| t.busy(cx))
            || (id.is_none() && self.explorer.read(cx).busy())
        {
            self.status = "Wait for the current operation to finish before closing.".into();
            cx.notify();
            return;
        }
        let pending = id.is_none()
            && self
                .connection
                .as_ref()
                .is_some_and(|c| c.session.policy().close == Decision::Confirm);
        if !pending && !targets().any(|t| t.dirty(cx)) {
            self.finish_close(id, window, cx);
            return;
        }
        let message = match id
            .as_ref()
            .and_then(|id| self.tabs.iter().find(|t| t.id() == id))
        {
            Some(Tab::Table { .. }) => "Discard staged table changes?",
            Some(Tab::Sql { .. }) => "Close this SQL console and discard unsaved changes?",
            None if pending => {
                "Closing may roll back an open transaction and discard unsaved edits. Close anyway?"
            }
            None => "Close Harbor and discard unsaved SQL and unapplied edits?",
        };
        self.prompting = true;
        let answer = crate::components::confirm(window, message, None, "Discard and close", cx);
        cx.spawn_in(window, async move |view, cx| {
            let discard = answer.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.prompting = false;
                if discard {
                    this.finish_close(id, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_close(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = id {
            let Some(i) = self.tabs.iter().position(|t| t.id() == id) else {
                return;
            };
            if self.tabs[i].busy(cx) || self.file_busy {
                return;
            }
            self.tabs.remove(i);
            if self.active == id {
                self.active = self
                    .beside
                    .take()
                    .or_else(|| {
                        self.tabs
                            .get(i.min(self.tabs.len().saturating_sub(1)))
                            .map(|t| t.id().into())
                    })
                    .unwrap_or_default();
                self.renaming = None;
                if let Some(Tab::Sql { view, .. }) = self.active_tab() {
                    view.update(cx, |console, cx| console.activate(self.layout.height, cx));
                }
            }
            if self.beside.as_ref() == Some(&id) {
                self.beside = None;
            }
            self.schedule_save(cx);
            self.sync_controls(cx);
            cx.notify();
        } else if !self.busy(cx) {
            self.save_and_close(window, cx);
        }
    }
}
