//! Database work is synchronous. Callers schedule it off the UI thread.
mod backup;
pub use backup::BackupOptions;
mod catalog;
mod execution;
mod state;
use state::SessionState;
mod tables;
mod transfers;
pub use state::{Decision, TransactionCommand, TransactionPolicy, TransactionState};

pub use crate::driver::Namespace;
use crate::{
    connection::ConnectionInfo,
    database::{
        self, ChangePreview, PageCursor, QueryBatch, QueryResults, TableChangeRequest,
        TablePageQuery,
    },
    driver::{self, Connection, Driver},
    error::DatabaseError,
    profiles::ProfileStore,
    query::control,
    table::{
        metadata::{TableDetails, TableMetadata},
        row_ops::{CellRequest, FullCell},
    },
    transfer::{self, ExportRequest, ImportRequest, Outcome, Progress, Tasks},
};
pub use catalog::{CompletionSchema, ExplorerCatalog};
use std::sync::{Arc, Mutex, MutexGuard};

pub struct DatabaseSession {
    interactive: Mutex<Box<dyn Connection>>,
    driver: Box<dyn Driver>,
    state: Mutex<SessionState>,
    queries: Arc<control::Queries>,
    catalog: catalog::Catalog,
}

pub struct QueryResponse {
    pub batch: QueryBatch,
    pub database: Result<Option<String>, DatabaseError>,
}

pub struct TablePage {
    pub metadata: TableMetadata,
    pub results: QueryResults,
    pub cursor: Option<PageCursor>,
    /// Actual position after the retained rows, even if the byte limit cut a page short.
    pub next_offset: Option<u64>,
}

impl TablePage {
    pub(crate) fn new(
        offset: u64,
        metadata: TableMetadata,
        results: QueryResults,
        cursor: Option<PageCursor>,
    ) -> Result<Self, DatabaseError> {
        let next_offset = if results.truncated {
            if results.rows.is_empty() {
                return Err(DatabaseError::Validation(
                    "A row exceeds the table preview budget. Select fewer columns in a SQL console.".into(),
                ));
            }
            Some(
                offset
                    .checked_add(results.rows.len() as u64)
                    .ok_or_else(|| DatabaseError::Validation("Table offset out of range".into()))?,
            )
        } else {
            None
        };
        Ok(Self {
            metadata,
            results,
            cursor,
            next_offset,
        })
    }
}

pub struct TableStructure {
    pub metadata: TableMetadata,
    pub details: Result<TableDetails, DatabaseError>,
}

/// Reserve the query slot before scheduling work so cancellation also works while queued.
pub struct Query {
    session: Arc<DatabaseSession>,
    job: control::Job,
    budget: database::PreviewBudget,
}

impl DatabaseSession {
    pub fn connect(
        profiles: &ProfileStore,
        profile_id: &str,
        password: Option<String>,
    ) -> Result<(Self, ConnectionInfo), DatabaseError> {
        driver::connect(profiles, profile_id, password)
    }

    pub(crate) fn initialize(&self) -> Result<(), DatabaseError> {
        self.refresh_state(self.lock()?.as_mut());
        self.ensure_connected()
    }

