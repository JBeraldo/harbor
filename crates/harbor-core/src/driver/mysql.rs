//! Shared wire protocol and dialect adapter for MySQL and MariaDB.
mod backup;
mod catalog;
mod tables;

use super::*;
use crate::{
    connection::{self, DatabaseEngine},
    database,
    profiles::ConnectionProfile,
    table::metadata::TableMetadataCache,
    transfer,
};
use ::mysql::{Conn, DriverError, Error as MySqlError, Opts, OptsBuilder, prelude::Queryable};
use std::sync::{Arc, atomic::Ordering};

struct MySqlDriver {
    options: Arc<Opts>,
    profile: Option<(ConnectionProfile, DatabaseEngine)>,
}

struct Live {
    conn: Conn,
    options: Arc<Opts>,
    table_metadata: TableMetadataCache,
}

impl MySqlDriver {
    fn session(self, conn: Conn) -> DatabaseSession {
        let live = Live {
            conn,
            options: self.options.clone(),
            table_metadata: Default::default(),
        };
        DatabaseSession::new(self, live)
    }
}

pub(super) fn connect_saved(
    profiles: &ProfileStore,
    profile: ConnectionProfile,
    password: Option<String>,
) -> Result<(DatabaseSession, ConnectionInfo), DatabaseError> {
    let password = match password {
        Some(password) => password,
        None => profiles.get_password(&profile.id)?.ok_or_else(|| {
            DatabaseError::Validation(
                "No password is saved for this connection. Enter it in Connection Manager.".into(),
            )
        })?,
    };
    connect(profile, &password)
}

fn connect(
    profile: ConnectionProfile,
    password: &str,
) -> Result<(DatabaseSession, ConnectionInfo), DatabaseError> {
    let options =
        connection::connection_options(&profile, password).map_err(DatabaseError::Validation)?;
    let start = std::time::Instant::now();
    let result = connection::open_connection(&profile, options.clone());
    crate::diagnostics::connection(start, result.is_ok());
    let (conn, info) = result?;
    let driver = MySqlDriver {
        options: Arc::new(options),
        profile: Some((profile, info.engine)),
    };
    let session = driver.session(conn);
    session.initialize()?;
    Ok((session, info))
}

impl DatabaseSession {
    /// Low-level MySQL connection for callers with preconfigured protocol options.
    pub fn from_options(options: Opts) -> Result<Self, DatabaseError> {
        let conn = Conn::new(options.clone()).map_err(DatabaseError::Connection)?;
        Ok(MySqlDriver {
            options: Arc::new(options),
            profile: None,
        }
        .session(conn))
    }
}

impl Driver for MySqlDriver {
    fn production(&self) -> bool {
        self.profile.as_ref().is_some_and(|(p, _)| p.production)
    }
    fn read_only(&self) -> bool {
        self.profile.as_ref().is_some_and(|(p, _)| p.read_only)
    }
    fn recovery_target(&self) -> String {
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

    fn query_timeout(&self) -> Duration {
        self.options
            .get_read_timeout()
            .copied()
            .unwrap_or(Duration::from_secs(30))
    }

    fn connection_lost(&self, error: &DatabaseError) -> bool {
        matches!(error, DatabaseError::MySql(e) if interrupted(e))
    }

    fn transaction_sql(&self, command: TransactionCommand) -> &'static str {
        match command {
            TransactionCommand::Begin => "START TRANSACTION",
            TransactionCommand::Commit => "COMMIT",
            TransactionCommand::Rollback => "ROLLBACK",
        }
    }
    fn read_only_query(&self, sql: &str) -> bool {
        crate::sql::read_only_query(sql)
    }
    fn streamable_query(&self, sql: &str) -> Result<bool, DatabaseError> {
        Ok(self.read_only_query(sql)
            && crate::sql::tokens(sql, true)?.first().is_some_and(|w| {
                w.eq_ignore_ascii_case("SELECT") || w.eq_ignore_ascii_case("WITH")
            }))
    }
    fn preserves_schema(&self, sql: &str) -> bool {
        crate::sql::preserves_schema(sql)
    }
    fn open_catalog(&self) -> Option<Box<dyn CatalogReader>> {
        if !self.options.get_init().is_empty() {
            return None;
        }
        Some(Box::new(Conn::new((*self.options).clone()).ok()?))
    }
    fn open_import(&self) -> Result<Box<dyn ImportConnection>, DatabaseError> {
        let conn = Conn::new((*self.options).clone()).map_err(DatabaseError::Connection)?;
        Ok(Box::new(Importer {
            conn,
            options: self.options.clone(),
        }))
    }
    fn apply_changes(&self, request: &TableChangeRequest) -> Result<usize, DatabaseError> {
        database::apply_table_changes_isolated((*self.options).clone(), request)
    }
    fn database_file(
        &self,
        db: &str,
        path: &Path,
        restore: bool,
        options: &BackupOptions,
    ) -> Result<(), DatabaseError> {
        self.run_tool(db, path, restore, options)
    }
}

impl Connection for Live {
    fn interrupt(&self) -> Interrupt {
        interrupt(self.options.clone(), self.conn.connection_id())
    }
    fn execute(&mut self, sql: &str, preview_bytes: usize) -> QueryBatch {
        database::run_with_budget(&mut self.conn, sql, preview_bytes)
    }
    fn current_database(&mut self) -> Result<Option<String>, DatabaseError> {
        self.conn
            .query_first::<Option<String>, _>("SELECT DATABASE()")?
            .ok_or_else(|| "The server did not return the current database".into())
    }

