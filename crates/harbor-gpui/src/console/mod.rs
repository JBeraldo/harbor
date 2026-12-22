mod inspector;
mod library;
mod output;
pub(crate) mod sql;
mod view;

use crate::{
    Connection, Event, config_dir,
    grid::{Grid, GridEvent},
};
use gpui_kit::{
    App, AppContext, Context, Entity, EventEmitter, KeyBinding, Window,
    component::input::{EditorState, InputEvent, InputState},
};
use harbor_core::{
    database::{QueryBatch, QueryResults},
    query::history::QueryHistoryStore,
    transfer::export_query_result,
};
pub use inspector::{CloseInspector, EditInspector, Inspector, json_container};

use std::{rc::Rc, sync::Arc, time::Instant};
use tempfile::NamedTempFile;
use uuid::Uuid;

gpui_kit::actions!(console, [RunSql, FormatSql, ShowHistory]);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-enter"
            } else {
                "ctrl-enter"
            },
            RunSql,
            Some("HarborConsole"),
        ),
        KeyBinding::new(
            if cfg!(target_os = "macos") {
                "cmd-shift-f"
            } else {
                "ctrl-shift-f"
            },
            FormatSql,
            Some("HarborConsole"),
        ),
        KeyBinding::new("ctrl-alt-e", ShowHistory, Some("HarborConsole")),
    ]);
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub(crate) enum Panel {
    History,
}

#[derive(Default)]
struct Execution {
    sql: String,
    context: String,
    started: String,
    duration: Option<u128>,
    message: String,
    failed: bool,
}

struct Results {
    context: String,
    sets: Vec<Arc<QueryResults>>,
    files: Vec<Option<Arc<NamedTempFile>>>,
    index: usize,
    grid: Entity<Grid>,
    previous: bool,
}

pub struct Console {
    pub editor: Entity<EditorState>,
    welcome: bool,
    connection: Option<Connection>,
    database_known: bool,
    locked: bool,
    completions: Rc<sql::Completions>,
    completion_generation: Option<u64>,
    execution: Option<Execution>,
    running: Option<String>,
    cancelling: bool,
    confirming: bool,
    exporting: bool,
    spreadsheet_safe: bool,
    results: Option<Results>,
    show_grid: bool,
    show_output: bool,
    output_height: f32,
    resize: Option<(f32, f32)>,
    resize_focus: gpui::FocusHandle,
    inspector: Option<Entity<Inspector>>,
    dock_right: bool,
    library_busy: bool,
    pub(crate) panel: Option<Panel>,
    search: Entity<InputState>,
    history_store: QueryHistoryStore,
    history: Vec<String>,
    warning: Option<String>,
}

impl EventEmitter<Event> for Console {}

