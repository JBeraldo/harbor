//! Exercise the session contract with no wire protocol, server ID or credentials.
use super::*;
use crate::{database::PreviewBudget, session::DatabaseSession};
use std::sync::{Arc, Mutex, mpsc};

#[test]
fn postgres_uses_the_saved_profile_credential_policy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("connections.json");
    std::fs::write(
        &path,
        r#"[{
        "id":"pg", "name":"Local", "backend":"postgres", "host":"localhost",
        "port":5432, "username":"postgres", "credentialValid":false
    }]"#,
    )
    .unwrap();
    let store = ProfileStore::new(path);
    assert!(matches!(
        connect(&store, "pg", None),
        Err(DatabaseError::Validation(message)) if message.contains("No password")
    ));
}

struct LocalDriver;

impl Driver for LocalDriver {
    fn production(&self) -> bool {
        false
    }
    fn read_only(&self) -> bool {
        false
    }
    fn recovery_target(&self) -> String {
        "local:test".into()
    }
    fn query_timeout(&self) -> Duration {
        Duration::from_secs(5)
    }
    fn connection_lost(&self, error: &DatabaseError) -> bool {
        matches!(error, DatabaseError::Operation(reason) if reason == "closed")
    }
    fn transaction_sql(&self, command: TransactionCommand) -> &'static str {
        match command {
            TransactionCommand::Begin => "BEGIN",
            TransactionCommand::Commit => "COMMIT",
            TransactionCommand::Rollback => "ROLLBACK",
        }
    }
    fn read_only_query(&self, sql: &str) -> bool {
        sql == "read"
    }
    fn streamable_query(&self, _: &str) -> Result<bool, DatabaseError> {
        Ok(false)
    }
    fn preserves_schema(&self, sql: &str) -> bool {
        self.read_only_query(sql)
    }
}

#[derive(Default)]
struct LocalConnection {
    executed: Vec<(String, usize)>,
    active: bool,
    invalidations: usize,
    fail_next: bool,
    blocking: Option<Blocking>,
}

struct Blocking {
    started: mpsc::Sender<()>,
    interrupt: mpsc::Sender<()>,
    wait: mpsc::Receiver<()>,
}

type Shared = Arc<Mutex<LocalConnection>>;

impl Connection for Shared {
    fn interrupt(&self) -> Interrupt {
        let state = self.lock().unwrap();
        let Some(blocking) = &state.blocking else {
            return Box::new(|| panic!("unexpected interrupt"));
        };
        let interrupt = blocking.interrupt.clone();
        Box::new(move || interrupt.send(()).map_err(|e| e.to_string()))
    }
    fn execute(&mut self, sql: &str, preview_bytes: usize) -> QueryBatch {
        let mut state = self.lock().unwrap();
        state.executed.push((sql.into(), preview_bytes));
        if let Some(blocking) = state.blocking.take() {
            blocking.started.send(()).unwrap();
            blocking.wait.recv_timeout(Duration::from_secs(3)).unwrap();
        }
        let error = if std::mem::take(&mut state.fail_next) {
            Some(DatabaseError::Operation("statement failed".into()))
        } else {
            match sql {
                "BEGIN" => state.active = true,
                "COMMIT" | "ROLLBACK" => state.active = false,
                _ => {}
            }
            (sql == "close").then(|| DatabaseError::Operation("closed".into()))
        };
        QueryBatch {
            results: vec![],
            exports: vec![],
            omitted_results: 0,
            error,
        }
    }
    fn invalidate_metadata(&mut self) {
        self.lock().unwrap().invalidations += 1;
    }
    fn current_database(&mut self) -> Result<Option<String>, DatabaseError> {
        Ok(None)
    }
    fn transaction_state(&mut self) -> Result<TransactionState, DatabaseError> {
        Ok(TransactionState {
            active: Some(self.lock().unwrap().active),
            autocommit: Some(true),
            failed: false,
        })
    }
    fn catalog(&mut self) -> Result<&mut dyn CatalogReader, DatabaseError> {
        Ok(self)
    }
}

