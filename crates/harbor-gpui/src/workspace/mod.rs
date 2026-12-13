mod files;
mod session;
mod view;

use crate::{
    Connection, Event, TableSpec, config_dir, console::Console, explorer::Explorer, open_workspace,
    tables::TableView,
};
use gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, KeyBinding, PromptLevel, Window,
    component::input::{InputEvent, InputState},
};
use session::{Document, Layout, Session};
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

gpui_kit::actions!(
    harbor,
    [
        OpenSql,
        SaveSql,
        SaveAs,
        NewConsole,
        CloseTab,
        CloseWindow,
        NewWindow
    ]
);

pub fn bind_keys(cx: &mut App) {
    crate::console::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-o"
            } else {
                "ctrl-o"
            },
            OpenSql,
            None,
        ),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-s"
            } else {
                "ctrl-s"
            },
            SaveSql,
            None,
        ),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-shift-s"
            } else {
                "ctrl-shift-s"
            },
            SaveAs,
            None,
        ),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-t"
            } else {
                "ctrl-t"
            },
            NewConsole,
            None,
        ),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-w"
            } else {
                "ctrl-w"
            },
            CloseTab,
            None,
        ),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-shift-w"
            } else {
                "ctrl-shift-w"
            },
            CloseWindow,
            None,
        ),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-n"
            } else {
                "ctrl-n"
            },
            NewWindow,
            None,
        ),
    ]);
}

enum Tab {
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
    fn id(&self) -> &str {
        match self {
            Self::Sql { doc, .. } => &doc.id,
            Self::Table { id, .. } => id,
        }
    }
    fn dirty(&self, cx: &App) -> bool {
        match self {
            Self::Sql { doc, view } => view.read(cx).editor.read(cx).value().as_ref() != doc.saved,
            Self::Table { view, .. } => view.read(cx).dirty() || view.read(cx).editing(),
        }
    }
    fn busy(&self, cx: &App) -> bool {
        match self {
            Self::Sql { view, .. } => view.read(cx).busy(),
            Self::Table { view, .. } => view.read(cx).busy(),
        }
    }
    fn label(&self, cx: &App) -> String {
        match self {
            Self::Sql { doc, .. } => doc.name.clone(),
            Self::Table { view, .. } => {
                let t = view.read(cx).spec();
                format!("{} · {}", t.table, t.database)
            }
        }
    }
}

pub struct Workspace {
    explorer: Entity<Explorer>,
    connection: Option<Connection>,
    known: bool,
    tabs: Vec<Tab>,
    tab_scroll: gpui::ScrollHandle,
    last_visible_tab: String,
    active: String,
    beside: Option<String>,
    layout: Layout,
    recover: bool,
    session_path: Option<PathBuf>,
    pending: Option<Session>,
    pending_saved: Option<(String, String, String)>,
    file_busy: bool,
    prompting: bool,
    renaming: Option<Entity<InputState>>,
    resize: Option<(f32, f32)>,
    status: String,
    save_task: Option<gpui::Task<()>>,
}