impl Console {
    pub fn new(
        sql: String,
        connection: Option<Connection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|this, _| this.stop_running()).detach();
        let completions = Rc::new(sql::Completions::default());
        let welcome = sql.is_empty() && connection.is_none();
        let editor = cx.new(|cx| {
            let mut state = EditorState::new(window, cx)
                .language("sql")
                .line_number(true)
                .active_line_only_when_focused(true)
                .soft_wrap(true)
                .default_value(sql);
            state.lsp_mut().completion_provider = Some(completions.clone());
            state
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search SQL…"));
        cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify())
            .detach();
        cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Focus | InputEvent::Change) {
                this.welcome = false;
            }
            cx.notify();
        })
        .detach();
        let mut this = Self {
            editor,
            welcome,
            connection: None,
            completions,
            completion_generation: None,
            database_known: true,
            locked: false,
            execution: None,
            running: None,
            cancelling: false,
            confirming: false,
            exporting: false,
            spreadsheet_safe: false,
            results: None,
            show_grid: false,
            show_output: false,
            output_height: 292.,
            resize: None,
            resize_focus: cx.focus_handle(),
            inspector: None,
            dock_right: false,
            library_busy: false,
            panel: None,
            search,
            history_store: Self::history_store(),
            history: Vec::new(),
            warning: None,
        };
        this.set_connection(connection, window, cx);
        this
    }

    pub fn busy(&self) -> bool {
        self.running.is_some() || self.confirming || self.exporting
    }

    pub fn set_locked(&mut self, locked: bool, cx: &mut Context<Self>) {
        if self.locked != locked {
            self.locked = locked;
            cx.notify();
        }
    }

    pub fn set_layout(&mut self, show: bool, height: f32, cx: &mut Context<Self>) {
        self.show_output = show;
        self.output_height = height.max(160.);
        cx.notify();
    }

    pub fn activate(&mut self, height: f32, cx: &mut Context<Self>) {
        self.show_output = self.execution.is_some();
        self.output_height = height.max(160.);
        self.panel = None;
        cx.notify();
    }

    pub fn start_writing(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.welcome = false;
        self.editor
            .update(cx, |editor, cx| editor.focus(window, cx));
        cx.notify();
    }

    pub fn output_visible(&self) -> bool {
        self.show_output
    }

    pub fn set_dock_right(&mut self, right: bool, cx: &mut Context<Self>) {
        self.dock_right = right;
        cx.notify();
    }

    pub fn toggle_output(&mut self, cx: &mut Context<Self>) {
        self.show_output = !self.show_output;
        cx.emit(Event::OutputLayout(self.show_output, self.output_height));
        cx.notify();
    }

    pub fn set_database_known(&mut self, known: bool, cx: &mut Context<Self>) {
        self.database_known = known;
        cx.notify();
    }

    fn stop_running(&mut self) {
        if let (Some(connection), Some(id)) = (&self.connection, self.running.take()) {
            let _ = connection.session.cancel_query(&id);
        }
    }

    pub fn set_connection(
        &mut self,
        connection: Option<Connection>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_session = matches!((&self.connection,&connection),(Some(a),Some(b)) if Arc::ptr_eq(&a.session,&b.session));
        if !same_session {
            self.stop_running();
            self.cancelling = false;
            self.results = None;
            self.execution = None;
            self.inspector = None;
            self.panel = None;
            self.show_grid = false;
            self.database_known = true;
        }
        let reload = !same_session
            || self.connection.as_ref().map(|c| &c.database)
                != connection.as_ref().map(|c| &c.database);
        self.welcome &= connection.is_none();
        self.connection = connection;
        if reload {
            self.refresh_completions(cx);
        }
        cx.notify();
    }

    pub(crate) fn refresh_completions_if_stale(&mut self, cx: &mut Context<Self>) {
        let generation = self
            .connection
            .as_ref()
            .map(|c| c.session.completion_generation());
        if generation != self.completion_generation {
            self.refresh_completions(cx);
        }
    }

    fn refresh_completions(&mut self, cx: &mut Context<Self>) {
        self.completions.0.replace(Arc::default());
        self.completion_generation = self
            .connection
            .as_ref()
            .map(|c| c.session.completion_generation());
        let Some(connection) = self.connection.clone() else {
            return;
        };
        let Some(db) = connection.database else {
            return;
        };
        let session = connection.session;
        let current = Arc::downgrade(&session);
        let generation = session.completion_generation();
        let database = db.clone();
        let task = cx.background_spawn(async move { session.completions(&database) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                if let Some(c) = &this.connection
                    && c.database.as_ref() == Some(&db)
                    && current.ptr_eq(&Arc::downgrade(&c.session))
                {
                    if c.session.completion_generation() != generation {
                        this.refresh_completions(cx);
                        return;
                    }
                    match result {
                        Ok(schema) => *this.completions.0.borrow_mut() = schema,
                        Err(e) => cx.emit(Event::Message(format!(
                            "Could not load SQL completions: {e}"
                        ))),
                    }
                }
            });
        })
        .detach();
    }

    fn selected_sql(&self, cx: &App) -> String {
        let editor = self.editor.read(cx);
        if editor.selected_range().is_empty() {
            editor.value().to_string()
        } else {
            editor.selected_value().to_string()
        }
    }

    fn format_sql(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self.selected_sql(cx);
        if source.trim().is_empty() {
            return;
        }
        let formatted = harbor_core::sql::console::format(
            &source,
            self.connection.as_ref().map(|c| &c.info.engine),
        );
        self.editor.update(cx, |editor, cx| {
            let selection = editor.selected_range();
            let len = formatted.len();
            if selection.is_empty() {
                editor.replace_all(formatted, window, cx);
            } else {
                editor.replace(formatted, window, cx);
                editor.set_selected_range(selection.start..selection.start + len, cx);
            }
            editor.focus(window, cx);
        });
    }

    fn request_run(&mut self, explain: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy() || self.locked {
            return;
        }
        self.warning = None;
        if !self.database_known {
            return self.warn(
                "Select a database or reconnect before running another query.",
                cx,
            );
        }
        let Some(connection) = &self.connection else {
            return self.warn("Connect to a database first.", cx);
        };
        let selected = self.selected_sql(cx);
        let sql = selected.trim();
        if sql.is_empty() {
            return self.warn("Enter a query first.", cx);
        }
        let sql = if explain {
            match connection.session.explain_sql(connection.info.engine, sql) {
                Ok(sql) => sql,
                Err(e) => return self.warn(e, cx),
            }
        } else {
            sql.to_owned()
        };
        let production = connection.session.production();
        let read_only_query = connection.session.read_only_query(&sql);
        if connection.session.read_only() && !read_only_query {
            return self.warn("Read-only connection. Run one read query at a time.", cx);
        }
        if !harbor_core::sql::console::confirm(&sql, connection.info.engine)
            && (!production || read_only_query)
        {
            return self.run(sql, window, cx);
        }
        self.confirming = true;
        cx.emit(Event::ActivityChanged);
        cx.notify();
        let answer = crate::components::confirm(
            window,
            if production {
                "Run SQL on production?"
            } else {
                "Run potentially destructive SQL?"
            },
            Some(&sql),
            "Run SQL",
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            let accepted = answer.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.confirming = false;
                if accepted {
                    this.run(sql, window, cx);
                }
                cx.emit(Event::ActivityChanged);
                cx.notify();
            });
        })
        .detach();
    }

    fn warn(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let message = message.into();
        self.warning = Some(message.clone());
        cx.emit(Event::Message(message));
        cx.notify();
    }
}

