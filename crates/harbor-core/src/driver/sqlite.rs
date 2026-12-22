//! SQLite files and private in-memory databases share one live connection.
mod backup;
mod catalog;
mod results;
mod tables;
#[cfg(test)]
mod tests;

use super::*;
use crate::{connection::DatabaseEngine, profiles::ConnectionProfile};
use results::collect_page;
use rusqlite::{Connection as Sqlite, OpenFlags};
use sha2::{Digest, Sha256};
use std::{
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

struct SqliteDriver {
    production: bool,
    read_only: bool,
    timeout: Duration,
    target: String,
}

struct Live {
    conn: Sqlite,
    timeout: Duration,
    cancelled: Arc<AtomicBool>,
}

impl Live {
    #[cfg(test)]
    fn in_memory() -> rusqlite::Result<Self> {
        Ok(Self::new(
            Sqlite::open_in_memory()?,
            Duration::from_secs(30),
        ))
    }

    fn new(conn: Sqlite, timeout: Duration) -> Self {
        Self {
            conn,
            timeout,
            cancelled: Arc::default(),
        }
    }
}

pub(super) fn connect(
    profile: ConnectionProfile,
) -> Result<(DatabaseSession, ConnectionInfo), DatabaseError> {
    let start = Instant::now();
    let result = open(&profile);
    crate::diagnostics::connection(start, result.is_ok());
    let (driver, conn) = result?;
    let live = Live::new(conn, driver.timeout);
    let session = DatabaseSession::new(driver, live);
    session.initialize()?;
    let info = ConnectionInfo {
        profile_name: profile.name,
        host: profile.sqlite_path,
        port: 0,
        engine: DatabaseEngine::Sqlite,
        databases: vec!["main".into()],
        selected_database: Some("main".into()),
    };
    Ok((session, info))
}

fn open(profile: &ConnectionProfile) -> Result<(SqliteDriver, Sqlite), DatabaseError> {
    let timeout = Duration::from_secs(profile.query_timeout_seconds);
    let flags = if profile.read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE
    };
    let mut conn = Sqlite::open_with_flags(
        &profile.sqlite_path,
        flags | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    if !profile.read_only && conn.is_readonly("main")? {
        return Err(DatabaseError::Validation(
            "SQLite opened this file without write access. Enable Read-only to connect.".into(),
        ));
    }
    conn.busy_timeout(timeout.min(Duration::from_secs(5)))?;
    // Opening a file alone doesn't check that it contains a SQLite database.
    conn.query_row("SELECT count(*) FROM main.sqlite_schema", [], |_| Ok(()))?;
    conn.pragma_update(None, "foreign_keys", true)?;
    if profile.read_only {
        conn.pragma_update(None, "query_only", true)?;
    }
    if !profile.init_sql.trim().is_empty() {
        with_timeout(&mut conn, timeout, |db| {
            Ok(db.execute_batch(&profile.init_sql)?)
        })?;
    }

    let mut hash = Sha256::new();
    hash.update(b"sqlite\0");
    if profile.sqlite_path == ":memory:" {
        // Reopening this profile creates an unrelated database.
        use std::hash::BuildHasher;
        hash.update(
            std::hash::RandomState::new()
                .hash_one(&profile.id)
                .to_le_bytes(),
        );
    } else {
        hash.update(
            std::fs::canonicalize(&profile.sqlite_path)?
                .as_os_str()
                .as_encoded_bytes(),
        );
    }
    Ok((
        SqliteDriver {
            production: profile.production,
            read_only: profile.read_only,
            timeout,
            target: crate::digest_hex(&hash.finalize()),
        },
        conn,
    ))
}

// Startup and grid filters run outside the console job's cancellation worker.
fn with_timeout<T>(
    conn: &mut Sqlite,
    timeout: Duration,
    run: impl FnOnce(&Sqlite) -> Result<T, DatabaseError>,
) -> Result<T, DatabaseError> {
    let start = Instant::now();
    conn.progress_handler(1000, Some(move || start.elapsed() >= timeout))?;
    let result = run(conn);
    conn.progress_handler(0, None::<fn() -> bool>)?;
    match result {
        Err(DatabaseError::Sqlite(e))
            if e.sqlite_error_code() == Some(rusqlite::ErrorCode::OperationInterrupted) =>
        {
            Err(DatabaseError::Timeout)
        }
        other => other,
    }
}

impl Driver for SqliteDriver {
    fn production(&self) -> bool {
        self.production
    }
    fn read_only(&self) -> bool {
        self.read_only
    }
    fn recovery_target(&self) -> String {
        self.target.clone()
    }
    fn query_timeout(&self) -> Duration {
        self.timeout
    }
    fn connection_lost(&self, error: &DatabaseError) -> bool {
        matches!(error, DatabaseError::Disconnected)
    }
    fn transaction_sql(&self, command: TransactionCommand) -> &'static str {
        match command {
            TransactionCommand::Begin => "BEGIN",
            TransactionCommand::Commit => "COMMIT",
            TransactionCommand::Rollback => "ROLLBACK",
        }
    }
    fn read_only_query(&self, sql: &str) -> bool {
        let Ok(mut words) = crate::sql::sqlite_tokens(sql) else {
            return false;
        };
        if words.last() == Some(&";") {
            words.pop();
        }
        // WITH may introduce DML. Never allow another statement or a PRAGMA
        // here, even when SQLite reports the operation as read-only.
        let mut words = words.as_slice();
        if words
            .first()
            .is_some_and(|w| w.eq_ignore_ascii_case("EXPLAIN"))
        {
            words = &words[1..];
            if let [q, p, rest @ ..] = words
                && q.eq_ignore_ascii_case("QUERY")
                && p.eq_ignore_ascii_case("PLAN")
            {
                words = rest;
            }
        }
        words.first().is_some_and(|w| {
            ["SELECT", "WITH", "VALUES"]
                .iter()
                .any(|k| w.eq_ignore_ascii_case(k))
        }) && !words.iter().any(|w| {
            // INTO catches REPLACE INTO while allowing the replace() function.
            [";", "INSERT", "UPDATE", "DELETE", "INTO"]
                .iter()
                .any(|k| w.eq_ignore_ascii_case(k))
                || w.contains('\0')
                || w.trim_matches(['"', '\'', '`', '[', ']'])
                    .eq_ignore_ascii_case("load_extension")
        })
    }
    fn preserves_schema(&self, sql: &str) -> bool {
        self.read_only_query(sql)
    }
    fn streamable_query(&self, sql: &str) -> Result<bool, DatabaseError> {
        Ok(self.read_only_query(sql)
            && crate::sql::sqlite_tokens(sql)?.first().is_some_and(|w| {
                w.eq_ignore_ascii_case("SELECT") || w.eq_ignore_ascii_case("WITH")
            }))
    }
}

