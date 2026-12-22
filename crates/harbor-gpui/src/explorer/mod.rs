mod catalog;
use gpui_kit::TestSupportExt;
use gpui_kit::component::ActiveTheme;
mod actions;
mod alter;
mod cache;
mod diagram;
mod manager;
mod mermaid;
mod quick_open;
mod tree;

use crate::{
    Connection, Event,
    components::{action_menu, choice_menu},
    config_dir,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    Disableable, Sizable, WindowExt,
    button::*,
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::{
    App, AppContext, Bounds, ClickEvent, Context, Div, ElementId, Entity, EventEmitter,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, Pixels, Point, ScrollEvent,
    SharedString, Stateful, WeakEntity, Window, canvas, div, prelude::*, px, relative,
};
use harbor_core::{profiles::ProfileStore, session::DatabaseSession};

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

#[derive(Default)]
struct Catalog {
    bytes: usize,
    last_used: Option<std::time::Instant>,
    objects: harbor_core::session::ExplorerCatalog,
    expanded_objects: HashSet<&'static str>,
    expanded_tables: HashSet<String>,
    expanded_table_groups: HashSet<(String, &'static str)>,
    collapsed_views: bool,
    error: Option<String>,
    loading: bool,
    expanded: bool,
    collapsed_folder: bool,
    extra: usize,
}

/// The saved-profile lookup and login are separate asynchronous steps.
/// A manual choice invalidates both, including a late startup callback.
enum ConnectionState {
    Pending,
    FindingProfile,
    Connecting,
    Connected(Connection),
    Disconnected,
    Failed,
}

impl ConnectionState {
    fn as_ref(&self) -> Option<&Connection> {
        if let Self::Connected(c) = self {
            Some(c)
        } else {
            None
        }
    }
    fn as_mut(&mut self) -> Option<&mut Connection> {
        if let Self::Connected(c) = self {
            Some(c)
        } else {
            None
        }
    }
    fn cancel_startup(&mut self) {
        if matches!(
            self,
            Self::Pending | Self::FindingProfile | Self::Connecting
        ) {
            *self = Self::Disconnected;
        }
    }
}

#[test]
fn manual_choice_invalidates_all_startup_steps() {
    use ConnectionState::*;
    for mut state in [Pending, FindingProfile, Connecting] {
        state.cancel_startup();
        assert!(matches!(state, Disconnected));
    }
}

pub struct Explorer {
    store: ProfileStore,
    connection: ConnectionState,
    preferred: String,
    locked: bool,
    connect_allowed: bool,
    mutations_allowed: bool,
    heading: Option<String>,
    embedded: bool,
    selecting: bool,
    search: Entity<InputState>,
    collapsed: bool,
    catalogs: HashMap<String, Catalog>,
    hidden: HashSet<String>,
    selected: Option<(String, String)>,
    pinned: HashSet<(String, String, String)>,
    search_collapsed: HashSet<String>,
}

impl EventEmitter<Event> for Explorer {}

fn connect(
    store: &ProfileStore,
    profile_id: String,
    password: Option<String>,
) -> Result<Connection, String> {
    let (session, info) =
        DatabaseSession::connect(store, &profile_id, password).map_err(|e| e.to_string())?;
    Ok(Connection {
        database: info.selected_database.clone(),
        info: Arc::new(info),
        session: Arc::new(session),
        profile_id,
    })
}

fn visibility_path(id: &str) -> PathBuf {
    // IDs can originate in imported profiles, never use them as path components.
    let name: String = id.bytes().map(|b| format!("{b:02x}")).collect();
    config_dir().join(format!("explorer-{name}.json"))
}

impl Explorer {
    #[cfg(test)]
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search databases, tables and views")
        });
        Self::with_search(search, false, window, cx)
    }

    pub(crate) fn with_search(
        search: Entity<InputState>,
        embedded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let dir = config_dir();
        let store = ProfileStore::with_legacy(
            dir.join("connections.json"),
            dir.with_file_name("com.example.mysql-client")
                .join("connections.json"),
        );
        cx.subscribe(&search, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                if this.search.read(cx).value().trim().is_empty() {
                    this.search_collapsed.clear();
                }
                this.trim_catalogs(cx);
                cx.notify()
            }
        })
        .detach();
        cx.defer_in(window, |this, _, cx| this.startup(cx));
        Self {
            store,
            search,
            connection: ConnectionState::Pending,
            preferred: String::new(),
            locked: false,
            connect_allowed: true,
            mutations_allowed: true,
            heading: None,
            embedded,
            selecting: false,
            collapsed: false,
            catalogs: HashMap::new(),
            hidden: HashSet::new(),
            selected: None,
            pinned: HashSet::new(),
            search_collapsed: HashSet::new(),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_store(&mut self, store: ProfileStore) {
        self.store = store;
    }

    pub fn prefer_profile(&mut self, id: String) {
        self.preferred = id;
    }
    pub fn skip_startup(&mut self) {
        self.connection.cancel_startup();
    }
    pub fn busy(&self) -> bool {
        self.selecting
    }
    pub fn set_locked(&mut self, locked: bool, cx: &mut Context<Self>) {
        if self.locked != locked {
            self.locked = locked;
            if locked {
                self.skip_startup();
            }
            cx.notify();
        }
    }

    pub fn set_heading(&mut self, heading: Option<String>, cx: &mut Context<Self>) {
        if self.heading != heading {
            self.heading = heading;
            cx.notify();
        }
    }

    pub fn set_mutations_allowed(&mut self, allowed: bool, cx: &mut Context<Self>) {
        if self.mutations_allowed != allowed {
            self.mutations_allowed = allowed;
            cx.notify();
        }
    }

    pub fn set_connect_allowed(&mut self, allowed: bool, cx: &mut Context<Self>) {
        if self.connect_allowed != allowed {
            self.connect_allowed = allowed;
            cx.notify();
        }
    }

    fn startup(&mut self, cx: &mut Context<Self>) {
        if self.locked || !matches!(self.connection, ConnectionState::Pending) {
            return;
        }
        self.connection = ConnectionState::FindingProfile;
        let preferred = self.preferred.clone();
        let store = self.store.clone();
        let candidates = cx.background_spawn(async move {
            for profile in store.list()? {
                // A restored console must never silently attach to another profile.
                if !preferred.is_empty() && profile.id != preferred {
                    continue;
                }
                // Only an explicit Connect should create a missing SQLite file.
                let available = if profile.backend.uses_password() {
                    store.has_password(&profile.id)?
                } else {
                    profile.sqlite_path == ":memory:"
                        || std::path::Path::new(&profile.sqlite_path).is_file()
                };
                if available {
                    return Ok(Some(profile.id));
                }
            }
            Ok::<_, String>(None)
        });
        cx.spawn(async move |this, cx| {
            let id = candidates.await;
            let _ = this.update(cx, |this, cx| {
                if this.locked || !matches!(this.connection, ConnectionState::FindingProfile) {
                    return;
                }
                let id = match id {
                    Ok(Some(id)) => id,
                    Ok(None) => return this.skip_startup(),
                    Err(err) => {
                        this.connection = ConnectionState::Failed;
                        cx.emit(Event::Message(format!(
                            "Could not check saved connections: {err}"
                        )));
                        return;
                    }
                };
                let store = this.store.clone();
                this.connection = ConnectionState::Connecting;
                let job = cx.background_spawn(async move { connect(&store, id, None) });
                cx.spawn(async move |this, cx| {
                    let result = job.await;
                    let _ = this.update(cx, |this, cx| {
                        if matches!(this.connection, ConnectionState::Connecting) && !this.locked {
                            match result {
                                Ok(connection) => this.connected(connection, cx),
                                Err(err) => {
                                    this.connection = ConnectionState::Failed;
                                    cx.emit(Event::Message(format!("Could not connect: {err}")))
                                }
                            }
                        }
                    });
                })
                .detach();
            });
        })
        .detach();
    }

    pub fn manage(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.skip_startup();
        let store = self.store.clone();
        let owner = cx.weak_entity();
        let manager = cx.new(|cx| manager::Manager::new(store, owner, window, cx));
        crate::components::open_dialog(
            window,
            cx,
            "Connection Manager",
            gpui_kit::assets::IconName::Server,
            px(870.),
            move |dialog, _, _| {
                let handle = manager.clone();
                dialog
                    .overlay_closable(false)
                    .on_ok(|_, _, _| false)
                    .on_cancel(move |_, window, cx| {
                        handle.update(cx, |view, cx| view.request_close(window, cx));
                        false
                    })
                    .child(manager.clone())
            },
        );
    }

    pub(crate) fn connected(&mut self, connection: Connection, cx: &mut Context<Self>) {
        self.catalogs.clear();
        self.selected = None;
        self.collapsed = false;
        self.hidden = std::fs::read(visibility_path(&connection.profile_id))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        self.pinned =
            std::fs::read(visibility_path(&connection.profile_id).with_extension("pins.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
        self.search_collapsed.clear();
        self.connection = ConnectionState::Connected(connection.clone());
        self.set_database(connection.database.clone(), cx);
        cx.emit(Event::Connected(connection));
        cx.notify();
    }

    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.skip_startup();
        if self.selecting || self.locked {
            return;
        }
        self.connection = ConnectionState::Disconnected;
        self.catalogs.clear();
        self.selected = None;
        cx.emit(Event::Disconnected);
        cx.notify();
    }

    pub fn set_database(&mut self, database: Option<String>, cx: &mut Context<Self>) {
        if let Some(connection) = self.connection.as_mut() {
            connection.database = database.clone();
            if let Some(db) = database
                && !self.catalogs.contains_key(&db)
            {
                self.catalogs.entry(db.clone()).or_default().expanded = true;
                self.load(db, false, cx);
            }
            self.trim_catalogs(cx);
            cx.notify();
        }
    }

    fn diagram(
        &self,
        db: String,
        table: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.locked || self.selecting {
            return;
        }
        let Some(connection) = self.connection.as_ref().cloned() else {
            return;
        };
        let schema = self
            .catalogs
            .get(&db)
            .and_then(|c| c.objects.schema.clone());
        diagram::open(connection, db, schema, table, window, cx);
    }

    fn table(&mut self, database: String, table: String, ddl: bool, cx: &mut Context<Self>) {
        if self.locked || self.selecting {
            return;
        }
        let Some(catalog) = self.catalogs.get(&database) else {
            return;
        };
        let schema = catalog.objects.schema.clone();
        let view = catalog.objects.views.contains(&table);
        self.selected = Some((database.clone(), table.clone()));
        cx.emit(Event::OpenTable(crate::TableSpec {
            database,
            schema,
            table,
            view,
            ddl,
            ..Default::default()
        }));
        cx.notify();
    }
}

fn item(
    owner: &WeakEntity<Explorer>,
    label: impl Into<SharedString>,
    icon: IconName,
    action: impl Fn(&mut Explorer, &mut Window, &mut Context<Explorer>) + Clone + 'static,
) -> PopupMenuItem {
    let target = owner.clone();
    PopupMenuItem::new(label)
        .icon(icon)
        .on_click(move |_, window, cx| {
            // Dismiss the menu before a new dialog records where to return focus.
            let target = target.clone();
            let action = action.clone();
            window.defer(cx, move |window, cx| {
                let _ = target.update(cx, |this, cx| action(this, window, cx));
            });
        })
}

fn panel_menu(menu: PopupMenu, owner: &WeakEntity<Explorer>) -> PopupMenu {
    action_menu(menu)
        .accessibility_label("Explorer options")
        .item(item(owner, "Dock left", IconName::PanelLeft, |_, _, cx| {
            cx.emit(Event::DockRight(false))
        }))
        .item(item(
            owner,
            "Dock right",
            IconName::PanelRight,
            |_, _, cx| cx.emit(Event::DockRight(true)),
        ))
        .separator()
        .item(item(
            owner,
            "Hide explorer",
            IconName::EyeOff,
            |_, _, cx| cx.emit(Event::HideExplorer),
        ))
}

fn visibility_item(
    owner: &WeakEntity<Explorer>,
    submenu: &WeakEntity<PopupMenu>,
    name: String,
) -> PopupMenuItem {
    let explorer = owner.clone();
    let submenu = submenu.clone();
    let label = name.clone();
    let target = owner.clone();
    PopupMenuItem::element(move |_, cx| {
        let visible = explorer
            .upgrade()
            .is_some_and(|owner| !owner.read(cx).hidden.contains(&label));
        let explorer = explorer.clone();
        let name = label.clone();
        let submenu = submenu.clone();
        Checkbox::new(SharedString::from(format!("database-visibility:{name}")))
            .small()
            .w_full()
            .label(name.clone())
            .checked(visible)
            .on_click(move |checked, _, cx| {
                // Keep the submenu open for consecutive pointer toggles.
                cx.stop_propagation();
                let _ = explorer.update(cx, |this, cx| this.visibility(name.clone(), *checked, cx));
                let _ = submenu.update(cx, |_, cx| cx.notify());
            })
    })
    .accessibility_label(name.clone())
    .on_click(move |_, _, cx| {
        // Enter activates the enclosing menu item rather than the checkbox.
        let _ = target.update(cx, |this, cx| {
            this.visibility(name.clone(), this.hidden.contains(&name), cx)
        });
    })
}

use crate::components::small_icon as tool;

fn row(cx: &App, id: impl Into<ElementId>, depth: f32) -> Stateful<Div> {
    h_flex()
        .id(id)
        .w_full()
        .h(px(30.))
        .px_1()
        .pl(px(6. + depth * 20.))
        .gap_1()
        .flex_shrink_0()
        .rounded(px(9.))
        .cursor_pointer()
        .hover(|s| s.bg(cx.theme().list_hover))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.bg(cx.theme().list_active))
}

