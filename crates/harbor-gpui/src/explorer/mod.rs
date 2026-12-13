use gpui_kit::component::ActiveTheme;
mod diagram;
mod manager;
mod mermaid;

use crate::{Connection, Event, config_dir};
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
use harbor_core::{profiles::ProfileStore, workspace_state::DatabaseSession};
use mysql::prelude::Queryable;
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

#[derive(Default)]
struct Catalog {
    tables: Vec<String>,
    error: Option<String>,
    loading: bool,
    expanded: bool,
    collapsed_folder: bool,
    extra: usize,
}

pub struct Explorer {
    store: ProfileStore,
    connection: Option<Connection>,
    startup: bool,
    preferred: String,
    locked: bool,
    connect_allowed: bool,
    selecting: bool,
    search: Entity<InputState>,
    selector: bool,
    collapsed: bool,
    catalogs: HashMap<String, Catalog>,
    hidden: HashSet<String>,
    selected: Option<(String, String)>,
}

impl EventEmitter<Event> for Explorer {}

fn connect(
    store: &ProfileStore,
    profile_id: String,
    password: Option<String>,
) -> Result<Connection, String> {
    let (session, info) = DatabaseSession::connect(store, &profile_id, password)?;
    Ok(Connection {
        database: info.selected_database.clone(),
        info: Arc::new(info),
        session: Arc::new(session),
        queries: Arc::default(),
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
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search databases and tables"));
        cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify()
            }
        })
        .detach();
        cx.defer_in(window, |this, _, cx| this.startup(cx));
        Self {
            store,
            search,
            connection: None,
            preferred: String::new(),
            startup: true,
            locked: false,
            connect_allowed: true,
            selecting: false,
            selector: false,
            collapsed: false,
            catalogs: HashMap::new(),
            hidden: HashSet::new(),
            selected: None,
        }
    }

    pub fn prefer_profile(&mut self, id: String) {
        self.preferred = id;
    }
    pub fn skip_startup(&mut self) {
        self.startup = false;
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
        if !self.startup || self.locked {
            return;
        }
        let preferred = self.preferred.clone();
        let store = self.store.clone();
        let candidates = cx.background_spawn(async move {
            let mut profiles = store.list()?;
            profiles.sort_by_key(|profile| profile.id != preferred);
            for profile in profiles {
                if store.has_password(&profile.id)? {
                    return Ok(Some(profile.id));
                }
            }
            Ok::<_, String>(None)
        });
        cx.spawn(async move |this, cx| {
            let id = candidates.await;
            let _ = this.update(cx, |this, cx| {
                if !this.startup || this.locked {
                    return;
                }
                let id = match id {
                    Ok(Some(id)) => id,
                    Ok(None) => return,
                    Err(err) => {
                        cx.emit(Event::Message(format!(
                            "Could not check saved connections: {err}"
                        )));
                        return;
                    }
                };
                let store = this.store.clone();
                let job = cx.background_spawn(async move { connect(&store, id, None) });
                cx.spawn(async move |this, cx| {
                    let result = job.await;
                    let _ = this.update(cx, |this, cx| {
                        if this.startup && !this.locked {
                            this.skip_startup();
                            match result {
                                Ok(connection) => this.connected(connection, cx),
                                Err(err) => {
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
        window.open_dialog(cx, move |dialog, _, _| {
            let handle = manager.clone();
            dialog
                .title("Connection Manager")
                .entrance(gpui_kit::component::dialog::DialogEntrance::FadeSlide)
                .width(px(870.))
                .centered()
                .overlay_closable(false)
                .on_ok(|_, _, _| false)
                .on_cancel(move |_, window, cx| {
                    handle.update(cx, |view, cx| view.request_close(window, cx));
                    false
                })
                .child(manager.clone())
        });
    }

    fn connected(&mut self, connection: Connection, cx: &mut Context<Self>) {
        self.catalogs.clear();
        self.selected = None;
        self.selector = false;
        self.collapsed = false;
        self.hidden = std::fs::read(visibility_path(&connection.profile_id))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        self.connection = Some(connection.clone());
        self.set_database(connection.database.clone(), cx);
        cx.emit(Event::Connected(connection));
        cx.notify();
    }

    pub fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.skip_startup();
        if self.selecting || self.locked {
            return;
        }
        self.connection = None;
        self.catalogs.clear();
        self.selected = None;
        cx.emit(Event::Disconnected);
        cx.notify();
    }

    pub fn set_database(&mut self, database: Option<String>, cx: &mut Context<Self>) {
        if let Some(connection) = &mut self.connection {
            connection.database = database.clone();
            if let Some(db) = database
                && !self.catalogs.contains_key(&db)
            {
                self.catalogs.entry(db.clone()).or_default().expanded = true;
                self.load(db, false, cx);
            }
            cx.notify();
        }
    }

    pub fn select_database(&mut self, database: String, _: &mut Window, cx: &mut Context<Self>) {
        self.load(database, true, cx);
    }

    fn load(&mut self, db: String, select: bool, cx: &mut Context<Self>) {
        let Some(conn) = &self.connection else { return };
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
            cx.emit(Event::Changed);
        }
        cx.notify();
        let session = conn.session.clone();
        let task = cx.background_spawn(async move {
            let result = session.lock_connection().and_then(|mut live|{
                if select {
                    harbor_core::database::load_tables(&mut live.conn,&db)
                } else {
                    live.conn.exec("SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME",(&db,)).map_err(|e|e.to_string())
                }
            });
            (session,db,result)
        });
        cx.spawn(async move |this, cx| {
            let (session, db, result) = task.await;
            let _ = this.update(cx, |this, cx| {
                if select {
                    this.selecting = false;
                    cx.emit(Event::Changed);
                }
                let Some(conn) = &mut this.connection else {
                    return;
                };
                if !Arc::ptr_eq(&conn.session, &session) {
                    return;
                }
                let catalog = this.catalogs.entry(db.clone()).or_default();
                catalog.loading = false;
                match result {
                    Ok(tables) => {
                        catalog.tables = tables;
                        catalog.error = None;
                        if select {
                            conn.database = Some(db.clone());
                            this.selected = None;
                            cx.emit(Event::Database(Some(db)));
                        }
                    }
                    Err(e) => {
                        if catalog.tables.is_empty() {
                            catalog.error = Some(e.clone());
                        }
                        if select {
                            cx.emit(Event::DatabaseFailed);
                        }
                        cx.emit(Event::Message(e));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle(&mut self, db: &str, cx: &mut Context<Self>) {
        if let Some(catalog) = self.catalogs.get_mut(db) {
            catalog.expanded = !catalog.expanded;
        } else if !self.selecting {
            self.catalogs.entry(db.into()).or_default().expanded = true;
            self.load(db.into(), false, cx);
        }
        cx.notify();
    }

    fn visibility(&mut self, db: String, visible: bool, cx: &mut Context<Self>) {
        let Some(conn) = &self.connection else { return };
        if visible {
            self.hidden.remove(&db);
        } else {
            self.hidden.insert(db);
        }
        let path = visibility_path(&conn.profile_id);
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
        let Some(connection) = self.connection.clone() else {
            return;
        };
        diagram::open(connection, db, table, window, cx);
    }

    fn table(&mut self, database: String, table: String, ddl: bool, cx: &mut Context<Self>) {
        if self.locked || self.selecting {
            return;
        }
        self.selected = Some((database.clone(), table.clone()));
        cx.emit(Event::OpenTable {
            database,
            table,
            ddl,
        });
        cx.notify();
    }
}

fn item(
    owner: &WeakEntity<Explorer>,
    label: &'static str,
    action: impl Fn(&mut Explorer, &mut Window, &mut Context<Explorer>) + 'static,
) -> PopupMenuItem {
    let target = owner.clone();
    PopupMenuItem::new(label).on_click(move |_, window, cx| {
        let _ = target.update(cx, |this, cx| action(this, window, cx));
    })
}

fn panel_menu(menu: PopupMenu, owner: &WeakEntity<Explorer>) -> PopupMenu {
    menu.item(item(owner, "Dock on the left", |_, _, cx| {
        cx.emit(Event::DockRight(false))
    }))
    .item(item(owner, "Dock on the right", |_, _, cx| {
        cx.emit(Event::DockRight(true))
    }))
    .item(item(owner, "Hide Database Explorer", |_, _, cx| {
        cx.emit(Event::HideExplorer)
    }))
}

fn tool(id: &'static str, label: &'static str, icon: gpui_kit::assets::IconName) -> Button {
    Button::new(id)
        .small()
        .ghost()
        .icon(gpui_kit::component::Icon::new(icon))
        .tooltip(label)
        .accessibility_label(label)
}

fn row(cx: &App, id: impl Into<ElementId>, depth: f32) -> Stateful<Div> {
    h_flex()
        .id(id)
        .w_full()
        .h(px(30.))
        .px_1()
        .pl(px(6. + depth * 12.))
        .gap_1()
        .flex_shrink_0()
        .rounded(px(9.))
        .cursor_pointer()
        .hover(|s| s.bg(cx.theme().list_hover))
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.bg(cx.theme().list_active))
}

fn icon(name: gpui_kit::assets::IconName) -> gpui_kit::component::Icon {
    gpui_kit::component::Icon::new(name).small()
}

fn chevron(show: bool) -> gpui_kit::component::Icon {
    use gpui_kit::assets::IconName;
    icon(if show {
        IconName::ChevronDown
    } else {
        IconName::ChevronRight
    })
}

impl Explorer {
    fn table_row(&self, db: &str, name: &str, cx: &Context<Self>) -> impl IntoElement {
        let pair = (db.to_owned(), name.to_owned());
        let selected = self.selected.as_ref() == Some(&pair);
        let clicked = pair.clone();
        let keyed = pair.clone();
        let owner = cx.weak_entity();
        let busy = self.locked || self.selecting;
        row(cx, SharedString::from(format!("table:{pair:?}")), 3.)
            .when(selected, |r| {
                r.bg(cx.theme().list_active).text_color(cx.theme().link)
            })
            .child(icon(gpui_kit::assets::IconName::Table2).text_color(cx.theme().link))
            .child(div().truncate().child(name.to_owned()))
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
                menu.item(
                    item(&owner, "Open table data", move |this, _, cx| {
                        this.table(data.0.clone(), data.1.clone(), false, cx)
                    })
                    .disabled(busy),
                )
                .item(
                    item(&owner, "View table definition", move |this, _, cx| {
                        this.table(ddl.0.clone(), ddl.1.clone(), true, cx)
                    })
                    .disabled(busy),
                )
                .item(
                    item(&owner, "View table diagram", move |this, w, cx| {
                        this.diagram(diagram.0.clone(), Some(diagram.1.clone()), w, cx)
                    })
                    .disabled(busy),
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
        use gpui_kit::assets::IconName;
        let catalog = self.catalogs.get(db);
        let expanded = catalog.is_some_and(|c| c.expanded) || !filter.is_empty();
        let owner = cx.weak_entity();
        let busy = self.locked || self.selecting;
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
                        this.select_database(select.clone(), w, cx)
                    }))
                    .context_menu(move |menu, _, _| {
                        let toggle = context.clone();
                        let select = context.clone();
                        let refresh = context.clone();
                        let chart = context.clone();
                        menu.item(item(
                            &owner,
                            if expanded {
                                "Collapse database"
                            } else {
                                "Expand database"
                            },
                            move |this, _, cx| this.toggle(&toggle, cx),
                        ))
                        .item(
                            item(&owner, "Use database for SQL", move |this, w, cx| {
                                this.select_database(select.clone(), w, cx)
                            })
                            .disabled(busy),
                        )
                        .item(
                            item(&owner, "View schema diagram", move |this, w, cx| {
                                this.diagram(chart.clone(), None, w, cx)
                            })
                            .disabled(busy),
                        )
                        .item(
                            item(&owner, "Refresh tables", move |this, _, cx| {
                                this.load(refresh.clone(), false, cx)
                            })
                            .disabled(busy),
                        )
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
                "Load tables"
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                this.catalogs.entry(db_name.clone()).or_default().expanded = true;
                this.load(db_name.clone(), false, cx)
            }));
        let Some(catalog) = catalog else {
            return group.child(reload);
        };
        if catalog.loading {
            return group.child(div().pl_8().child("Loading tables…"));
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
        let opened = !catalog.collapsed_folder || !filter.is_empty();
        let folder = db.to_owned();
        let group = group.child(
            row(cx, SharedString::from(format!("folder:{db}")), 2.)
                .child(chevron(opened))
                .child(icon(IconName::Folder).text_color(cx.theme().link))
                .child(format!("Tables  {}", catalog.tables.len()))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(node) = this.catalogs.get_mut(&folder) {
                        node.collapsed_folder = !node.collapsed_folder;
                        cx.notify();
                    }
                })),
        );
        if !opened {
            return group;
        }
        let all = filter.is_empty() || db.to_lowercase().contains(filter);
        let limit = 200 + catalog.extra;
        let tables = catalog
            .tables
            .iter()
            .filter(|t| all || t.to_lowercase().contains(filter))
            .take(limit + 1)
            .collect::<Vec<_>>();
        let more = db.to_owned();
        group
            .children(tables.iter().take(limit).map(|t| self.table_row(db, t, cx)))
            .when(tables.is_empty(), |group| {
                group.child(
                    div()
                        .pl_10()
                        .child(if all { "No tables" } else { "No tables match" }),
                )
            })
            .when(tables.len() > limit, |group| {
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
            })
    }

    fn tree(&self, connection: &Connection, cx: &Context<Self>) -> impl IntoElement {
        let owner = cx.weak_entity();
        let filter = self.search.read(cx).value().trim().to_lowercase();
        let show = !self.collapsed || !filter.is_empty();
        let active = connection.database.clone();
        let busy = self.locked || self.selecting;
        let source = row(cx, "source", 0.)
            .child(chevron(show))
            .child(icon(gpui_kit::assets::IconName::Database))
            .child(div().truncate().child(connection.info.profile_name.clone()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.collapsed = !this.collapsed;
                cx.notify()
            }))
            .context_menu(move |menu, _, _| {
                let active = active.clone();
                let unavailable = active.is_none() || busy;
                menu.item(item(&owner, "Connection settings", |_, _, cx| {
                    cx.emit(Event::Manage)
                }))
                .item(item(&owner, "New SQL console", |_, _, cx| {
                    cx.emit(Event::NewConsole(String::new()))
                }))
                .item(
                    item(&owner, "Refresh tables", move |this, _, cx| {
                        if let Some(db) = &active {
                            this.load(db.clone(), false, cx)
                        }
                    })
                    .disabled(unavailable),
                )
                .item(
                    item(&owner, "Disconnect", |_, _, cx| {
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
        let count = visible.len();
        let matches = visible
            .into_iter()
            .filter(|db| {
                filter.is_empty()
                    || db.to_lowercase().contains(&filter)
                    || self.catalogs.get(*db).is_some_and(|c| {
                        c.tables.iter().any(|t| t.to_lowercase().contains(&filter))
                    })
            })
            .collect::<Vec<_>>();
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                row(cx, "select-databases", 0.)
                    .child(chevron(self.selector))
                    .child(format!("Databases {count}/{}", databases.len()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.selector = !this.selector;
                        cx.notify();
                    })),
            )
            .when(self.selector, |root| {
                root.child(
                    v_flex()
                        .id("visibility")
                        .max_h(px(170.))
                        .overflow_y_scroll()
                        .pl_4()
                        .gap_2()
                        .py_2()
                        .children(databases.iter().enumerate().map(|(index, db)| {
                            let name = db.clone();
                            Checkbox::new(("visible", index))
                                .checked(!self.hidden.contains(db))
                                .label(db.clone())
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    this.visibility(name.clone(), *checked, cx)
                                }))
                        })),
                )
            })
            .child(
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
        use gpui_kit::assets::IconName;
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
                    .child(crate::appearance::section("Databases", cx))
                    .child(div().flex_1())
                    .when(self.connection.is_some(), |bar| {
                        bar.child(
                            tool("refresh", "Refresh tables", IconName::RefreshCw)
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
            .map(|root| match &self.connection {
                Some(connection) => root
                    .child(
                        div().py_2().child(
                            Input::new(&self.search)
                                .prefix(
                                    icon(IconName::Search).text_color(cx.theme().muted_foreground),
                                )
                                .cleanable(true)
                                .aria_label("Find database or table"),
                        ),
                    )
                    .child(self.tree(connection, cx)),
                None => root.child(
                    crate::appearance::sidebar_item(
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