impl Workspace {
    pub fn new(primary: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let path = primary.then(|| config_dir().join("workspace-gpui.json"));
        let mut status = "Ready".to_string();
        let mut restored =
            path.as_deref()
                .filter(|p| p.exists())
                .and_then(|p| match Session::load(p) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        status = format!("Could not restore workspace: {e}");
                        None
                    }
                });
        let explorer = cx.new(|cx| Explorer::new(window, cx));
        explorer.update(cx, |e, _| {
            if !primary {
                e.skip_startup();
            } else if let Some(s) = &restored
                && !s.profile_id.is_empty()
            {
                e.prefer_profile(s.profile_id.clone());
            }
        });
        Self::listen(&explorer, window, cx);
        if !primary {
            cx.defer_in(window, |this, window, cx| {
                this.handle(Event::Manage, window, cx)
            });
        }
        let mut this = Self {
            explorer,
            connection: None,
            known: true,
            tabs: Vec::new(),
            tab_scroll: gpui::ScrollHandle::new(),
            last_visible_tab: String::new(),
            active: String::new(),
            beside: None,
            layout: restored
                .as_ref()
                .map(|s| s.layout.clone())
                .unwrap_or_default(),
            recover: restored.as_ref().is_some_and(|s| s.recover),
            session_path: path,
            pending: None,
            pending_saved: None,
            file_busy: false,
            prompting: false,
            renaming: None,
            resize: None,
            status,
            save_task: None,
        };
        if let Some(state) = &mut restored {
            let initial = state
                .documents
                .iter()
                .find(|d| d.draft.is_some())
                .map(|d| d.id.clone())
                .unwrap_or_else(|| state.active.clone());
            for mut doc in std::mem::take(&mut state.documents) {
                let sql = doc.draft.take().unwrap_or_else(|| doc.saved.clone());
                this.add_document(doc, sql, window, cx);
            }
            if this.tabs.iter().any(|tab| tab.id() == initial) {
                this.active = initial;
            }
            this.pending = restored;
        } else {
            this.new_console(String::new(), None, window, cx);
        }
        let owner = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = owner.update(cx, |this, cx| this.request_close(None, window, cx));
            false
        });
        this
    }

    fn listen<T: EventEmitter<Event> + 'static>(
        entity: &Entity<T>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        cx.subscribe_in(entity, window, |this, _, event: &Event, window, cx| {
            this.handle(event.clone(), window, cx);
        })
        .detach();
    }

    fn active_tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id() == self.active)
    }
    fn editing(&self, cx: &App) -> bool {
        self.tabs
            .iter()
            .any(|t| matches!(t,Tab::Table{view,..} if view.read(cx).editing()))
    }
    fn table_dirty(&self, cx: &App) -> bool {
        self.tabs
            .iter()
            .any(|t| matches!(t, Tab::Table { .. }) && t.dirty(cx))
    }
    fn busy(&self, cx: &App) -> bool {
        self.file_busy || self.explorer.read(cx).busy() || self.tabs.iter().any(|t| t.busy(cx))
    }
    fn may_switch(&mut self, cx: &mut Context<Self>) -> bool {
        if self.editing(cx) {
            self.status = "Finish the current cell edit before switching tabs.".into();
            cx.notify();
            return false;
        }
        !self.prompting
    }
    fn may_connect(&mut self, cx: &mut Context<Self>) -> bool {
        if self.busy(cx) {
            self.status = "Wait for the current operation to finish.".into();
        } else if self.table_dirty(cx) {
            self.status = "Apply or discard table edits before switching connections.".into();
        } else {
            return true;
        }
        cx.notify();
        false
    }

    fn handle(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            Event::Changed => {}
            Event::Manage => {
                let allowed = !self.busy(cx) && !self.table_dirty(cx);
                self.explorer.update(cx, |e, cx| {
                    e.set_connect_allowed(allowed, cx);
                    e.manage(window, cx);
                });
            }
            Event::RequestDisconnect => {
                if self.may_connect(cx) {
                    self.explorer.update(cx, |e, cx| e.disconnect(cx));
                }
            }
            Event::Connected(conn) => self.change_connection(Some(conn), window, cx),
            Event::Disconnected => self.change_connection(None, window, cx),
            Event::SelectDatabase(db) => {
                if !self.busy(cx) && self.may_switch(cx) {
                    self.pending_saved = None;
                    self.explorer
                        .update(cx, |e, cx| e.select_database(db, window, cx));
                } else {
                    self.status = "Finish the current operation before changing databases.".into();
                }
            }
            Event::DatabaseFailed => self.pending_saved = None,
            Event::DatabaseUnknown => {
                self.known = false;
                self.pending_saved = None;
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
                if let Some((target, sql, name)) = self.pending_saved.take()
                    && db.as_ref() == Some(&target)
                {
                    self.new_console(sql, Some(name), window, cx);
                }
            }
            Event::NewWindow => open_workspace(false, cx),
            Event::NewConsole(sql) => self.new_console(sql, None, window, cx),
            Event::OpenSaved {
                sql,
                name,
                profile_id,
                database,
            } => {
                if self.busy(cx) || !self.may_switch(cx) {
                    return;
                }
                if let Some(conn) = &self.connection
                    && conn.profile_id == profile_id
                {
                    if conn.database == database {
                        self.new_console(sql, Some(name), window, cx);
                    } else if let Some(db) = database {
                        self.pending_saved = Some((db.clone(), sql, name));
                        self.explorer
                            .update(cx, |e, cx| e.select_database(db, window, cx));
                    } else {
                        self.status =
                            "Reconnect without a default database to open this query.".into();
                    }
                } else {
                    self.status =
                        "Connect to the saved query's connection before opening it.".into();
                    let allowed = !self.busy(cx) && !self.table_dirty(cx);
                    self.explorer.update(cx, |e, cx| {
                        e.set_connect_allowed(allowed, cx);
                        e.manage(window, cx);
                    });
                }
            }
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
        let locked = self.tabs.iter().any(|t| t.busy(cx)) || self.editing(cx);
        let connect_allowed = !self.busy(cx) && !self.table_dirty(cx);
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
            if let Tab::Sql { doc, view } = tab {
                let other_busy = explorer_busy || busy_ids.iter().any(|id| id != &doc.id);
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
        self.pending_saved = None;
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

    fn new_console(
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

    fn add_document(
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
                    if this.recover {
                        this.schedule_save(cx);
                    }
                    cx.notify();
                }
            },
        )
        .detach();
        let i = self
            .tabs
            .iter()
            .position(|t| t.id() == self.active)
            .map_or(self.tabs.len(), |i| i + 1);
        self.active = doc.id.clone();
        self.beside = None;
        self.renaming = None;
        self.tabs.insert(i, Tab::Sql { doc, view });
        cx.notify();
    }

    fn open_table(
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
                        && current.equality_filters.is_empty()
                    {
                        if spec.ddl {
                            view.update(cx, |v, cx| v.show_ddl(window, cx));
                        }
                        self.active = id.clone();
                        self.beside = None;
                        self.renaming = None;
                        cx.notify();
                        return;
                    }
                }
            }
        }
        let view = cx.new(|cx| TableView::new(spec, conn, window, cx));
        view.update(cx, |v, cx| v.set_dock_right(self.layout.right, cx));
        Self::listen(&view, window, cx);
        let id = id.unwrap_or_else(|| Uuid::new_v4().to_string());
        let i = self
            .tabs
            .iter()
            .position(|t| t.id() == self.active)
            .map_or(self.tabs.len(), |i| i + 1);
        self.active = id.clone();
        self.renaming = None;
        self.beside = None;
        self.tabs.insert(i, Tab::Table { id, view });
        self.schedule_save(cx);
        cx.notify();
    }

    fn persist(&mut self, closing: bool, cx: &App) -> Result<(), String> {
        let Some(path) = self.session_path.as_ref() else {
            return Ok(());
        };
        let mut session = Session {
            profile_id: self
                .connection
                .as_ref()
                .map(|c| c.profile_id.clone())
                .unwrap_or_default(),
            active: self.active.clone(),
            recover: self.recover,
            layout: self.layout.clone(),
            ..Default::default()
        };
        session.tab_order = self.tabs.iter().map(|tab| tab.id().to_owned()).collect();
        for tab in &self.tabs {
            match tab {
                Tab::Sql { doc, view } => session.documents.push(doc.snapshot(
                    &view.read(cx).editor.read(cx).value(),
                    self.recover && !closing,
                )),
                Tab::Table { id, view } => {
                    let spec = view.read(cx).spec();
                    if spec.equality_filters.is_empty() {
                        session.tables.push((id.clone(), spec));
                    }
                }
            }
        }
        if self.connection.is_none()
            && let Some(pending) = &self.pending
        {
            session.profile_id = pending.profile_id.clone();
            let mut order = pending.tab_order.clone();
            for id in &session.tab_order {
                if !order.contains(id) {
                    order.push(id.clone());
                }
            }
            session.tab_order = order;
            session.active = pending.active.clone();
            session.tables = pending.tables.clone();
        }
        session.write(path)
    }

    fn schedule_save(&mut self, cx: &mut Context<Self>) {
        if self.session_path.is_none() {
            return;
        }
        self.save_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = view.update(cx, |this, cx| {
                if let Err(error) = this.persist(false, cx) {
                    this.status = error;
                    cx.notify();
                }
            });
        }));
    }

    fn request_close(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompting {
            return;
        }
        let targets = || {
            self.tabs
                .iter()
                .filter(|t| id.as_ref().is_none_or(|id| t.id() == id))
        };
        if self.file_busy
            || targets().any(|t| t.busy(cx))
            || (id.is_none() && self.explorer.read(cx).busy())
        {
            self.status = "Wait for the current operation to finish before closing.".into();
            cx.notify();
            return;
        }
        if !targets().any(|t| t.dirty(cx)) {
            self.finish_close(id, window, cx);
            return;
        }
        let message = match id
            .as_ref()
            .and_then(|id| self.tabs.iter().find(|t| t.id() == id))
        {
            Some(Tab::Table { .. }) => "Discard staged table changes?",
            Some(Tab::Sql { .. }) => "Close this SQL console and discard unsaved changes?",
            None => "Close Harbor and discard unsaved SQL and unapplied edits?",
        };
        self.prompting = true;
        let answer = window.prompt(
            PromptLevel::Warning,
            message,
            None,
            &["Cancel", "Discard and close"],
            cx,
        );
        cx.spawn_in(window, async move |view, cx| {
            let discard = matches!(answer.await, Ok(1));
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
            self.handle(Event::Changed, window, cx);
        } else if !self.busy(cx) {
            self.save_task = None;
            match self.persist(true, cx) {
                Ok(()) => window.remove_window(),
                Err(e) => {
                    self.status = format!("Could not save workspace: {e}");
                    cx.notify();
                }
            }
        }
    }
}