fn icon(name: IconName) -> gpui_kit::component::Icon {
    gpui_kit::component::Icon::new(name).small()
}

fn chevron(show: bool) -> gpui_kit::component::Icon {
    icon(if show {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
}

use harbor_core::connection::DatabaseEngine;

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let context = panel.clone();
        let active = self.connection.as_ref().and_then(|c| c.database.clone());
        let busy = self.locked || self.selecting;
        if self.embedded {
            return v_flex()
                .w_full()
                .text_size(px(13.))
                .map(|root| match self.connection.as_ref() {
                    Some(connection) => root.child(self.tree(connection, cx)),
                    None => root.child(
                        Button::new("open-connections")
                            .ghost()
                            .w_full()
                            .justify_start()
                            .label(
                                self.heading
                                    .clone()
                                    .filter(|name| name != "Offline")
                                    .unwrap_or_else(|| "Connect…".into()),
                            )
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Manage))),
                    ),
                })
                .into_any_element();
        }
        v_flex()
            .size_full()
            .text_size(px(13.))
            .overflow_hidden()
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .pr_1()
                    .child(
                        div()
                            .pl_2()
                            .py_1()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if self.heading.is_some() {
                                cx.theme().foreground
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(self.heading.clone().unwrap_or_else(|| "Databases".into())),
                    )
                    .when(self.connection.as_ref().is_some(), |bar| {
                        bar.child(
                            tool(
                                "source-console",
                                "New SQL console on this connection",
                                IconName::SquarePen,
                            )
                            .on_click(
                                cx.listener(|_, _, _, cx| {
                                    cx.emit(Event::NewConsole(String::new()))
                                }),
                            ),
                        )
                        .child(
                            tool("refresh", "Refresh database objects", IconName::RefreshCw)
                                .disabled(busy || active.is_none())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(db) = &active {
                                        this.load(db.clone(), false, cx)
                                    }
                                })),
                        )
                        .child(
                            tool("disconnect", "Disconnect", IconName::Power)
                                .disabled(busy)
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(Event::RequestDisconnect)),
                                ),
                        )
                    })
                    .child(
                        tool("sidebar-options", "Sidebar options", IconName::Ellipsis)
                            .dropdown_menu(move |menu, _, _| panel_menu(menu, &panel)),
                    ),
            )
            .map(|root| match self.connection.as_ref() {
                Some(connection) => root
                    .child(
                        div().py_2().child(
                            Input::new(&self.search)
                                .prefix(
                                    icon(IconName::Search).text_color(cx.theme().muted_foreground),
                                )
                                .cleanable(true)
                                .aria_label("Find database, table or view"),
                        ),
                    )
                    .child(self.tree(connection, cx)),
                None => root.child(
                    crate::components::sidebar_item(
                        "open-connections",
                        "Add connection",
                        IconName::DatabasePlus,
                        cx,
                    )
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Manage))),
                ),
            })
            .context_menu(move |menu, _, _| panel_menu(menu, &context))
            .into_any_element()
    }
}
