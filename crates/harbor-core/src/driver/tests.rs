//! Exercise the session contract with no wire protocol, server ID or credentials.
use super::*;
use crate::{database::PreviewBudget, session::DatabaseSession};
use std::sync::{Arc, Mutex, mpsc};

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
        state.active = sql == "BEGIN";
        QueryBatch {
            results: vec![],
            exports: vec![],
            omitted_results: 0,
            error: (sql == "close").then(|| DatabaseError::Operation("closed".into())),
        }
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