    /// Stable driver-specific identity for local drafts, excluding credentials.
    pub fn recovery_target(&self) -> String {
        self.driver.recovery_target()
    }
    pub fn production(&self) -> bool {
        self.driver.production()
    }
    pub fn read_only(&self) -> bool {
        self.driver.read_only()
    }
    pub fn read_only_query(&self, sql: &str) -> bool {
        self.driver.read_only_query(sql)
    }
    pub fn streamable_query(&self, sql: &str) -> bool {
        self.driver.streamable_query(sql).unwrap_or(false)
    }
    pub fn transaction_sql(&self, command: TransactionCommand) -> &'static str {
        self.driver.transaction_sql(command)
    }
    pub fn policy(&self) -> TransactionPolicy {
        match self.state() {
            SessionState::Ready(state) => state.policy(self.read_only()),
            SessionState::Lost => TransactionPolicy {
                commit: Decision::Block,
                rollback: Decision::Block,
                restore: Decision::Block,
                ..TransactionState::default().policy(true)
            },
        }
    }
    fn state(&self) -> SessionState {
        self.state.lock().map(|s| *s).unwrap_or(SessionState::Lost)
    }
    pub fn disconnected(&self) -> bool {
        matches!(self.state(), SessionState::Lost)
    }
    fn ensure_connected(&self) -> Result<(), DatabaseError> {
        if self.disconnected() {
            Err(DatabaseError::Disconnected)
        } else {
            Ok(())
        }
    }
    pub fn transaction(&self) -> TransactionState {
        match self.state() {
            SessionState::Ready(tx) => tx,
            SessionState::Lost => TransactionState::default(),
        }
    }
    fn connection_lost(&self, error: &DatabaseError) -> bool {
        matches!(error, DatabaseError::Disconnected) || self.driver.connection_lost(error)
    }
    fn observe_error(&self, error: Option<&DatabaseError>) {
        if error.is_some_and(|e| self.connection_lost(e))
            && let Ok(mut slot) = self.state.lock()
        {
            *slot = SessionState::Lost;
        }
    }
    fn refresh_state(&self, conn: &mut dyn Connection) {
        if self.disconnected() {
            return;
        }
        let state = match conn.transaction_state() {
            Ok(tx) => SessionState::Ready(tx),
            Err(e) if self.connection_lost(&e) => SessionState::Lost,
            Err(_) => SessionState::Ready(TransactionState::default()),
        };
        if let Ok(mut slot) = self.state.lock() {
            *slot = state;
        }
    }
    fn require_write(&self) -> Result<(), DatabaseError> {
        self.ensure_connected()?;
        if self.read_only() {
            return Err("This connection is read-only.".into());
        }
        Ok(())
    }
    pub(crate) fn new(driver: impl Driver + 'static, conn: impl Connection + 'static) -> Self {
        Self {
            state: Mutex::new(SessionState::Ready(TransactionState::default())),
            interactive: Mutex::new(Box::new(conn)),
            driver: Box::new(driver),
            queries: Arc::default(),
            catalog: catalog::Catalog::default(),
        }
    }

    // A read can start a manual transaction or abort an explicit PostgreSQL
    // transaction, even when autocommit is normally on.
    fn refresh_after_read(&self, live: &mut dyn Connection) {
        let tx = self.transaction();
        if tx.autocommit == Some(false) || tx.active == Some(true) {
            self.refresh_state(live);
        }
    }

    fn interactive_read<T>(
        &self,
        read: impl FnOnce(&mut dyn Connection) -> Result<T, DatabaseError>,
    ) -> Result<T, DatabaseError> {
        let mut live = self.lock()?;
        let result = read(live.as_mut());
        self.observe_error(result.as_ref().err());
        self.refresh_after_read(live.as_mut());
        result
    }

    fn lock(&self) -> Result<MutexGuard<'_, Box<dyn Connection>>, DatabaseError> {
        let start = std::time::Instant::now();
        let live = self
            .interactive
            .lock()
            .map_err(|_| DatabaseError::Unavailable)?;
        crate::diagnostics::lock_wait(start);
        self.ensure_connected()?;
        Ok(live)
    }
}
pub use transfers::Transfer;
#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Server, query, select};
    use mysql::Opts;

    #[test]
    #[ignore = "requires disposable MYSQL_TEST_URL"]
    fn transactions_and_streaming_exports() {
        let options = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let session = Arc::new(DatabaseSession::from_options(options).unwrap());
        let job = || session.begin_query("check".into()).unwrap();
        let run = |sql: &str| assert!(job().execute(sql).unwrap().batch.error.is_none(), "{sql}");
        run("START TRANSACTION");
        assert_eq!(session.transaction().active, Some(true));
        assert!(matches!(
            job().transaction(TransactionCommand::Begin),
            Err(DatabaseError::Transaction(_))
        ));
        assert_eq!(session.transaction().active, Some(true));
        job().transaction(TransactionCommand::Rollback).unwrap();
        assert_eq!(session.transaction().active, Some(false));
        run("START TRANSACTION");
        assert!(
            job()
                .execute("SELECT * FROM harbor_missing_tx_test")
                .unwrap()
                .batch
                .error
                .is_some()
        );
        assert_eq!(session.transaction().active, Some(true));
        run("COMMIT");
        assert_eq!(session.transaction().active, Some(false));
        run("SET autocommit=0");
        assert_eq!(session.transaction().autocommit, Some(false));
        run("SET autocommit=1");
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("large.csv");
        let n=job().run_to_file("WITH RECURSIVE seq AS (SELECT 1 AS n UNION ALL SELECT n+1 FROM seq WHERE n<700) SELECT REPEAT('x',100000) AS payload FROM seq",&csv,false).unwrap();
        assert_eq!(n, 700);
        let size = csv.metadata().unwrap().len();
        assert!(size > 64 * 1024 * 1024);
        assert!(
            job()
                .run_to_file("SELECT * FROM harbor_missing_export", &csv, false)
                .is_err()
        );
        assert_eq!(csv.metadata().unwrap().len(), size);
        let json = dir.path().join("rows.json");
        let sql = dir.path().join("rows.sql");
        let select = "SELECT NULL AS n, 'O''Brien' AS author, 12345678901234567890 AS amount";
        assert_eq!(job().run_to_file(select, &json, false).unwrap(), 1);
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
        assert_eq!(data[0]["amount"], "12345678901234567890");
        assert!(data[0]["n"].is_null());
        job().run_to_file(select, &sql, false).unwrap();
        run("CREATE TEMPORARY TABLE query_result(n TEXT,author TEXT,amount DECIMAL(20,0))");
        run(&std::fs::read_to_string(sql).unwrap());
        assert_eq!(
            job()
                .execute("SELECT author FROM query_result")
                .unwrap()
                .batch
                .results[0]
                .rows[0],
            ["O'Brien"]
        );
    }

    #[test]
    fn broken_transport_requires_explicit_reconnection_without_replay() {
        let server = Server::start(|stream| {
            assert_eq!(query(stream), "UPDATE example SET value=1");
            // Drop the connection before sending the acknowledgement.
        });
        let session = Arc::new(DatabaseSession::from_options(server.options.clone()).unwrap());
        let response = session
            .begin_query("write".into())
            .unwrap()
            .execute("UPDATE example SET value=1")
            .unwrap();
        assert!(response.batch.error.is_some());
        assert!(session.disconnected());
        assert_eq!(session.policy().commit, Decision::Block);
        assert_eq!(session.policy().rollback, Decision::Block);
        assert_eq!(session.policy().switch, Decision::Confirm);
        assert!(matches!(
            session.begin_query("retry".into()),
            Err(DatabaseError::Disconnected)
        ));
        server.finish();
    }

    #[test]
    fn sessions_reserve_and_execute_queries_independently() {
        let sessions = ["first", "second"].map(|name| {
            let server = Server::start(move |stream| {
                assert_eq!(query(stream), "SELECT identity");
                select(stream, 1, name, false);
                assert_eq!(query(stream), "SELECT DATABASE()");
                select(stream, 1, "app", false);
            });
            let session = Arc::new(DatabaseSession::from_options(server.options.clone()).unwrap());
            let job = session.begin_query("id".into()).unwrap();
            assert!(matches!(
                session.begin_query("second".into()),
                Err(DatabaseError::Busy)
            ));
            (server, job, name)
        });
        for (server, job, name) in sessions {
            let result = job.execute("SELECT identity").unwrap();
            assert_eq!(result.database.unwrap().as_deref(), Some("app"));
            assert_eq!(result.batch.results[0].rows[0], [name]);
            server.finish();
        }
    }

    #[test]
    #[ignore = "requires a disposable MYSQL_TEST_URL"]
    fn catalog_reads_are_independent_and_completions_are_shared_until_execution() {
        let options = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let db = options.get_db_name().unwrap().to_owned();
        let session = Arc::new(DatabaseSession::from_options(options).unwrap());
        let interactive = session.lock().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let reader = session.clone();
        let name = db.clone();
        let worker = std::thread::spawn(move || tx.send(reader.completions(&name)).unwrap());
        let first = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        drop(interactive);
        worker.join().unwrap();
        let db = db.as_str();
        assert!(Arc::ptr_eq(&first, &session.completions(db).unwrap()));
        session
            .begin_query("read".into())
            .unwrap()
            .execute("SELECT 1")
            .unwrap();
        assert!(Arc::ptr_eq(&first, &session.completions(db).unwrap()));
        let result = session
            .begin_query("id".into())
            .unwrap()
            .execute("SELECT 1; SELECT * FROM harbor_missing_table")
            .unwrap();
        assert_eq!(result.batch.results[0].rows[0], ["1"]);
        assert!(matches!(result.batch.error, Some(DatabaseError::MySql(_))));
        assert_eq!(result.database.unwrap().as_deref(), Some(db));
        assert!(!Arc::ptr_eq(&first, &session.completions(db).unwrap()));
    }
}