impl CatalogReader for Shared {
    fn completions(&mut self, ns: Namespace<'_>) -> Result<CompletionSchema, DatabaseError> {
        Ok(BTreeMap::from([(
            "items".into(),
            vec![ns.schema.unwrap_or_default().into()],
        )]))
    }
    fn properties(
        &mut self,
        _: &str,
        _: Namespace<'_>,
        _: &str,
    ) -> Result<BTreeMap<String, String>, DatabaseError> {
        unreachable!()
    }
    fn objects(&mut self, _: Namespace<'_>) -> Result<ExplorerCatalog, DatabaseError> {
        unreachable!()
    }
    fn list_tables(&mut self, _: Namespace<'_>) -> Result<Vec<String>, DatabaseError> {
        unreachable!()
    }
    fn schema_metadata(
        &mut self,
        _: Namespace<'_>,
    ) -> Result<BTreeMap<String, TableMetadata>, DatabaseError> {
        unreachable!()
    }
}

fn local() -> (Arc<DatabaseSession>, Shared) {
    let conn = Shared::default();
    let session = Arc::new(DatabaseSession::new(LocalDriver, conn.clone()));
    session.initialize().unwrap();
    (session, conn)
}

#[test]
fn session_uses_driver_transaction_syntax_and_forwards_preview_budget() {
    let (session, conn) = local();
    session
        .begin_query("begin".into())
        .unwrap()
        .with_preview_budget(PreviewBudget::Small)
        .transaction(TransactionCommand::Begin)
        .unwrap();
    assert_eq!(session.transaction().active, Some(true));
    assert_eq!(
        conn.lock().unwrap().executed,
        [("BEGIN".into(), PreviewBudget::Small.bytes())]
    );
    assert!(matches!(
        session.select_database("other"),
        Err(DatabaseError::Unsupported(_))
    ));
}

#[test]
fn completion_snapshot_is_scoped_to_both_database_and_schema() {
    let (session, _) = local();
    let load = |db: &str, schema: &str| {
        session
            .completions(Namespace {
                database: Some(db),
                schema: Some(schema),
            })
            .unwrap()
    };
    let a = load("app", "public");
    assert!(Arc::ptr_eq(&a, &load("app", "public")));
    assert_eq!(load("app", "private")["items"], ["private"]);
    let b = load("app", "public");
    assert!(!Arc::ptr_eq(&b, &load("other", "public")));
}

#[test]
fn driver_classified_transport_failure_stops_follow_up_queries() {
    let (session, conn) = local();
    let response = session
        .begin_query("first".into())
        .unwrap()
        .execute("close")
        .unwrap();
    assert!(matches!(
        response.database,
        Err(DatabaseError::Disconnected)
    ));
    assert!(matches!(
        session.begin_query("retry".into()),
        Err(DatabaseError::Disconnected)
    ));
    assert_eq!(conn.lock().unwrap().executed.len(), 1);
}

#[test]
fn local_interrupt_can_stop_a_busy_connection_without_a_server_id() {
    let (session, conn) = local();
    let (started, ready) = mpsc::channel();
    let (interrupt, wait) = mpsc::channel();
    conn.lock().unwrap().blocking = Some(Blocking {
        started,
        interrupt,
        wait,
    });
    let query = session.begin_query("local".into()).unwrap();
    let worker = std::thread::spawn(move || query.execute("wait").unwrap());
    ready.recv_timeout(Duration::from_secs(2)).unwrap();
    session.cancel_query("local").unwrap();
    let response = worker.join().unwrap();
    assert!(matches!(
        response.batch.error,
        Some(DatabaseError::Cancelled)
    ));
    let next = session
        .begin_query("next".into())
        .unwrap()
        .execute("read")
        .unwrap();
    assert!(next.batch.error.is_none());
}

/// Supply dialect-specific examples when registering another adapter.
pub(super) fn check_query_policy(driver: &dyn Driver, read: &str, ddl: &str, mixed: &str) {
    assert!(driver.read_only_query(read));
    assert!(driver.preserves_schema(read));
    for sql in [ddl, mixed] {
        assert!(!driver.read_only_query(sql), "{sql}");
        assert!(!driver.preserves_schema(sql), "{sql}");
        assert!(!matches!(driver.streamable_query(sql), Ok(true)), "{sql}");
    }
}

