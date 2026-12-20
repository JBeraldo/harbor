mod backup;
mod database;
mod events;
pub(crate) use events::Event;
mod files;
mod persistence;
mod policy;
use harbor_core::session::{Decision, TransactionCommand};
mod session;
mod view;

use crate::{
    Connection, TableSpec, config_dir, console::Console, explorer::Explorer, open_workspace,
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
        QuickOpen,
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
                "cmd-p"
            } else {
                "ctrl-p"
            },
            QuickOpen,
            None,
        ),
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
    cx.on_action(|_: &NewWindow, cx| open_workspace(false, cx));
    cx.on_action(|_: &NewConsole, cx| dispatch(cx, Event::NewConsole(String::new())));
    cx.on_action(|_: &QuickOpen, cx| dispatch(cx, Event::QuickOpen));
    cx.on_action(|_: &OpenSql, cx| dispatch(cx, Event::OpenSql));
    cx.on_action(|_: &SaveSql, cx| dispatch(cx, Event::SaveConsole { save_as: false }));
    cx.on_action(|_: &SaveAs, cx| dispatch(cx, Event::SaveConsole { save_as: true }));
    cx.on_action(|_: &OpenSettings, cx| dispatch(cx, Event::OpenSettings));
    cx.on_action(|_: &CloseTab, cx| dispatch(cx, Event::CloseActiveTab));
    cx.on_action(|_: &CloseWindow, cx| dispatch(cx, Event::CloseWindow));
    cx.on_action(|_: &ShowQueryHistory, cx| dispatch(cx, Event::OpenLibrary(Panel::History)));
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
            MenuItem::action("Open Table or View…", QuickOpen),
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
fn dispatch(cx: &mut App, event: Event) {
    let Some(window) = cx.active_window() else {
        return;
    };
    // Wait for action dispatch to release the window before updating its workspace.
    cx.defer(move |cx| {
        let _ = window.update(cx, |root, window, cx| {
            use gpui_kit::component::WindowExt;
            if window.has_active_dialog(cx)
                && !matches!(event, Event::CloseWindow | Event::CloseActiveTab)
            {
                return;
            }
            if let Ok(root) = root.downcast::<gpui_kit::base::Root>()
                && let Ok(workspace) = root.read(cx).view().clone().downcast::<Workspace>()
            {
                workspace.update(cx, |workspace, cx| workspace.handle(event, window, cx));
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
    // Recovery must outlive the last workspace layout, which may be a different profile.
    waiting_drafts: std::collections::BTreeMap<String, crate::tables::RowDraft>,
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
            waiting_drafts: restored
                .as_mut()
                .map(|s| std::mem::take(&mut s.staged))
                .unwrap_or_default(),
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
            let _ = owner.update(cx, |this, cx| this.handle(Event::CloseWindow, window, cx));
            false
        });
        this
    }

    fn active_tab(&self) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id() == self.active)
    }
    fn busy(&self, cx: &App) -> bool {
        self.activity(cx).busy()
    }
    fn may_switch(&mut self, cx: &mut Context<Self>) -> bool {
        if self.activity(cx).editing {
            self.status = "Finish the current cell edit before switching tabs.".into();
            cx.notify();
            return false;
        }
        !self.prompting
    }
}

#[cfg(test)]
mod ui_tests;