    fn transaction_state(&mut self) -> Result<TransactionState, DatabaseError> {
        let Some((auto, maria)) = self.conn.query_first::<(bool, bool), _>(
            "SELECT @@session.autocommit, VERSION() LIKE '%MariaDB%'",
        )?
        else {
            return Ok(TransactionState::default());
        };
        let sql = if maria {
            "SELECT @@in_transaction"
        } else {
            // Do not report idle if transaction instrumentation is unavailable.
            "SELECT EXISTS(SELECT 1 FROM performance_schema.events_transactions_current e
             WHERE e.THREAD_ID=t.THREAD_ID AND e.STATE='ACTIVE' AND e.AUTOCOMMIT='NO')
             FROM performance_schema.threads t WHERE t.PROCESSLIST_ID=CONNECTION_ID()
             AND t.INSTRUMENTED='YES'
             AND EXISTS (SELECT 1 FROM performance_schema.setup_instruments WHERE NAME='transaction' AND ENABLED='YES')
             AND (SELECT COUNT(*) FROM performance_schema.setup_consumers WHERE NAME IN ('global_instrumentation','thread_instrumentation','events_transactions_current') AND ENABLED='YES')=3"
        };
        let active = match self.conn.query_first(sql) {
            Err(e) if interrupted(&e) => return Err(e.into()),
            other => other.ok().flatten(),
        };
        Ok(TransactionState {
            autocommit: Some(auto),
            active,
        })
    }
    fn invalidate_metadata(&mut self) {
        self.table_metadata.clear();
    }
    fn catalog(&mut self) -> Result<&mut dyn CatalogReader, DatabaseError> {
        Ok(&mut self.conn)
    }
    fn tables(&mut self) -> Result<&mut dyn Tables, DatabaseError> {
        Ok(self)
    }
    fn select_database(&mut self, db: &str) -> Result<Vec<String>, DatabaseError> {
        database::select_database(&mut self.conn, db)
    }
    fn stream(
        &mut self,
        sql: &str,
        path: &Path,
        out: &mut File,
        safe: bool,
        cancel: &AtomicBool,
    ) -> Result<u64, DatabaseError> {
        let query = self.conn.exec_iter(sql, ())?;
        Ok(transfer::stream::write_rows(
            query,
            path,
            "query_result",
            out,
            safe,
            |_| {
                if cancel.load(Ordering::Relaxed) {
                    Err("Query export interrupted".into())
                } else {
                    Ok(())
                }
            },
        )?)
    }
    fn export(
        &mut self,
        request: &ExportRequest,
        cancel: &AtomicBool,
        update: &mut dyn FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        transfer::export_table(&mut self.conn, request, cancel, update)
    }
}

struct Importer {
    conn: Conn,
    options: Arc<Opts>,
}
impl ImportConnection for Importer {
    fn interrupt(&self) -> Interrupt {
        interrupt(self.options.clone(), self.conn.connection_id())
    }
    fn import(
        &mut self,
        request: &ImportRequest,
        cancel: &AtomicBool,
        update: &mut dyn FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        transfer::import_csv(&mut self.conn, request, cancel, update)
    }
}

// SQL errors such as denied access to Performance Schema leave the connection usable.
fn interrupted(error: &MySqlError) -> bool {
    matches!(
        error,
        MySqlError::IoError(_)
            | MySqlError::CodecError(_)
            | MySqlError::TlsError(_)
            | MySqlError::DriverError(DriverError::PacketOutOfSync | DriverError::UnexpectedPacket)
    )
}

fn interrupt(options: Arc<Opts>, connection_id: u32) -> Interrupt {
    Box::new(move || kill_query((*options).clone(), connection_id))
}
fn kill_query(options: Opts, connection_id: u32) -> Result<(), String> {
    // This connection never waits for the console's connection mutex.
    let options = OptsBuilder::from_opts(options)
        .db_name(None::<String>)
        .init(Vec::<String>::new())
        .tcp_connect_timeout(Some(Duration::from_secs(3)))
        .read_timeout(Some(Duration::from_secs(3)))
        .write_timeout(Some(Duration::from_secs(3)));
    let mut control = Conn::new(options).map_err(|error| error.to_string())?;
    control
        .query_drop(format!("KILL QUERY {connection_id}"))
        .map_err(|error| error.to_string())
}
#[test]
fn cancellation_sends_kill_over_an_independent_mysql_connection() {
    use crate::{
        query::control::Queries,
        test_support::{Server, ok, query},
    };
    use std::sync::mpsc;
    let (send, receive) = mpsc::channel();
    let server = Server::start(move |stream| {
        assert_eq!(query(stream), "KILL QUERY 42");
        ok(stream, 1, false);
        send.send(()).unwrap();
    });
    let queries = Arc::new(Queries::default());
    let job = queries
        .begin("query".into(), Some(Duration::from_secs(30)))
        .unwrap();
    job.attach(interrupt(Arc::new(server.options.clone()), 42))
        .unwrap();
    queries.cancel("query").unwrap();
    receive.recv_timeout(Duration::from_secs(2)).unwrap();
    assert!(job.finish().is_err());
    server.finish();
}