#[test]
fn local_query_policy() {
    check_query_policy(&LocalDriver, "read", "create", "read; create");
}

#[test]
fn only_successful_schema_preserving_queries_reuse_metadata() {
    let (session, conn) = local();
    let load = || session.completions("app").unwrap();
    let run = |sql: &str| {
        session
            .begin_query("query".into())
            .unwrap()
            .execute(sql)
            .unwrap()
    };
    let initial = load();
    assert!(run("read").batch.error.is_none());
    assert!(Arc::ptr_eq(&initial, &load()));
    assert_eq!(conn.lock().unwrap().invalidations, 0);

    assert!(run("create").batch.error.is_none());
    let refreshed = load();
    assert!(!Arc::ptr_eq(&initial, &refreshed));
    assert_eq!(conn.lock().unwrap().invalidations, 1);

    conn.lock().unwrap().fail_next = true;
    assert!(matches!(
        run("read").batch.error,
        Some(DatabaseError::Operation(_))
    ));
    assert!(!Arc::ptr_eq(&refreshed, &load()));
    assert_eq!(conn.lock().unwrap().invalidations, 2);
}

#[test]
fn transaction_guards_reject_invalid_transitions_before_dispatch() {
    use TransactionCommand::*;
    for finish in [Commit, Rollback] {
        let (session, conn) = local();
        let send = |cmd| session.begin_query("tx".into()).unwrap().transaction(cmd);
        assert!(matches!(send(finish), Err(DatabaseError::Transaction(_))));
        send(Begin).unwrap();
        assert!(matches!(send(Begin), Err(DatabaseError::Transaction(_))));
        assert!(matches!(
            session.database_file("app", Path::new("unused"), true),
            Err(DatabaseError::Transaction(_))
        ));
        send(finish).unwrap();
        assert_eq!(session.transaction().active, Some(false));
        let state = conn.lock().unwrap();
        let commands: Vec<_> = state.executed.iter().map(|(sql, _)| sql.as_str()).collect();
        assert_eq!(commands, ["BEGIN", session.transaction_sql(finish)]);
    }
}

#[test]
fn unsupported_operations_leave_the_console_usable() {
    let (session, conn) = local();
    assert!(matches!(
        session.table_ddl("app", "items"),
        Err(DatabaseError::Unsupported(_))
    ));
    assert!(matches!(
        session.database_file("app", Path::new("unused"), false),
        Err(DatabaseError::Unsupported(_))
    ));
    assert!(conn.lock().unwrap().executed.is_empty());
    assert!(
        session
            .begin_query("next".into())
            .unwrap()
            .execute("read")
            .unwrap()
            .batch
            .error
            .is_none()
    );
}

#[test]
fn sqlite_dispatch_uses_a_local_file_without_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles.json"));
    let path = dir.path().join("example 'db'.sqlite");
    let profile = crate::profiles::ConnectionProfile::sqlite(
        "local".into(),
        "Local".into(),
        path.to_str().unwrap().into(),
    );
    store
        .save_profile(profile.clone(), Some("ignored".into()), true)
        .unwrap();
    assert_eq!(store.profile("local").unwrap(), profile);
    assert!(!store.has_password("local").unwrap());
    let (session, info) = connect(&store, "local", None).unwrap();
    assert_eq!(info.engine, crate::connection::DatabaseEngine::Sqlite);
    assert_eq!(info.databases, ["main"]);
    assert_eq!(info.selected_database.as_deref(), Some("main"));
    let session = Arc::new(session);
    let response = session
        .begin_query("batch".into())
        .unwrap()
        .execute(
            "CREATE TABLE t(x); INSERT INTO t VALUES (1); SELECT * FROM t; SELECT * FROM missing",
        )
        .unwrap();
    assert!(response.batch.error.is_some());
    assert_eq!(response.batch.results[1].affected_rows, 1);
    assert_eq!(response.batch.results[2].rows[0], ["1"]);
    assert_eq!(response.database.unwrap().as_deref(), Some("main"));
    assert!(!session.disconnected());
    assert!(session.database_file("main", &path, false).is_err());
    assert!(session.database_file("main", &path, true).is_err());
    assert!(
        session
            .begin_query("export".into())
            .unwrap()
            .run_to_file("SELECT 1", &path, false)
            .is_err()
    );
    let mut ro = profile;
    ro.read_only = true;
    store.save_profile(ro, None, false).unwrap();
    let (reader, _) = connect(&store, "local", None).unwrap();
    assert_eq!(reader.recovery_target(), session.recovery_target());
    assert_eq!(reader.list_tables("main").unwrap(), ["t"]);
    let reader = Arc::new(reader);
    let backup = dir.path().join("readonly.sqlite");
    reader
        .backup_database("main", &backup, &BackupOptions::default())
        .unwrap();
    assert!(matches!(
        reader.database_file("main", &backup, true),
        Err(DatabaseError::Transaction(_))
    ));
    let request = TableChangeRequest {
        database: "main".into(),
        schema: None,
        table: "t".into(),
        primary_key_columns: vec![],
        changes: vec![],
        inserts: vec![crate::table::row_ops::InsertRow {
            values: vec![],
            defaults: vec![],
            source: None,
        }],
    };
    assert!(
        reader
            .apply_changes(&request)
            .unwrap_err()
            .to_string()
            .contains("read-only")
    );
    assert!(
        reader
            .begin_query("write".into())
            .unwrap()
            .execute("DELETE FROM t")
            .is_err()
    );
    let read = reader
        .begin_query("read".into())
        .unwrap()
        .execute("SELECT x FROM t")
        .unwrap();
    assert_eq!(read.batch.results[0].rows[0], ["1"]);
    store.delete_profile("local").unwrap();
    assert!(path.exists());
}

