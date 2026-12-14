mod database;
mod events;
mod files;
mod persistence;
mod policy;
use harbor_core::session::{Decision, TransactionCommand};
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

mod tabs;
use tabs::{CloseTabs, Tab};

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
    recover_rows: bool,
    session_path: Option<PathBuf>,
    pending: Option<Session>,
    database_busy: bool,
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
            recover_rows: restored.as_ref().is_some_and(|s| s.recover_rows),
            recover: restored.as_ref().is_some_and(|s| s.recover),
            session_path: path,
            pending: None,
            database_busy: false,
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
        self.database_busy
            || self.file_busy
            || self.explorer.read(cx).busy()
            || self.tabs.iter().any(|t| t.busy(cx))
    }
    fn may_switch(&mut self, cx: &mut Context<Self>) -> bool {
        if self.editing(cx) {
            self.status = "Finish the current cell edit before switching tabs.".into();
            cx.notify();
            return false;
        }
        !self.prompting
    }
}

#[cfg(test)]
mod ui_tests;
