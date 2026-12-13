mod events;
mod files;
mod persistence;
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
use std::path::PathBuf;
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
        NewWindow,
        OpenSettings
    ]
);

pub fn bind_keys(cx: &mut App) {
    crate::console::bind_keys(cx);
    cx.bind_keys([
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-,"
            } else {
                "ctrl-,"
            },
            OpenSettings,
            None,
        ),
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

#[cfg(target_os = "macos")]
pub fn set_macos_menus(cx: &mut App) {
    use crate::console::Panel;
    use gpui_kit::{
        Menu, MenuItem, OsAction, SystemMenuType,
        component::input::{Copy, Cut, Paste, Redo, SelectAll, Undo},
    };

    gpui_kit::actions!(harbor, [Quit, ShowQueryHistory]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
    cx.on_action(|_: &NewConsole, cx| {
        with_active_workspace(cx, |workspace, window, cx| {
            workspace.new_console(String::new(), None, window, cx);
        });
    });
    cx.on_action(|_: &OpenSql, cx| with_active_workspace(cx, Workspace::open_file));
    cx.on_action(|_: &SaveSql, cx| {
        with_active_workspace(cx, |workspace, window, cx| {
            workspace.save_file(false, window, cx)
        });
    });
    cx.on_action(|_: &SaveAs, cx| {
        with_active_workspace(cx, |workspace, window, cx| {
            workspace.save_file(true, window, cx)
        });
    });
    cx.on_action(|_: &NewWindow, cx| open_workspace(false, cx));
    cx.on_action(|_: &OpenSettings, cx| {
        with_active_workspace(cx, |_, window, cx| crate::settings::open(window, cx));
    });
    cx.on_action(|_: &CloseTab, cx| {
        with_active_workspace(cx, |workspace, window, cx| {
            workspace.request_close(Some(workspace.active.clone()), window, cx);
        });
    });
    cx.on_action(|_: &CloseWindow, cx| {
        with_active_workspace(cx, |workspace, window, cx| {
            workspace.request_close(None, window, cx)
        });
    });
    cx.on_action(|_: &ShowQueryHistory, cx| {
        with_active_workspace(cx, |workspace, window, cx| {
            workspace.open_library(Panel::History, window, cx);
        });
    });
    cx.set_menus([
        Menu::new("Harbor").items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Quit Harbor", Quit),
        ]),
        Menu::new("File").items([
            MenuItem::action("New Console", NewConsole),
            MenuItem::action("New Window", NewWindow),
            MenuItem::action("Open SQL File…", OpenSql),
            MenuItem::separator(),
            MenuItem::action("Save", SaveSql),
            MenuItem::action("Save As…", SaveAs),
            MenuItem::separator(),
            MenuItem::action("Query History", ShowQueryHistory),
            MenuItem::separator(),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::action("Close Window", CloseWindow),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Undo", Undo, OsAction::Undo),
            MenuItem::os_action("Redo", Redo, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
    ]);
}

#[cfg(target_os = "macos")]
fn with_active_workspace(
    cx: &mut App,
    update: impl FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
) {
    let Some(window) = cx.active_window() else {
        return;
    };
    // Wait for action dispatch to release the window before updating its workspace.
    cx.defer(move |cx| {
        let _ = window.update(cx, |root, window, cx| {
            if let Ok(root) = root.downcast::<gpui_kit::base::Root>()
                && let Ok(workspace) = root.read(cx).view().clone().downcast::<Workspace>()
            {
                workspace.update(cx, |workspace, cx| update(workspace, window, cx));
            }
        });
    });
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
    file_busy: bool,
    prompting: bool,
    renaming: Option<Entity<InputState>>,
    resize: Option<(f32, f32)>,
    status: String,
    saves: persistence::Saves,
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
            file_busy: false,
            prompting: false,
            renaming: None,
            resize: None,
            status,
            saves: Default::default(),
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
        if primary {
            cx.on_app_quit(|this, cx| this.flush_on_quit(cx)).detach();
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
                    if this.recover || this.saves.closing() {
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

    fn request_close(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompting || self.saves.pending() {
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
            self.save_and_close(window, cx);
        }
    }
}

#[cfg(test)]
mod ui_tests;
