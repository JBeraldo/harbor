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
    let mut ro = profile;
    ro.read_only = true;
    store.save_profile(ro, None, false).unwrap();
    let (reader, _) = connect(&store, "local", None).unwrap();
    assert_eq!(reader.recovery_target(), session.recovery_target());
    assert_eq!(reader.list_tables("main").unwrap(), ["t"]);
    let reader = Arc::new(reader);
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