#[cfg(test)]
mod database_ui_tests {
    use super::*;
    use gpui_kit::{
        TestAppContext,
        base::Root,
        test::{TestAppContextExt, TestWindowExt},
    };
    use harbor_core::{
        connection::{ConnectionInfo, DatabaseEngine},
        session::DatabaseSession,
    };
    use std::time::Duration;

    #[gpui_kit::test]
    async fn completions_refresh_after_schema_changes(cx: &mut TestAppContext) {
        use harbor_core::profiles::{ConnectionProfile, ProfileStore};
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(dir.path().join("profiles.json"));
        store
            .save_profile(
                ConnectionProfile::sqlite("test".into(), "Test".into(), ":memory:".into()),
                None,
                false,
            )
            .unwrap();
        let (session, info) =
            harbor_core::session::DatabaseSession::connect(&store, "test", None).unwrap();
        let session = Arc::new(session);
        session
            .begin_query("setup".into())
            .unwrap()
            .execute("CREATE TABLE old(id INT)")
            .unwrap();
        let connection = Connection {
            profile_id: "test".into(),
            database: info.selected_database.clone(),
            info: Arc::new(info),
            session: session.clone(),
        };
        cx.update(crate::init);
        let mut console = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx.new(|cx| Console::new(String::new(), Some(connection), window, cx));
            console = Some(view.clone());
            Root::new(view, window, cx)
        });
        let console = console.unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            console.read(cx).completions.0.borrow().contains_key("old")
        })
        .await;
        session
            .begin_query("ddl".into())
            .unwrap()
            .execute("CREATE TABLE recent(id INT)")
            .unwrap();
        cx.update(|cx| console.update(cx, |view, cx| view.refresh_completions_if_stale(cx)));
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            console
                .read(cx)
                .completions
                .0
                .borrow()
                .contains_key("recent")
        })
        .await;
    }

    #[gpui_kit::test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL or MariaDB database"]
    async fn run_button_executes_query_and_displays_results(cx: &mut TestAppContext) {
        let url = std::env::var("MYSQL_TEST_URL").unwrap();
        let options = mysql::Opts::from_url(&url).unwrap();
        let database = options.get_db_name().map(str::to_owned);
        let connection = Connection {
            profile_id: "integration".into(),
            info: Arc::new(ConnectionInfo {
                profile_name: "Integration".into(),
                host: options.get_ip_or_hostname().into_owned(),
                port: options.get_tcp_port(),
                engine: DatabaseEngine::MySql,
                databases: database.iter().cloned().collect(),
                selected_database: database.clone(),
            }),
            session: Arc::new(DatabaseSession::from_options(options.clone()).unwrap()),
            database,
        };
        exercise_console(connection, cx).await;
    }

    #[gpui_kit::test]
    #[ignore = "requires disposable POSTGRES_TEST_URL"]
    async fn postgres_console_displays_rows_and_errors(cx: &mut TestAppContext) {
        let connection = crate::postgres_test_connection();
        exercise_console(connection, cx).await;
    }

    async fn exercise_console(connection: Connection, cx: &mut TestAppContext) {
        let postgres = connection.info.engine == DatabaseEngine::Postgres;
        cx.update(crate::init);
        let mut console = None;
        let handle = cx.add_window(|window, cx| {
            let view = cx
                .new(|cx| Console::new("SELECT 42 AS answer".into(), Some(connection), window, cx));
            console = Some(view.clone());
            Root::new(view, window, cx)
        });
        let console = console.unwrap();
        let dir = tempfile::tempdir().unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            console.update(cx, |this, _| {
                this.history_store = QueryHistoryStore::new(dir.path().join("history.json"));
            });
            window.render_frame(cx);
            if postgres {
                assert_eq!(window.find("select-db").disabled(), Some(true));
            }
            window.click("run-sql", cx);
        })
        .unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            let console = console.read(cx);
            console
                .execution
                .as_ref()
                .is_some_and(|execution| execution.duration.is_some())
        })
        .await;
        cx.update(|cx| {
            let console = console.read(cx);
            let execution = console.execution.as_ref().unwrap();
            assert!(!execution.failed, "{}", execution.message);
            let result = console.results.as_ref().unwrap();
            assert_eq!(result.sets[result.index].columns, ["answer"]);
            assert_eq!(result.sets[result.index].rows[0], ["42"]);
        });
        cx.update_window(handle.into(), |_, window, cx| {
            console.update(cx, |console, cx| {
                console.editor.update(cx, |editor, cx| {
                    editor.set_value("SELECT * FROM harbor_missing_table", window, cx);
                });
            });
            window.render_frame(cx);
            window.click("run-sql", cx);
        })
        .unwrap();
        cx.wait_for(handle.into(), Duration::from_secs(5), |_, cx| {
            console
                .read(cx)
                .execution
                .as_ref()
                .is_some_and(|execution| execution.failed && execution.duration.is_some())
        })
        .await;
        cx.update(|cx| {
            let console = console.read(cx);
            if postgres {
                assert!(
                    console
                        .execution
                        .as_ref()
                        .unwrap()
                        .message
                        .contains("42P01")
                );
            }
            let result = console
                .results
                .as_ref()
                .expect("the previous result remains available");
            assert!(result.previous);
            assert_eq!(result.sets[result.index].rows[0], ["42"]);
            assert!(
                !console.show_grid,
                "the error should appear in Database Output"
            );
        });
    }
}