impl Connection for Live {
    fn database_file(
        &mut self,
        db: &str,
        path: &Path,
        restore: bool,
        options: &BackupOptions,
    ) -> Result<(), DatabaseError> {
        self.backup_file(db, path, restore, options)
    }
    fn stream(
        &mut self,
        sql: &str,
        path: &Path,
        out: &mut File,
        safe: bool,
        cancel: &AtomicBool,
    ) -> Result<u64, DatabaseError> {
        self.stream_query(sql, path, out, safe, cancel)
    }
    fn export(
        &mut self,
        request: &ExportRequest,
        cancel: &AtomicBool,
        update: &mut dyn FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        self.export_selection(request, cancel, update)
    }
    fn writer(&mut self) -> Result<&mut dyn Writer, DatabaseError> {
        if !self.conn.is_autocommit() {
            return Err(DatabaseError::Transaction(
                "Finish the SQLite console transaction before editing or importing.",
            ));
        }
        Ok(self)
    }
    fn interrupt(&self) -> Interrupt {
        // SQLite interrupts running statements only. Latch the request across
        // the gaps between statements until the next job attaches.
        self.cancelled.store(false, Ordering::Relaxed);
        let cancelled = self.cancelled.clone();
        let handle = self.conn.get_interrupt_handle();
        Box::new(move || {
            cancelled.store(true, Ordering::Relaxed);
            handle.interrupt();
            Ok(())
        })
    }
    fn execute(&mut self, sql: &str, preview_bytes: usize) -> QueryBatch {
        let mut batch = QueryBatch::default();
        batch.error = self.run(sql, preview_bytes, &mut batch).err();
        batch
    }
    fn current_database(&mut self) -> Result<Option<String>, DatabaseError> {
        Ok(Some("main".into()))
    }
    fn transaction_state(&mut self) -> Result<TransactionState, DatabaseError> {
        let auto = self.conn.is_autocommit();
        Ok(TransactionState {
            autocommit: Some(auto),
            active: Some(!auto),
            failed: false,
        })
    }
    fn catalog(&mut self) -> Result<&mut dyn CatalogReader, DatabaseError> {
        Ok(self)
    }
    fn tables(&mut self) -> Result<&mut dyn Tables, DatabaseError> {
        Ok(self)
    }
    fn select_database(&mut self, db: &str) -> Result<Vec<String>, DatabaseError> {
        self.list_tables(db.into())
    }
}