#[cfg(test)]
mod ui_tests {
    use super::*;
    use gpui_kit::{TestAppContext, base::Root, component::WindowExt, test::TestWindowExt};

    #[gpui_kit::test]
    fn disconnected_workspace_preserves_the_pending_active_table(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let mut workspace = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(false, window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, _, cx| {
            workspace.update(cx, |this, cx| {
                this.session_path = Some(path.clone());
                this.pending = Some(Session {
                    profile_id: "profile".into(),
                    active: "table-1".into(),
                    tables: vec![(
                        "table-1".into(),
                        TableSpec {
                            database: "app".into(),
                            table: "users".into(),
                            ..Default::default()
                        },
                    )],
                    ..Default::default()
                });
                this.persist(true, cx).unwrap();
            });
        })
        .unwrap();
        let restored = Session::load(&path).unwrap();
        assert_eq!(restored.profile_id, "profile");
        assert_eq!(restored.active, "table-1");
        assert_eq!(restored.tables[0].1.table, "users");
    }

    #[gpui_kit::test]
    fn selecting_a_console_without_executions_hides_output(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut workspace = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(false, window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.close_all_dialogs(cx);
            window.render_frame(cx);
            window.click("toggle-output", cx);
            let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
                panic!("expected console")
            };
            assert!(view.read(cx).output_visible());
            window.click("workspace-new-console", cx);
            let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
                panic!("expected console")
            };
            assert!(!view.read(cx).output_visible());
            workspace.update(cx, |workspace, cx| {
                let first = workspace.tabs[0].id().to_owned();
                workspace.select(first, false, cx);
            });
            let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
                panic!("expected console")
            };
            assert!(!view.read(cx).output_visible());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn offline_writing_focuses_the_editor_and_preserves_sql_when_hiding_sidebar(
        cx: &mut TestAppContext,
    ) {
        cx.update(crate::init);
        let mut workspace = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(false, window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.close_all_dialogs(cx);
            window.render_frame(cx);
            window.click("welcome-write", cx);
            window.render_frame(cx);
            window.input("SELECT 1", cx);
            window.click("toggle-explorer", cx);
            window.render_frame(cx);
            assert!(!workspace.read(cx).layout.explorer);
            assert!(window.find("open").visible());
            let Tab::Sql { view, .. } = workspace.read(cx).active_tab().unwrap() else {
                panic!("expected SQL console")
            };
            assert_eq!(view.read(cx).editor.read(cx).value().as_ref(), "SELECT 1");
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn tabs_open_after_active_and_can_be_dragged(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut workspace = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(false, window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.close_all_dialogs(cx);
            window.render_frame(cx);
            window.click("workspace-new-console", cx);
            window.click("workspace-new-console", cx);
            let ids: Vec<String> = workspace
                .read(cx)
                .tabs
                .iter()
                .map(|t| t.id().to_owned())
                .collect();
            workspace.update(cx, |v, cx| v.select(ids[0].clone(), false, cx));
            window.render_frame(cx);
            window.click("workspace-new-console", cx);
            let ordered: Vec<String> = workspace
                .read(cx)
                .tabs
                .iter()
                .map(|t| t.id().to_owned())
                .collect();
            assert_eq!(ordered[0], ids[0]);
            assert_eq!(ordered[2], ids[1]);
            let source = format!("tab-{}", ordered[3]);
            let target = format!("tab-{}", ordered[0]);
            window.render_frame(cx);
            window.drag_to(
                gpui::SharedString::from(source),
                gpui::SharedString::from(target),
                cx,
            );
            assert_eq!(workspace.read(cx).tabs[0].id(), ordered[3]);
            assert_eq!(workspace.read(cx).active, ordered[1]);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn workspace_opens_and_creates_independent_consoles(cx: &mut TestAppContext) {
        cx.update(crate::init);
        let mut workspace = None;
        let window = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Workspace::new(false, window, cx));
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            window.close_all_dialogs(cx);
            window.render_frame(cx);
            assert!(window.find("workspace-new-console").visible());
            window.click("workspace-new-console", cx);
            assert_eq!(workspace.read(cx).tabs.len(), 2);
            assert_ne!(
                workspace.read(cx).tabs[0].id(),
                workspace.read(cx).tabs[1].id()
            );
        })
        .unwrap();
    }
}
