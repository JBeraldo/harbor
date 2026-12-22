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
        source: SourceId,
        doc: Document,
        view: Entity<Console>,
    },
    Table {
        source: SourceId,
        id: String,
        view: Entity<TableView>,
    },
}

impl Tab {
    pub(super) fn source(&self) -> SourceId {
        match self {
            Self::Sql { source, .. } | Self::Table { source, .. } => *source,
        }
    }
    pub(super) fn id(&self) -> &str {
        match self {
            Self::Sql { doc, .. } => &doc.id,
            Self::Table { id, .. } => id,
        }
    }
    pub(super) fn dirty(&self, cx: &App) -> bool {
        match self {
            Self::Sql { doc, view, .. } => {
                view.read(cx).editor.read(cx).value().as_ref() != doc.saved
            }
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
    pub(super) fn sort_tabs(&mut self, order: &[String]) {
        let positions: std::collections::HashMap<_, _> = order
            .iter()
            .enumerate()
            .map(|(i, id)| (id.as_str(), i))
            .collect();
        self.tabs
            .sort_by_key(|t| positions.get(t.id()).copied().unwrap_or(usize::MAX));
    }

    pub(super) fn tab_order(&self) -> Vec<String> {
        let pending = self
            .sources
            .values()
            .filter_map(|s| s.pending.as_ref())
            .flat_map(|s| s.tables.iter().map(|(id, _)| id.as_str()));
        merge_order(&self.restore_order, self.tabs.iter().map(Tab::id), pending)
    }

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
            if self.active != id
                && let Some(Tab::Table { source, .. }) = self.tabs.iter().find(|t| t.id() == id)
            {
                self.remember_table(*source);
            }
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
        source: SourceId,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.may_switch(cx) {
            return;
        }
        let name = {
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
        };
        let focus_editor = !self.tabs.is_empty();
        self.add_document(
            source,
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
        source: SourceId,
        doc: Document,
        sql: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view =
            cx.new(|cx| Console::new(sql, self.sources[&source].connection.clone(), window, cx));
        view.update(cx, |v, cx| {
            v.set_database_known(self.sources[&source].known, cx);
            v.set_layout(self.layout.output, self.layout.height, cx);
            v.set_dock_right(self.layout.right, cx);
        });
        Self::listen(source, &view, window, cx);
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
        self.insert_tab(Tab::Sql { source, doc, view });
        self.sync_controls(cx);
        cx.notify();
    }

    pub(super) fn open_table(
        &mut self,
        source: SourceId,
        spec: TableSpec,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.may_switch(cx) {
            return;
        }
        let Some(conn) = self.sources[&source].connection.clone() else {
            return;
        };
        if id.is_none() && spec.equality_filters.is_empty() {
            for tab in &self.tabs {
                if tab.source() == source
                    && let Tab::Table { id, view, .. } = tab
                {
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
            let matches = self
                .waiting_drafts
                .iter()
                .filter(|(_, draft)| draft.matches(&conn, &spec))
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>();
            let key = id
                .as_ref()
                .filter(|id| matches.contains(id))
                .cloned()
                .or_else(|| {
                    (matches.len() == 1
                        && !self.sources.values().any(|source| {
                            source.pending.as_ref().is_some_and(|pending| {
                                pending.tables.iter().any(|(id, _)| id == &matches[0])
                            })
                        }))
                    .then(|| matches[0].clone())
                });
            if matches.len() > 1 && key.is_none() {
                self.status = "Several saved drafts match this table. Reconnect their original tabs to recover them.".into();
            }
            key.and_then(|key| self.waiting_drafts.remove(&key))
        } else {
            None
        };
        let restoring = id.is_some();
        let view = cx.new(|cx| {
            if restoring {
                TableView::deferred(spec, conn, window, cx)
            } else {
                TableView::new(spec, conn, window, cx)
            }
        });
        if let Some(draft) = draft {
            view.update(cx, |table, cx| table.offer_recovery(draft, cx));
        }
        view.update(cx, |v, cx| v.set_dock_right(self.layout.right, cx));
        Self::listen(source, &view, window, cx);
        if id.is_none() {
            self.remember_table(source);
        }
        let id = id.unwrap_or_else(|| Uuid::new_v4().to_string());
        self.insert_tab(Tab::Table { source, id, view });
        if restoring {
            // change_connection synchronizes and saves once after restoring tab order.
            return;
        }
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
            if id.is_none() {
                super::cancel_quit(cx);
            }
            return;
        }
        let targets = || {
            self.tabs
                .iter()
                .filter(|t| id.as_ref().is_none_or(|id| t.id() == id))
        };
        if self.file_busy
            || targets().any(|t| t.busy(cx))
            || (id.is_none() && self.busy(cx))
            || targets().any(|t| self.sources[&t.source()].database_busy)
        {
            if id.is_none() {
                super::cancel_quit(cx);
            }
            self.status = "Wait for the current operation to finish before closing.".into();
            cx.notify();
            return;
        }
        let pending = id.is_none()
            && self
                .sources
                .values()
                .filter_map(|s| s.connection.as_ref())
                .any(|c| c.session.policy().close == Decision::Confirm);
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
                } else {
                    super::cancel_quit(cx);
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
            let closed = self.tabs.remove(i);
            let source = closed.source();
            if let Tab::Table { view, .. } = closed {
                self.sources
                    .get_mut(&source)
                    .unwrap()
                    .history
                    .forget(view.entity_id());
            }
            if self.sources.len() > 1
                && self.sources[&source].connection.is_none()
                && self.sources[&source]
                    .pending
                    .as_ref()
                    .is_none_or(|s| s.tables.is_empty())
                && !self.tabs.iter().any(|tab| tab.source() == source)
            {
                self.sources.remove(&source);
            }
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

// Insert pending tables before their next surviving neighbour. The current
// strip determines the order of live tabs, including any moves since startup.
fn merge_order<'a>(
    saved: &[String],
    live: impl Iterator<Item = &'a str>,
    pending: impl Iterator<Item = &'a str>,
) -> Vec<String> {
    use std::collections::{HashMap, HashSet};
    let pending: Vec<_> = pending.collect();
    if pending.is_empty() {
        return live.map(str::to_owned).collect();
    }
    let live: Vec<_> = live.collect();
    let positions: HashMap<_, _> = live.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let mut remaining: HashSet<_> = pending.iter().copied().collect();
    let mut before = HashMap::<usize, Vec<&str>>::new();
    let mut next = live.len();
    for id in saved.iter().rev() {
        if let Some(i) = positions.get(id.as_str()) {
            next = *i;
        } else if remaining.remove(id.as_str()) {
            before.entry(next).or_default().push(id);
        }
    }
    let mut order = Vec::with_capacity(live.len() + pending.len());
    for (i, id) in live.into_iter().map(Some).chain([None]).enumerate() {
        if let Some(ids) = before.remove(&i) {
            order.extend(ids.into_iter().rev().map(str::to_owned));
        }
        if let Some(id) = id {
            order.push(id.to_owned());
        }
    }
    // Older snapshots may omit the positions of offline sources.
    order.extend(
        pending
            .into_iter()
            .filter(|id| remaining.remove(id) && !positions.contains_key(id))
            .map(str::to_owned),
    );
    order
}

#[test]
fn pending_tables_keep_positions_across_reorders_and_partial_reconnects() {
    let saved = ["a", "one", "two", "b", "closed", "three"].map(str::to_owned);
    let order = merge_order(
        &saved,
        ["b", "new", "a"].into_iter(),
        ["one", "two", "three"].into_iter(),
    );
    assert_eq!(order, ["one", "two", "b", "new", "a", "three"]);
    assert_eq!(
        merge_order(
            &order,
            ["two", "b", "new", "a"].into_iter(),
            ["one", "three"].into_iter()
        ),
        order
    );
}
