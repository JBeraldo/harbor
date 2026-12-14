//! Database work is synchronous. Callers schedule it off the UI thread.
mod backup;
mod catalog;
mod execution;
mod state;
use state::SessionState;
mod tables;
mod transfers;
pub use state::{Decision, TransactionCommand, TransactionPolicy, TransactionState};

use crate::{
    connection::{self, ConnectionInfo},
    database::{
        self, ChangePreview, PageCursor, QueryBatch, QueryResults, TableChangeRequest,
        TablePageQuery,
    },
    error::DatabaseError,
    profiles::ProfileStore,
    query::control,
    table::{
        metadata::{self, TableDetails, TableMetadata, TableMetadataCache},
        row_ops::{self, CellRequest, FullCell},
    },
    transfer::{self, ExportRequest, ImportRequest, Outcome, Progress, Tasks},
};
pub use catalog::{CompletionSchema, ExplorerCatalog};
use mysql::{Conn, Opts, prelude::Queryable};
use std::sync::{Arc, Mutex, MutexGuard};

struct Interactive {
    conn: Conn,
    table_metadata: TableMetadataCache,
}

pub struct DatabaseSession {
    interactive: Mutex<Interactive>,
    state: Mutex<SessionState>,
    profile: Option<crate::profiles::ConnectionProfile>,
    options: Opts,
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
        let profile = profiles.profile(profile_id)?;
        let password = match password {
            Some(password) => password,
            None => profiles.get_password(&profile.id)?.ok_or_else(|| {
                DatabaseError::Validation(
                    "No password is saved for this connection. Enter it in Connection Manager."
                        .into(),
                )
            })?,
        };
        let options = connection::connection_options(&profile, &password)
            .map_err(DatabaseError::Validation)?;
        let start = std::time::Instant::now();
        let result = connection::open_connection(&profile, options.clone());
        crate::diagnostics::connection(start, result.is_ok());
        let (conn, info) = result?;
        let mut session = Self::new(conn, options);
        session.refresh_state(&mut session.lock()?.conn);
        session.ensure_connected()?;
        session.profile = Some(profile);
        Ok((session, info))
    }

    pub fn from_options(options: Opts) -> Result<Self, DatabaseError> {
        Ok(Self::new(
            Conn::new(options.clone()).map_err(DatabaseError::Connection)?,
            options,
        ))
    }

    /// Bind local drafts to the account and endpoint without persisting credentials.
    pub fn recovery_target(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        let host = self.options.get_ip_or_hostname();
        for field in [
            host.as_ref(),
            self.options.get_socket().unwrap_or_default(),
            self.options.get_user().unwrap_or_default(),
        ] {
            hash.update((field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        hash.update(self.options.get_tcp_port().to_le_bytes());
        format!("{:x}", hash.finalize())
    }

    pub fn production(&self) -> bool {
        self.profile.as_ref().is_some_and(|p| p.production)
    }
    pub fn read_only(&self) -> bool {
        self.profile.as_ref().is_some_and(|p| p.read_only)
    }
    pub fn policy(&self) -> TransactionPolicy {
        match self.state() {
            SessionState::Ready(state) => state.policy(self.read_only()),
            SessionState::Lost => TransactionPolicy {
                finish: Decision::Block,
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
    fn observe_error(&self, error: Option<&DatabaseError>) {
        if let Some(DatabaseError::MySql(e)) = error
            && state::interrupted(e)
            && let Ok(mut slot) = self.state.lock()
        {
            *slot = SessionState::Lost;
        }
    }
    fn refresh_state(&self, conn: &mut Conn) {
        if self.disconnected() {
            return;
        }
        let state = match TransactionState::read(conn) {
            Ok(tx) => SessionState::Ready(tx),
            Err(e) if state::interrupted(&e) => SessionState::Lost,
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
    fn new(conn: Conn, options: Opts) -> Self {
        Self {
            profile: None,
            state: Mutex::new(SessionState::Ready(TransactionState::default())),
            interactive: Mutex::new(Interactive {
                conn,
                table_metadata: TableMetadataCache::default(),
            }),
            options,
            queries: Arc::default(),
            catalog: catalog::Catalog::default(),
        }
    }

    // A read may start a transaction in manual mode, including on an error path.
    fn interactive_read<T>(
        &self,
        read: impl FnOnce(&mut Interactive) -> Result<T, DatabaseError>,
    ) -> Result<T, DatabaseError> {
        let mut live = self.lock()?;
        let result = read(&mut live);
        self.observe_error(result.as_ref().err());
        if self.transaction().autocommit == Some(false) {
            self.refresh_state(&mut live.conn);
        }
        result
    }

    fn lock(&self) -> Result<MutexGuard<'_, Interactive>, DatabaseError> {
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
        assert_eq!(session.policy().finish, Decision::Block);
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
        let worker = std::thread::spawn(move || tx.send(reader.completions(&db)).unwrap());
        let first = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap()
            .unwrap();
        drop(interactive);
        worker.join().unwrap();
        let db = session.options.get_db_name().unwrap();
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
