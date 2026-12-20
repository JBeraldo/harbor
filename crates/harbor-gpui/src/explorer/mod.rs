use gpui_kit::TestSupportExt;
use gpui_kit::component::ActiveTheme;
mod actions;
mod alter;
mod cache;
mod diagram;
mod manager;
mod mermaid;
mod quick_open;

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
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let dir = config_dir();
        let store = ProfileStore::with_legacy(
            dir.join("connections.json"),
            dir.with_file_name("com.example.mysql-client")
                .join("connections.json"),
        );
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search databases, tables and views")
        });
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
            selecting: false,
            collapsed: false,
            catalogs: HashMap::new(),
            hidden: HashSet::new(),
            selected: None,
            pinned: HashSet::new(),
            search_collapsed: HashSet::new(),
        }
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
            let mut profiles = store.list()?;
            profiles.sort_by_key(|profile| profile.id != preferred);
            for profile in profiles {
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

    pub fn select_database(&mut self, database: String, _: &mut Window, cx: &mut Context<Self>) {
        if !self.postgres() {
            self.load(database, true, cx);
        }
    }

    fn load(&mut self, db: String, select: bool, cx: &mut Context<Self>) {
        let Some(conn) = self.connection.as_ref() else {
            return;
        };
        if self.selecting || (self.locked && select) {
            return;
        }
        let catalog = self.catalogs.entry(db.clone()).or_default();
        if catalog.loading && !select {
            return;
        }
        catalog.loading = true;
        catalog.error = None;
        if select {
            catalog.expanded = true;
            self.selecting = true;
            cx.emit(Event::ActivityChanged);
        }
        cx.notify();
        let session = conn.session.clone();
        let task = cx.background_spawn(async move {
            let selection = if select {
                session.select_database(&db).map(|_| ())
            } else {
                Ok(())
            };
            let result = if selection.is_ok() {
                Some(
                    session
                        .explorer_catalog(&db)
                        .map(|objects| (objects.retained_bytes(), objects)),
                )
            } else {
                None
            };
            (session, db, selection, result)
        });
        cx.spawn(async move |this, cx| {
            let (session, db, selection, result) = task.await;
            let _ = this.update(cx, |this, cx| {
                if select {
                    this.selecting = false;
                    cx.emit(Event::ActivityChanged);
                }
                let Some(conn) = this.connection.as_mut() else {
                    return;
                };
                if !Arc::ptr_eq(&conn.session, &session) {
                    return;
                }
                let catalog = this.catalogs.entry(db.clone()).or_default();
                catalog.loading = false;
                if let Err(e) = selection {
                    cx.emit(Event::Message(e.to_string()));
                    cx.notify();
                    return;
                }
                if select {
                    conn.database = Some(db.clone());
                    this.selected = None;
                    cx.emit(Event::Database(Some(db.clone())));
                }
                let Some(result) = result else { return };
                match result {
                    Ok((bytes, objects)) => {
                        catalog.bytes = bytes;
                        catalog.last_used = Some(std::time::Instant::now());
                        catalog.objects = objects;
                        catalog.error = None;
                    }
                    Err(e) => {
                        if catalog.objects.tables.is_empty() {
                            catalog.error = Some(e.to_string());
                        }
                        cx.emit(Event::Message(e.to_string()));
                    }
                }
                this.trim_catalogs(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_search_collapse(&mut self, key: String, cx: &App) -> bool {
        if self.search.read(cx).value().trim().is_empty() {
            return false;
        }
        if !self.search_collapsed.remove(&key) {
            self.search_collapsed.insert(key);
        }
        true
    }

    fn toggle(&mut self, db: &str, cx: &mut Context<Self>) {
        if self.toggle_search_collapse(format!("db:{db}"), cx) {
            cx.notify();
            return;
        }
        if let Some(catalog) = self.catalogs.get_mut(db) {
            catalog.expanded = !catalog.expanded;
            catalog.last_used = Some(std::time::Instant::now());
        } else if !self.selecting {
            self.catalogs.entry(db.into()).or_default().expanded = true;
            self.load(db.into(), false, cx);
        }
        self.trim_catalogs(cx);
        cx.notify();
    }

    fn visibility(&mut self, db: String, visible: bool, cx: &mut Context<Self>) {
        let Some(conn) = self.connection.as_ref() else {
            return;
        };
        if visible {
            self.hidden.remove(&db);
        } else {
            self.hidden.insert(db);
        }
        let path = visibility_path(&conn.profile_id);
        self.trim_catalogs(cx);
        let save = || -> std::io::Result<()> {
            let file = tempfile::NamedTempFile::new_in(config_dir())?;
            serde_json::to_writer(&file, &self.hidden)?;
            file.persist(path)?;
            Ok(())
        };
        if let Err(e) = save() {
            cx.emit(Event::Message(format!(
                "Could not save database visibility: {e}"
            )));
        }
        cx.notify();
    }

    fn postgres(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|c| c.info.engine == DatabaseEngine::Postgres)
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

use harbor_core::{connection::DatabaseEngine, sql::quote_identifier as quote_ident};

fn definition_sql(engine: Option<DatabaseEngine>, db: &str, kind: &str, name: &str) -> String {
    if engine == Some(DatabaseEngine::Postgres) {
        let literal = |s: &str| format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''"));
        let schema = literal(db);
        let name = literal(name);
        if kind == "TRIGGER" {
            return format!(
                "SELECT pg_catalog.pg_get_triggerdef(t.oid) FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_class c ON c.oid=t.tgrelid JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname={schema} AND t.tgname={name} AND NOT t.tgisinternal;"
            );
        }
        let kinds = if kind == "PROCEDURE" {
            "('p')"
        } else {
            "('f','w')"
        };
        return format!(
            "SELECT pg_catalog.pg_get_functiondef(p.oid) FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace WHERE n.nspname={schema} AND p.proname={name} AND p.prokind IN {kinds};"
        );
    }
    if engine == Some(DatabaseEngine::Sqlite) {
        // Only triggers are opened as SQL from SQLite's object groups.
        return format!(
            "SELECT sql FROM main.sqlite_schema WHERE type = 'trigger' AND name = '{}';",
            name.replace('\'', "''")
        );
    }
    format!(
        "SHOW CREATE {kind} {}.{};",
        quote_ident(db),
        quote_ident(name)
    )
}

#[test]
fn sqlite_trigger_names_are_sql_literals() {
    assert_eq!(
        definition_sql(Some(DatabaseEngine::Sqlite), "main", "TRIGGER", "a'b;"),
        "SELECT sql FROM main.sqlite_schema WHERE type = 'trigger' AND name = 'a''b;';"
    );
}

impl Explorer {
    fn table_row(&self, db: &str, name: &str, view: bool, cx: &Context<Self>) -> impl IntoElement {
        let pair = (db.to_owned(), name.to_owned());
        let selected = self.selected.as_ref() == Some(&pair);
        let clicked = pair.clone();
        let keyed = pair.clone();
        let owner = cx.weak_entity();
        let busy = self.locked || self.selecting;
        let mutation_busy = busy
            || !self.connect_allowed
            || self
                .connection
                .as_ref()
                .is_some_and(|c| c.session.read_only());
        let engine = self.connection.as_ref().map(|c| c.info.engine);
        let catalog = &self.catalogs[db];
        let qualifier = catalog.objects.schema.as_deref().unwrap_or(db);
        let select = engine
            .map(|engine| format!("SELECT * FROM {};", engine.qualified_name(qualifier, name)));
        let target_namespace = qualifier.to_owned();
        let pin = (db.to_owned(), qualifier.to_owned(), name.to_owned());
        let pinned = self.pinned.contains(&pin);
        let expanded = catalog.expanded_tables.contains(name);
        let toggle = pair.clone();
        let base = row(cx, SharedString::from(format!("table:{pair:?}")), 3.)
            .test_support()
            .when(selected, |r| {
                r.bg(cx.theme().list_active).text_color(cx.theme().link)
            })
            .child(
                Button::new(SharedString::from(format!("expand-table:{pair:?}")))
                    .small()
                    .ghost()
                    .icon(chevron(expanded))
                    .accessibility_label(format!(
                        "{} {name}",
                        if expanded { "Collapse" } else { "Expand" }
                    ))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(catalog) = this.catalogs.get_mut(&toggle.0) {
                            if !catalog.expanded_tables.remove(&toggle.1) {
                                catalog.expanded_tables.insert(toggle.1.clone());
                            }
                            cx.notify();
                        }
                        cx.stop_propagation();
                    })),
            )
            .child(icon(IconName::Table2).text_color(cx.theme().link))
            .child(div().truncate().child(name.to_owned()))
            .when(pinned && !view, |r| r.child(div().text_xs().child("★")))
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if ev.click_count() >= 2 || matches!(ev, ClickEvent::Keyboard(_)) {
                    this.table(clicked.0.clone(), clicked.1.clone(), false, cx)
                } else {
                    this.selected = Some(clicked.clone());
                    cx.notify();
                }
            }))
            .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, _, cx| {
                if matches!(ev.keystroke.key.as_str(), "enter" | "f4") {
                    this.table(keyed.0.clone(), keyed.1.clone(), false, cx);
                    cx.stop_propagation();
                }
            }))
            .context_menu(move |menu, _, _| {
                let data = pair.clone();
                let ddl = pair.clone();
                let diagram = pair.clone();
                let object = if view {
                    actions::Object::View(target_namespace.clone(), pair.1.clone())
                } else {
                    actions::Object::Table(target_namespace.clone(), pair.1.clone())
                };
                let menu = menu.item(
                    item(
                        &owner,
                        if view {
                            "Open view data"
                        } else {
                            "Open table data"
                        },
                        IconName::Table2,
                        move |this, _, cx| this.table(data.0.clone(), data.1.clone(), false, cx),
                    )
                    .disabled(busy),
                );
                let menu = menu.when_some(select.clone(), |menu, sql| {
                    menu.item(
                        item(
                            &owner,
                            "Open SELECT in SQL console",
                            IconName::SquareTerminal,
                            move |_, _, cx| cx.emit(Event::NewConsole(sql.clone())),
                        )
                        .disabled(busy),
                    )
                });
                let menu = menu
                    .item(
                        item(
                            &owner,
                            if view {
                                "Show view definition"
                            } else {
                                "Show table definition"
                            },
                            IconName::FileCode,
                            move |this, _, cx| this.table(ddl.0.clone(), ddl.1.clone(), true, cx),
                        )
                        .disabled(busy),
                    )
                    .when(!view, |menu| {
                        menu.item(
                            item(
                                &owner,
                                "View table diagram",
                                IconName::Network,
                                move |this, w, cx| {
                                    this.diagram(diagram.0.clone(), Some(diagram.1.clone()), w, cx)
                                },
                            )
                            .disabled(busy),
                        )
                    });
                let pin = pin.clone();
                let menu = menu.when(!view, |menu| {
                    menu.separator().item(item(
                        &owner,
                        if pinned {
                            "Unpin table"
                        } else {
                            "Pin table to top"
                        },
                        if pinned {
                            IconName::StarOff
                        } else {
                            IconName::Star
                        },
                        move |this, _, cx| {
                            if !this.pinned.remove(&pin) {
                                this.pinned.insert(pin.clone());
                            }
                            if let Some(conn) = this.connection.as_ref() {
                                let result = (|| -> std::io::Result<()> {
                                    let file = tempfile::NamedTempFile::new_in(config_dir())?;
                                    serde_json::to_writer(&file, &this.pinned)?;
                                    file.persist(
                                        visibility_path(&conn.profile_id)
                                            .with_extension("pins.json"),
                                    )?;
                                    Ok(())
                                })();
                                if let Err(e) = result {
                                    cx.emit(Event::Message(format!(
                                        "Could not save pinned tables: {e}"
                                    )));
                                }
                            }
                            cx.notify();
                        },
                    ))
                });
                actions::menu(menu, &owner, object, mutation_busy, engine)
            });
        let mut group = v_flex().w_full().child(base);
        if expanded {
            let columns = catalog
                .objects
                .columns
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let triggers = catalog
                .objects
                .triggers
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let indexes = catalog
                .objects
                .indexes
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let constraints = catalog
                .objects
                .constraints
                .get(name)
                .map(Vec::as_slice)
                .unwrap_or_default();
            group = group.child(
                self.table_group(
                    db,
                    name,
                    "Columns",
                    columns
                        .iter()
                        .map(|(n, t)| {
                            (
                                format!("{n}  {t}"),
                                None,
                                actions::Object::Column(qualifier.into(), name.into(), n.clone()),
                            )
                        })
                        .collect(),
                    cx,
                ),
            );

            group = group
                .child(
                    self.table_group(
                        db,
                        name,
                        "Indexes",
                        indexes
                            .iter()
                            .map(|n| {
                                (
                                    n.clone(),
                                    None,
                                    actions::Object::Index(
                                        qualifier.into(),
                                        name.into(),
                                        n.clone(),
                                    ),
                                )
                            })
                            .collect(),
                        cx,
                    ),
                )
                .child(
                    self.table_group(
                        db,
                        name,
                        "Constraints",
                        constraints
                            .iter()
                            .map(|(n, kind)| {
                                (
                                    n.clone(),
                                    None,
                                    actions::Object::Constraint(
                                        qualifier.into(),
                                        name.into(),
                                        n.clone(),
                                        kind.clone(),
                                    ),
                                )
                            })
                            .collect(),
                        cx,
                    ),
                )
                .child(
                    self.table_group(
                        db,
                        name,
                        "Triggers",
                        triggers
                            .iter()
                            .map(|n| {
                                (
                                    n.clone(),
                                    Some(definition_sql(engine, qualifier, "TRIGGER", n)),
                                    actions::Object::Trigger(qualifier.into(), n.clone()),
                                )
                            })
                            .collect(),
                        cx,
                    ),
                );
        }
        group
    }

    fn table_group(
        &self,
        db: &str,
        table: &str,
        label: &'static str,
        items: Vec<(String, Option<String>, actions::Object)>,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let key = (table.to_owned(), label);
        let opened = self.catalogs[db].expanded_table_groups.contains(&key);
        let database = db.to_owned();
        let owner = cx.weak_entity();
        let busy = self.locked
            || self.selecting
            || !self.connect_allowed
            || self
                .connection
                .as_ref()
                .is_some_and(|c| c.session.read_only());
        let item_color = match label {
            "Columns" => cx.theme().link,
            "Indexes" => cx.theme().success,
            "Constraints" => cx.theme().warning,
            "Triggers" => cx.theme().danger,
            _ => cx.theme().muted_foreground,
        };
        let engine = self.connection.as_ref().map(|c| c.info.engine);
        let view = self.catalogs[db]
            .objects
            .views
            .iter()
            .any(|name| name == table);
        v_flex()
            .w_full()
            .child(
                row(
                    cx,
                    SharedString::from(format!("table-group:{db:?}:{table:?}:{label}")),
                    4.,
                )
                .child(chevron(opened))
                .child(icon(IconName::Folder).text_color(cx.theme().link))
                .child(format!("{label}  {}", items.len()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(catalog) = this.catalogs.get_mut(&database) {
                        if !catalog.expanded_table_groups.remove(&key) {
                            catalog.expanded_table_groups.insert(key.clone());
                        }
                        cx.notify();
                    }
                })),
            )
            .when(opened, |group| {
                group.children(
                    items
                        .into_iter()
                        .enumerate()
                        .map(|(index, (name, sql, object))| {
                            let owner = owner.clone();
                            row(
                                cx,
                                SharedString::from(format!(
                                    "table-item:{db:?}:{table:?}:{label}:{index}"
                                )),
                                5.,
                            )
                            .child(
                                icon(if label == "Columns" {
                                    IconName::Columns3
                                } else {
                                    IconName::Table2
                                })
                                .text_color(item_color),
                            )
                            .child(div().truncate().child(name))
                            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                                if (event.click_count() >= 2
                                    || matches!(event, ClickEvent::Keyboard(_)))
                                    && let Some(sql) = &sql
                                {
                                    cx.emit(Event::NewConsole(sql.clone()));
                                }
                            }))
                            .context_menu(move |menu, _, _| {
                                // A view's columns can be copied, but never altered as table columns.
                                let ddl_engine = if view { None } else { engine };
                                actions::menu(menu, &owner, object.clone(), busy, ddl_engine)
                            })
                        }),
                )
            })
    }

    fn database_row(
        &self,
        db: &str,
        is_active: bool,
        filter: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let catalog = self.catalogs.get(db);
        let expanded = if filter.is_empty() {
            catalog.is_some_and(|c| c.expanded)
        } else {
            !self.search_collapsed.contains(&format!("db:{db}"))
        };
        let owner = cx.weak_entity();
        let busy = self.locked || self.selecting;
        let mutation_busy = busy
            || !self.connect_allowed
            || self
                .connection
                .as_ref()
                .is_some_and(|c| c.session.read_only());
        let engine = self.connection.as_ref().map(|c| c.info.engine);
        let postgres = self.postgres();
        let key = db.to_owned();
        let select = db.to_owned();
        let context = db.to_owned();
        let base = h_flex()
            .w_full()
            .flex_shrink_0()
            .pl_3()
            .child(
                Button::new(SharedString::from(format!("toggle:{db}")))
                    .small()
                    .ghost()
                    .accessibility_label(format!(
                        "{} {db}",
                        if expanded { "Collapse" } else { "Expand" }
                    ))
                    .icon(chevron(expanded))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle(&key, cx))),
            )
            .child(
                row(cx, SharedString::from(format!("use:{db}")), 0.)
                    .flex_1()
                    .min_w_0()
                    .child(icon(IconName::Database).text_color(cx.theme().link))
                    .child(div().flex_1().truncate().child(db.to_owned()))
                    .when(is_active, |r| {
                        r.child(div().text_xs().text_color(cx.theme().success).child("SQL"))
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if postgres {
                            this.toggle(&select, cx);
                        } else {
                            this.select_database(select.clone(), w, cx);
                        }
                    }))
                    .context_menu(move |menu, _, _| {
                        let toggle = context.clone();
                        let select = context.clone();
                        let refresh = context.clone();
                        let chart = context.clone();
                        let backup = context.clone();
                        let object = actions::Object::Database(context.clone());
                        let menu = menu.item(item(
                            &owner,
                            if expanded {
                                "Collapse database"
                            } else {
                                "Expand database"
                            },
                            if expanded {
                                IconName::ChevronsDownUp
                            } else {
                                IconName::ChevronsUpDown
                            },
                            move |this, _, cx| this.toggle(&toggle, cx),
                        ));
                        let menu = menu
                            .when(!postgres, |menu| {
                                menu.item(
                                    item(
                                        &owner,
                                        "Use database for SQL",
                                        IconName::Database,
                                        move |this, w, cx| {
                                            this.select_database(select.clone(), w, cx)
                                        },
                                    )
                                    .checked(is_active)
                                    .disabled(busy),
                                )
                            })
                            .item(
                                item(
                                    &owner,
                                    "Refresh database objects",
                                    IconName::RefreshCw,
                                    move |this, _, cx| this.load(refresh.clone(), false, cx),
                                )
                                .disabled(busy),
                            )
                            .separator()
                            .item(
                                item(
                                    &owner,
                                    "View schema diagram",
                                    IconName::Network,
                                    move |this, w, cx| this.diagram(chart.clone(), None, w, cx),
                                )
                                .disabled(busy),
                            )
                            .when(engine.is_some(), |menu| {
                                menu.item(
                                    item(
                                        &owner,
                                        "Back up database…",
                                        IconName::DatabaseBackup,
                                        move |_, _, cx| {
                                            cx.emit(Event::BackupDatabase(backup.clone()))
                                        },
                                    )
                                    .disabled(busy),
                                )
                            });
                        actions::menu(menu, &owner, object, mutation_busy, engine)
                    }),
            );
        let group = v_flex().w_full().flex_shrink_0().child(base);
        if !expanded {
            return group;
        }
        let db_name = db.to_owned();
        let reload = Button::new(SharedString::from(format!("load:{db}")))
            .small()
            .ghost()
            .label(if catalog.is_some() {
                "Retry"
            } else {
                "Load database objects"
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.catalogs.entry(db_name.clone()).or_default().expanded = true;
                this.load(db_name.clone(), false, cx)
            }));
        let Some(catalog) = catalog else {
            return group.child(reload);
        };
        if catalog.loading {
            return group.child(div().pl_8().child("Loading database objects…"));
        }
        if let Some(err) = &catalog.error {
            return group
                .child(
                    div()
                        .pl_8()
                        .text_color(cx.theme().danger)
                        .child(err.clone()),
                )
                .child(reload);
        }
        let group = group.when_some(catalog.objects.schema.as_ref(), |group, schema| {
            group.child(
                div()
                    .pl_8()
                    .text_color(cx.theme().muted_foreground)
                    .child(schema.clone()),
            )
        });
        let opened = if filter.is_empty() {
            !catalog.collapsed_folder
        } else {
            !self.search_collapsed.contains(&format!("tables:{db}"))
        };
        let folder = db.to_owned();
        let group = group.child(
            row(cx, SharedString::from(format!("folder:{db}")), 2.)
                .child(chevron(opened))
                .child(icon(IconName::Folder).text_color(cx.theme().link))
                .child(format!("Tables  {}", catalog.objects.tables.len()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.toggle_search_collapse(format!("tables:{folder}"), cx) {
                        cx.notify();
                        return;
                    }
                    if let Some(node) = this.catalogs.get_mut(&folder) {
                        node.collapsed_folder = !node.collapsed_folder;
                        cx.notify();
                    }
                })),
        );
        let all = filter.is_empty()
            || db.to_lowercase().contains(filter)
            || catalog
                .objects
                .schema
                .as_ref()
                .is_some_and(|schema| schema.to_lowercase().contains(filter));
        let limit = 200 + catalog.extra;
        let mut tables = catalog
            .objects
            .tables
            .iter()
            .filter(|t| all || t.to_lowercase().contains(filter))
            .collect::<Vec<_>>();
        let schema = catalog.objects.schema.as_deref().unwrap_or(db);
        tables.sort_by_key(|name| {
            !self
                .pinned
                .contains(&(db.to_owned(), schema.to_owned(), (*name).to_string()))
        });
        let more = db.to_owned();
        let group = group
            .when(opened, |group| {
                group.children(
                    tables
                        .iter()
                        .take(limit)
                        .map(|t| self.table_row(db, t, false, cx)),
                )
            })
            .when(opened && tables.is_empty(), |group| {
                group.child(
                    div()
                        .pl_10()
                        .child(if all { "No tables" } else { "No tables match" }),
                )
            })
            .when(opened && tables.len() > limit, |group| {
                group.child(
                    row(cx, SharedString::from(format!("more:{db}")), 3.)
                        .child("Show more")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(node) = this.catalogs.get_mut(&more) {
                                node.extra += 200;
                                cx.notify();
                            }
                        })),
                )
            });
        let views_opened = if filter.is_empty() {
            !catalog.collapsed_views
        } else {
            !self.search_collapsed.contains(&format!("views:{db}"))
        };
        let folder = db.to_owned();
        let views = catalog
            .objects
            .views
            .iter()
            .filter(|name| all || name.to_lowercase().contains(filter))
            .take(limit + 1)
            .collect::<Vec<_>>();
        let more_views = db.to_owned();
        let mut triggers: Vec<String> = catalog
            .objects
            .triggers
            .values()
            .flatten()
            .cloned()
            .collect();
        if postgres {
            triggers.sort();
            triggers.dedup();
        }
        let mysql = engine.is_some_and(DatabaseEngine::is_mysql_family);
        let group = group
            .child(
                row(cx, SharedString::from(format!("views:{db}")), 2.)
                    .child(chevron(views_opened))
                    .child(icon(IconName::Folder).text_color(cx.theme().link))
                    .child(format!("Views  {}", catalog.objects.views.len()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.toggle_search_collapse(format!("views:{folder}"), cx) {
                            cx.notify();
                            return;
                        }
                        if let Some(node) = this.catalogs.get_mut(&folder) {
                            node.collapsed_views = !node.collapsed_views;
                            cx.notify();
                        }
                    })),
            )
            .when(views_opened, |group| {
                group.children(
                    views
                        .iter()
                        .take(limit)
                        .map(|name| self.table_row(db, name, true, cx)),
                )
            })
            .when(views_opened && views.is_empty(), |group| {
                group.child(
                    div()
                        .pl_10()
                        .child(if all { "No views" } else { "No views match" }),
                )
            })
            .when(views_opened && views.len() > limit, |group| {
                group.child(
                    row(cx, SharedString::from(format!("more-views:{db}")), 3.)
                        .child("Show more")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(node) = this.catalogs.get_mut(&more_views) {
                                node.extra += 200;
                                cx.notify();
                            }
                        })),
                )
            });
        let group =
            group.child(self.object_group(db, "Triggers", "TRIGGER", &triggers, filter, cx));
        if !mysql && !postgres {
            return group;
        }
        group
            .child(self.object_group(
                db,
                "Functions",
                "FUNCTION",
                &catalog.objects.functions,
                filter,
                cx,
            ))
            .child(self.object_group(
                db,
                "Procedures",
                "PROCEDURE",
                &catalog.objects.procedures,
                filter,
                cx,
            ))
            .when(mysql, |g| {
                g.child(self.object_group(
                    db,
                    "Events",
                    "EVENT",
                    &catalog.objects.events,
                    filter,
                    cx,
                ))
            })
    }

    fn object_group(
        &self,
        db: &str,
        label: &'static str,
        kind: &'static str,
        items: &[String],
        filter: &str,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let opened = if filter.is_empty() {
            self.catalogs[db].expanded_objects.contains(label)
        } else {
            !self
                .search_collapsed
                .contains(&format!("group:{db}:{label}"))
        };
        let database = db.to_owned();
        let all = filter.is_empty() || db.to_lowercase().contains(filter);
        let owner = cx.weak_entity();
        let busy = self.locked
            || self.selecting
            || !self.connect_allowed
            || self
                .connection
                .as_ref()
                .is_some_and(|c| c.session.read_only());
        let item_color = match kind {
            "TRIGGER" => cx.theme().danger,
            "FUNCTION" => cx.theme().success,
            "PROCEDURE" => cx.theme().warning,
            _ => cx.theme().link,
        };
        let engine = self.connection.as_ref().map(|c| c.info.engine);
        v_flex()
            .w_full()
            .child(
                row(
                    cx,
                    SharedString::from(format!("object-group:{db:?}:{label}")),
                    2.,
                )
                .child(chevron(opened))
                .child(icon(IconName::Folder).text_color(cx.theme().link))
                .child(format!("{label}  {}", items.len()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.toggle_search_collapse(format!("group:{database}:{label}"), cx) {
                        cx.notify();
                        return;
                    }
                    if let Some(catalog) = this.catalogs.get_mut(&database) {
                        if !catalog.expanded_objects.remove(label) {
                            catalog.expanded_objects.insert(label);
                        }
                        cx.notify();
                    }
                })),
            )
            .when(opened, |group| {
                group.children(
                    items
                        .iter()
                        .filter(|name| all || name.to_lowercase().contains(filter))
                        .map(|name| {
                            let owner = owner.clone();
                            let object = match kind {
                                "TRIGGER" => actions::Object::Trigger(db.to_owned(), name.clone()),
                                "FUNCTION" => {
                                    actions::Object::Function(db.to_owned(), name.clone())
                                }
                                "PROCEDURE" => {
                                    actions::Object::Procedure(db.to_owned(), name.clone())
                                }
                                _ => actions::Object::Event(db.to_owned(), name.clone()),
                            };
                            let sql = definition_sql(
                                engine,
                                self.catalogs[db].objects.schema.as_deref().unwrap_or(db),
                                kind,
                                name,
                            );
                            row(
                                cx,
                                SharedString::from(format!("object:{db:?}:{kind}:{name:?}")),
                                3.,
                            )
                            .child(icon(IconName::Table2).text_color(item_color))
                            .child(div().truncate().child(name.clone()))
                            .on_click(cx.listener(move |_, event: &ClickEvent, _, cx| {
                                if event.click_count() >= 2
                                    || matches!(event, ClickEvent::Keyboard(_))
                                {
                                    cx.emit(Event::NewConsole(sql.clone()));
                                }
                            }))
                            .context_menu(move |menu, _, _| {
                                actions::menu(menu, &owner, object.clone(), busy, engine)
                            })
                        }),
                )
            })
    }

    fn tree(&self, connection: &Connection, cx: &Context<Self>) -> impl IntoElement {
        let owner = cx.weak_entity();
        let filter = self.search.read(cx).value().trim().to_lowercase();
        let show = if filter.is_empty() {
            !self.collapsed
        } else {
            !self.search_collapsed.contains("root")
        };
        let active = connection.database.clone();
        let busy = self.locked || self.selecting;
        let databases = connection.info.databases.clone();
        let hidden = self.hidden.clone();
        let count = databases.iter().filter(|db| !hidden.contains(*db)).count();
        let source = row(cx, "source", 0.)
            .child(chevron(show))
            .child(icon(IconName::Database))
            .child(div().truncate().child(connection.info.profile_name.clone()))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.toggle_search_collapse("root".into(), cx) {
                    cx.notify();
                    return;
                }
                this.collapsed = !this.collapsed;
                cx.notify()
            }))
            .context_menu(move |menu, window, cx| {
                let active = active.clone();
                let unavailable = active.is_none() || busy;
                let databases = databases.clone();
                let target = owner.clone();
                action_menu(menu)
                    .accessibility_label("Connection actions")
                    .item(
                        item(
                            &owner,
                            "New SQL console",
                            IconName::SquarePen,
                            |_, _, cx| cx.emit(Event::NewConsole(String::new())),
                        )
                        .action(Box::new(crate::workspace::NewConsole)),
                    )
                    .item(
                        item(
                            &owner,
                            "Refresh database objects",
                            IconName::RefreshCw,
                            move |this, _, cx| {
                                if let Some(db) = &active {
                                    this.load(db.clone(), false, cx)
                                }
                            },
                        )
                        .disabled(unavailable),
                    )
                    .separator()
                    .submenu_with_icon(
                        Some(IconName::Database.into()),
                        format!("Visible databases ({count}/{})", databases.len()),
                        window,
                        cx,
                        move |menu, _, menu_cx| {
                            let mut menu = choice_menu(menu);
                            let submenu = menu_cx.weak_entity();
                            for db in &databases {
                                menu = menu.item(visibility_item(&target, &submenu, db.clone()));
                            }
                            menu
                        },
                    )
                    .item(item(
                        &owner,
                        "Connections…",
                        IconName::Server,
                        |_, _, cx| cx.emit(Event::Manage),
                    ))
                    .separator()
                    .item(
                        item(&owner, "Disconnect", IconName::Power, |_, _, cx| {
                            cx.emit(Event::RequestDisconnect)
                        })
                        .disabled(busy),
                    )
            });
        let databases = &connection.info.databases;
        let visible = databases
            .iter()
            .filter(|name| !self.hidden.contains(*name))
            .collect::<Vec<_>>();
        let matches = visible
            .into_iter()
            .filter(|db| {
                filter.is_empty()
                    || db.to_lowercase().contains(&filter)
                    || self.catalogs.get(*db).is_some_and(|c| {
                        c.objects
                            .schema
                            .as_ref()
                            .is_some_and(|schema| schema.to_lowercase().contains(&filter))
                            || c.objects
                                .tables
                                .iter()
                                .chain(&c.objects.views)
                                .chain(&c.objects.functions)
                                .chain(&c.objects.procedures)
                                .chain(&c.objects.events)
                                .chain(c.objects.triggers.values().flatten())
                                .any(|t| t.to_lowercase().contains(&filter))
                    })
            })
            .collect::<Vec<_>>();
        v_flex().flex_1().min_h_0().child(
            v_flex()
                .id("database-tree")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(source)
                .when(show, |root| {
                    root.children(matches.iter().map(|db| {
                        self.database_row(
                            db,
                            connection.database.as_ref() == Some(*db),
                            &filter,
                            cx,
                        )
                    }))
                    .when(matches.is_empty(), |root| {
                        root.child(div().px_3().child(if filter.is_empty() {
                            "No databases available."
                        } else {
                            "No loaded objects match."
                        }))
                    })
                }),
        )
    }
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let context = panel.clone();
        let active = self.connection.as_ref().and_then(|c| c.database.clone());
        let busy = self.locked || self.selecting;
        v_flex()
            .size_full()
            .text_size(px(13.))
            .overflow_hidden()
            .child(
                h_flex()
                    .flex_none()
                    .gap_1()
                    .pr_1()
                    .child(crate::components::section("Databases", cx))
                    .child(div().flex_1())
                    .when(self.connection.as_ref().is_some(), |bar| {
                        bar.child(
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
    }
}