pub(super) fn exercise_grid(
    session: &Arc<DatabaseSession>,
    database: &str,
    schema: Option<&str>,
) -> Result<(), DatabaseError> {
    use crate::{
        database::{CellUpdate, RowChange},
        table::row_ops::{InsertRow, RowIdentity},
        transfer::{Tasks, preview_csv},
    };
    let table = "items";
    let page = || TablePageQuery {
        database,
        schema,
        table,
        filter_expression: None,
        sort_column: None,
        sort_descending: false,
        page_size: 5,
        offset: 0,
        equality_filters: &[],
        cell_filters: &[],
        cursor: None,
    };
    let initial = session.read_page(page(), false)?.results;
    assert_eq!(initial.primary_key_columns, ["id"]);
    assert!(initial.truncated_cells[0][1]);
    let source = RowIdentity {
        keys: initial.row_keys[0].clone(),
        version: initial.row_versions[0].clone(),
    };
    let cell = CellRequest {
        database: database.into(),
        schema: schema.map(Into::into),
        table: table.into(),
        primary_key_columns: vec!["id".into()],
        source: source.clone(),
        column: "body".into(),
    };
    assert_eq!(session.full_cell(&cell)?.value.unwrap(), "a".repeat(600));
    let mut req = TableChangeRequest {
        database: database.into(),
        schema: schema.map(Into::into),
        table: table.into(),
        primary_key_columns: vec!["id".into()],
        changes: vec![],
        inserts: vec![InsertRow {
            source: Some(source.clone()),
            defaults: vec![],
            values: vec![],
        }],
    };
    assert!(session.preview_changes(&req)?[0].sql.contains("SELECT"));
    if schema.is_none() {
        session
            .begin_query("begin".into())?
            .transaction(TransactionCommand::Begin)?;
        assert!(matches!(
            session.apply_changes(&req),
            Err(DatabaseError::Transaction(_))
        ));
        assert_eq!(session.transaction().active, Some(true));
        session
            .begin_query("rollback".into())?
            .transaction(TransactionCommand::Rollback)?;
    }
    assert_eq!(session.apply_changes(&req)?, 1);
    req.inserts.clear();
    let rows = session.read_page(page(), false)?.results;
    assert_eq!(rows.rows.len(), 2);
    for i in 0..2 {
        req.changes.push(RowChange {
            keys: rows.row_keys[i].clone(),
            version: rows.row_versions[i].clone(),
            delete: false,
            updates: vec![CellUpdate {
                column: "body".into(),
                value: Some("O'Brien".into()),
            }],
        });
    }
    req.changes[1].version = "stale".into();
    assert!(matches!(
        session.apply_changes(&req),
        Err(DatabaseError::Conflict(_))
    ));
    assert_eq!(session.full_cell(&cell)?.value.unwrap(), "a".repeat(600));
    req.changes[1].version = rows.row_versions[1].clone();
    req.changes[1].delete = true;
    assert_eq!(session.apply_changes(&req)?, 2);
    assert!(matches!(
        session.full_cell(&cell),
        Err(DatabaseError::Conflict(_))
    ));
    let tasks = Arc::new(Tasks::default());
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("rows.csv");
    let mut export = ExportRequest {
        database: database.into(),
        schema: schema.map(Into::into),
        table: table.into(),
        filter: "id=1".into(),
        sort_column: Some("body".into()),
        sort_descending: true,
        equality_filters: vec![],
        cell_filters: vec![],
        spreadsheet_safe: false,
        path: file.to_string_lossy().into_owned(),
    };
    let transfer = || session.begin_transfer(&tasks, "transfer".into());
    let done = transfer()?.export(&export, |_| {})?;
    assert_eq!(done.rows, 1, "{done:?}");
    assert_eq!(std::fs::read_to_string(&file)?, "id,body\n1,O'Brien\n");
    let mut import = ImportRequest {
        database: database.into(),
        schema: schema.map(Into::into),
        table: table.into(),
        path: export.path.clone(),
        fingerprint: preview_csv(&file)?.fingerprint,
        mappings: vec![None, Some("body".into())],
        null_marker: r"\N".into(),
        batch_size: 2,
    };
    let done = transfer()?.import(&import, |_| {})?;
    assert_eq!(done.rows, 1, "{done:?}");
    std::fs::write(&file, "id,body\n1,one\n2,two\n3,three\n4,four\n")?;
    assert!(transfer()?.import(&import, |_| {}).is_err());
    import.fingerprint = preview_csv(&file)?.fingerprint;
    let done = transfer()?.import(&import, |p| {
        if p.phase == "Importing" && p.rows == 2 {
            tasks.cancel("transfer")
        }
    })?;
    assert!(done.cancelled && done.rows == 2, "{done:?}");
    assert_eq!(session.read_page(page(), false)?.results.rows.len(), 4);
    std::fs::write(&file, "id,body\n1,ok\n2,bad\n")?;
    import.fingerprint = preview_csv(&file)?.fingerprint;
    let failed = transfer()?.import(&import, |_| {})?;
    assert!(failed.error.is_some() && failed.rows == 0, "{failed:?}");
    assert_eq!(session.read_page(page(), false)?.results.rows.len(), 4);
    export.filter.clear();
    export.cell_filters.push(crate::database::CellFilter {
        column: "body".into(),
        op: crate::database::FilterOp::Equal,
        value: crate::database::SqlValue::Text("one".into()),
    });
    assert_eq!(transfer()?.export(&export, |_| {})?.rows, 1);
    export.cell_filters.clear();
    export.filter = "id=1".into();
    export.path = dir.path().join("rows.sql").to_string_lossy().into_owned();
    let done = transfer()?.export(&export, |_| {})?;
    assert_eq!(done.rows, 1, "{done:?}");
    let inserts = std::fs::read_to_string(&export.path)?;
    assert!(inserts.contains("O''Brien"));
    let target = if let Some(schema) = schema {
        format!("\"{schema}\".items")
    } else {
        "main.items".to_owned()
    };
    let replay = session.begin_query("replay".into())?.execute(&format!(
        "BEGIN; DELETE FROM {target} WHERE id=1; {inserts} ROLLBACK;"
    ))?;
    assert!(replay.batch.error.is_none(), "{:?}", replay.batch.error);
    let json = dir.path().join("query.json");
    assert_eq!(
        session.begin_query("stream".into())?.run_to_file(
            "SELECT 'abc' AS x, NULL AS y",
            &json,
            false
        )?,
        1
    );
    let data = std::fs::read(&json)?;
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&data).unwrap(),
        serde_json::json!([{"x":"abc","y":null}])
    );
    assert!(
        session
            .begin_query("stream".into())?
            .run_to_file("SELECT 1 AS x, 2 AS x", &json, false)
            .is_err()
    );
    assert_eq!(std::fs::read(json)?, data);
    Ok(())
}
