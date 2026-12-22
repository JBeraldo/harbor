//! PostgreSQL sessions keep one interactive connection to a fixed database.
//! Grid changes and CSV imports use isolated connections.
mod backup;
mod catalog;
#[cfg(test)]
mod live_tests;
mod results;
mod tables;
mod transport;

use super::*;
use crate::{connection::DatabaseEngine, profiles::ConnectionProfile};
use sha2::{Digest, Sha256};
use tokio_postgres::{Client, SimpleQueryMessage, error::SqlState, types::ToSql};
use tokio_postgres_rustls::MakeRustlsConnect;

struct PostgresDriver(ConnectionProfile, String);

struct Live {
    client: Client,
    runtime: tokio::runtime::Runtime,
    worker: tokio::task::JoinHandle<Result<(), tokio_postgres::Error>>,
    deadline: Duration,
    tls: MakeRustlsConnect,
    database: String,
    protected: bool,
}

pub(super) fn connect(
    mut profile: ConnectionProfile,
    password: &str,
) -> Result<(DatabaseSession, ConnectionInfo), DatabaseError> {
    let start = std::time::Instant::now();
    let live = transport::open(&profile, password);
    crate::diagnostics::connection(start, live.is_ok());
    let live = live?;
    profile.database.clone_from(&live.database);
    let info = ConnectionInfo {
        engine: DatabaseEngine::Postgres,
        profile_name: profile.name.clone(),
        host: profile.host.clone(),
        port: profile.port,
        databases: vec![live.database.clone()],
        selected_database: Some(live.database.clone()),
    };
    let session = DatabaseSession::new(PostgresDriver(profile, password.into()), live);
    session.initialize()?;
    Ok((session, info))
}

// COPY to/from the client changes the wire protocol. A simple-query consumer
// cannot send CopyData or CopyDone, so the server would wait for input.
fn check_copy(sql: &str) -> Result<(), DatabaseError> {
    if !sql
        .as_bytes()
        .windows(4)
        .any(|w| w.eq_ignore_ascii_case(b"copy"))
    {
        return Ok(());
    }
    let words = crate::sql::postgres_tokens(sql);
    let uses_stdio =
        |word: &str| word.eq_ignore_ascii_case("stdin") || word.eq_ignore_ascii_case("stdout");
    let copy = match words {
        Ok(words) => words.split(|w| *w == ";").any(|stmt| {
            stmt.first().is_some_and(|w| w.eq_ignore_ascii_case("copy"))
                && stmt.iter().any(|w| uses_stdio(w))
        }),
        Err(_) => sql
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(uses_stdio),
    };
    if copy {
        return Err(DatabaseError::Unsupported(
            "PostgreSQL COPY over the console connection",
        ));
    }
    Ok(())
}

impl Live {
    // A dropped request can still be running server-side. Retire the connection
    // if the cancellation grace period expires instead of queuing more work.
    fn run<T>(&self, future: impl Future<Output = T>) -> Result<T, DatabaseError> {
        self.runtime
            .block_on(async {
                tokio::time::timeout(self.deadline + Duration::from_secs(3), future).await
            })
            .map_err(|_| {
                self.worker.abort();
                DatabaseError::Disconnected
            })
    }

    fn query(
        &mut self,
        sql: &str,
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Vec<tokio_postgres::Row>, DatabaseError> {
        Ok(self.run(self.client.query(sql, params))??)
    }
}

impl Connection for Live {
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
    fn interrupt(&self) -> Interrupt {
        let token = self.client.cancel_token();
        let tls = self.tls.clone();
        let handle = self.runtime.handle().clone();
        Box::new(move || {
            handle.block_on(async {
                tokio::time::timeout(Duration::from_secs(3), token.cancel_query(tls.clone()))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())
            })
        })
    }

    fn execute(&mut self, sql: &str, preview_bytes: usize) -> QueryBatch {
        if let Err(error) = check_copy(sql) {
            return QueryBatch {
                error: Some(error),
                ..Default::default()
            };
        }
        self.run(results::execute(&self.client, sql, preview_bytes))
            .unwrap_or_else(|error| QueryBatch {
                error: Some(error),
                ..Default::default()
            })
    }

    fn current_database(&mut self) -> Result<Option<String>, DatabaseError> {
        Ok(Some(self.database.clone()))
    }

    fn transaction_state(&mut self) -> Result<TransactionState, DatabaseError> {
        // Use one simple-query message. In autocommit PostgreSQL starts the
        // transaction at this statement's timestamp. An explicit transaction
        // retains the timestamp of its earlier BEGIN, even before its first write.
        let probe = "SELECT pg_catalog.transaction_timestamp() OPERATOR(pg_catalog.<>) pg_catalog.statement_timestamp()";
        let active = match self.run(self.client.simple_query(probe))? {
            Ok(messages) => messages.iter().find_map(|message| match message {
                SimpleQueryMessage::Row(row) => match row.get(0) {
                    Some("t") => Some(true),
                    Some("f") => Some(false),
                    _ => None,
                },
                _ => None,
            }),
            // COMMIT in this state succeeds at the protocol level but rolls
            // everything back. Keep the transaction open for savepoint recovery.
            Err(e) if e.code() == Some(&SqlState::IN_FAILED_SQL_TRANSACTION) => {
                return Ok(TransactionState {
                    active: Some(true),
                    autocommit: Some(true),
                    failed: true,
                });
            }
            Err(e) => return Err(e.into()),
        };
        Ok(TransactionState {
            active,
            autocommit: Some(true),
            failed: false,
        })
    }

    fn tables(&mut self) -> Result<&mut dyn Tables, DatabaseError> {
        Ok(self)
    }

    fn catalog(&mut self) -> Result<&mut dyn CatalogReader, DatabaseError> {
        Ok(self)
    }
}

impl Driver for PostgresDriver {
    fn database_file(
        &self,
        _: &mut dyn Connection,
        db: &str,
        path: &Path,
        restore: bool,
        options: &BackupOptions,
    ) -> Result<(), DatabaseError> {
        self.run_tool(db, path, restore, options)
    }
    fn open_writer(&self) -> Result<Option<Box<dyn Writer>>, DatabaseError> {
        let mut live = transport::open(&self.0, &self.1)?;
        if live.transaction_state()?.active != Some(false) {
            return Err(DatabaseError::Transaction(
                "Initialization left a transaction open.",
            ));
        }
        Ok(Some(Box::new(live)))
    }

    fn production(&self) -> bool {
        self.0.production
    }

    fn read_only(&self) -> bool {
        self.0.read_only
    }

    fn recovery_target(&self) -> String {
        let profile = &self.0;
        let mut hash = Sha256::new();
        hash.update(b"postgres");
        hash.update(profile.port.to_le_bytes());
        for field in [
            &profile.host,
            &profile.socket_path,
            &profile.username,
            &profile.database,
        ] {
            hash.update((field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        crate::digest_hex(&hash.finalize())
    }

    fn query_timeout(&self) -> Duration {
        Duration::from_secs(self.0.query_timeout_seconds)
    }

    fn connection_lost(&self, error: &DatabaseError) -> bool {
        matches!(error, DatabaseError::Postgres(e) if e.is_closed()
            || e.code().is_some_and(|code| code.code().starts_with("08"))
            || e.as_db_error().is_some_and(|db| matches!(db.severity(), "FATAL" | "PANIC")))
    }

    fn transaction_sql(&self, command: TransactionCommand) -> &'static str {
        match command {
            TransactionCommand::Begin => "BEGIN",
            TransactionCommand::Commit => "COMMIT",
            TransactionCommand::Rollback => "ROLLBACK",
        }
    }

    fn starts_with_commit(&self, sql: &str) -> bool {
        // Only inspect the leading command. Later statements may use dollar
        // quotes, or a ROLLBACK TO may legitimately precede a COMMIT.
        let mut rest = sql.as_bytes();
        let mut depth = 0usize;
        loop {
            match rest {
                [b'/', b'*', tail @ ..] => {
                    depth += 1;
                    rest = tail;
                }
                [b'*', b'/', tail @ ..] if depth > 0 => {
                    depth -= 1;
                    rest = tail;
                }
                [c, tail @ ..] if depth > 0 || c.is_ascii_whitespace() || *c == b';' => {
                    rest = tail;
                }
                [b'-', b'-', tail @ ..] => {
                    let Some(end) = tail.iter().position(|c| matches!(c, b'\r' | b'\n')) else {
                        return false;
                    };
                    rest = &tail[end..];
                }
                _ => break,
            }
        }
        let word = rest
            .split(|c| c.is_ascii() && !c.is_ascii_alphanumeric() && !matches!(c, b'_' | b'$'))
            .next()
            .unwrap_or_default();
        word.eq_ignore_ascii_case(b"COMMIT") || word.eq_ignore_ascii_case(b"END")
    }

    fn read_only_query(&self, sql: &str) -> bool {
        Self::is_read(sql)
    }

    fn streamable_query(&self, sql: &str) -> Result<bool, DatabaseError> {
        Ok(self.read_only_query(sql)
            && crate::sql::postgres_tokens(sql)?.first().is_some_and(|w| {
                w.eq_ignore_ascii_case("SELECT") || w.eq_ignore_ascii_case("WITH")
            }))
    }

    fn preserves_schema(&self, sql: &str) -> bool {
        self.read_only_query(sql)
    }
}

impl PostgresDriver {
    fn is_read(sql: &str) -> bool {
        // The server also starts read-only profiles with default_transaction_read_only.
        let Ok(mut words) = crate::sql::postgres_tokens(sql) else {
            return false;
        };
        if words.last() == Some(&";") {
            words.pop();
        }
        let mut words = words.as_slice();
        if words
            .first()
            .is_some_and(|word| word.eq_ignore_ascii_case("EXPLAIN"))
        {
            words = &words[1..];
        }
        const READS: &[&str] = &["SELECT", "WITH", "VALUES", "SHOW"];
        const WRITES_OR_LOCKS: &[&str] = &[
            ";", "INTO", "INSERT", "UPDATE", "DELETE", "MERGE", "COPY", "FOR", "LOCK", "CALL",
            "DO", "CREATE", "DROP", "ALTER", "TRUNCATE", "ANALYZE",
        ];
        // Only allow familiar expressions before an opening parenthesis.
        // Unknown functions can write, change settings or take locks.
        const EXPRESSIONS: &[&str] = &[
            "AS",
            "SELECT",
            "WITH",
            "WHERE",
            "FROM",
            "IN",
            "EXISTS",
            "VALUES",
            "AND",
            "OR",
            "NOT",
            "ON",
            "OVER",
            "FILTER",
            "DISTINCT",
            "CAST",
            "COUNT",
            "SUM",
            "MIN",
            "MAX",
            "AVG",
            "COALESCE",
            "LENGTH",
            "LOWER",
            "UPPER",
            "NOW",
            "VERSION",
            "CURRENT_DATABASE",
            "CURRENT_SCHEMA",
            "CURRENT_SETTING",
            "GENERATE_SERIES",
        ];
        let matches = |word: &str, keywords: &[&str]| {
            keywords
                .iter()
                .any(|keyword| word.eq_ignore_ascii_case(keyword))
        };
        words.first().is_some_and(|word| matches(word, READS))
            && !words.iter().any(|word| matches(word, WRITES_OR_LOCKS))
            && !words.windows(2).any(|pair| {
                let word = pair[0];
                pair[1] == "("
                    && (word.starts_with(['"', '_']) || word.starts_with(char::is_alphabetic))
                    && !matches(word, EXPRESSIONS)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn driver() -> PostgresDriver {
        PostgresDriver(
            serde_json::from_value(serde_json::json!({
                "id":"pg", "name":"Local", "backend":"postgres", "host":"localhost",
                "port":5432, "username":"postgres", "database":"app",
                "production":true, "readOnly":true, "queryTimeoutSeconds":12
            }))
            .unwrap(),
            String::new(),
        )
    }

    #[test]
    fn failed_transaction_guard_only_checks_the_leading_command() {
        let driver = driver();
        assert!(
            driver.starts_with_commit("/* outer /* inner */ */ ; -- retry\n CoMmIt; SELECT $$1$$")
        );
        assert!(driver.starts_with_commit("END TRANSACTION"));
        assert!(!driver.starts_with_commit("-- COMMIT\nROLLBACK TO s; COMMIT"));
        assert!(!driver.starts_with_commit("/* COMMIT */ ABORT"));
        assert!(!driver.starts_with_commit("commit_status"));
    }

    #[test]
    fn postgres_query_policy() {
        let driver = driver();
        super::super::tests::check_query_policy(
            &driver,
            "SELECT 1",
            "CREATE SCHEMA private",
            "SELECT 1; DROP SCHEMA private",
        );
        for query in [
            " select TRUE; ",
            "SELECT count(*) FROM items",
            "WITH x AS (SELECT 1) SELECT * FROM x",
            "SELECT ';' AS s",
            "SHOW transaction_read_only",
            "--read only\nSELECT 1",
            "SELECT '/*' /* comment */",
        ] {
            assert!(driver.read_only_query(query), "{query}");
        }
        assert!(driver.streamable_query("SELECT 1").unwrap());
        for sql in [
            "SELECT nextval('seq')",
            "SELECT pg_catalog.set_config('default_transaction_read_only', 'off', false)",
            "SELECT 1 # 2; DELETE FROM items",
            "SELECT 1--comment\r; DROP TABLE items",
            "SELECT 1 /* outer /* inner */ */; DROP TABLE items",
            "SELECT 1; SET TRANSACTION READ WRITE",
            "SELECT public.mutate()",
            "SELECT \"nextval\"('seq')",
            "SELECT 1 INTO items",
            "SELECT $$;$$; DELETE FROM items",
            "WITH gone AS (DELETE FROM items RETURNING *) SELECT * FROM gone",
            "SELECT 1 FOR UPDATE",
        ] {
            assert!(!driver.read_only_query(sql), "{sql}");
            assert!(!driver.preserves_schema(sql), "{sql}");
        }
    }

    #[test]
    fn console_copy_is_rejected_before_starting_the_batch() {
        for sql in [
            "COPY items FROM STDIN",
            "SELECT 1; /* x */ copy (SELECT 1) TO stdout",
        ] {
            assert!(matches!(
                check_copy(sql),
                Err(DatabaseError::Unsupported(_))
            ));
        }
        assert!(check_copy("SELECT 'COPY items FROM STDIN'").is_ok());
    }

    #[test]
    fn postgres_profile_and_transactions() {
        let driver = driver();
        assert!(driver.production());
        assert!(driver.read_only());
        assert_eq!(driver.query_timeout(), Duration::from_secs(12));
        assert_eq!(driver.transaction_sql(TransactionCommand::Begin), "BEGIN");
        assert_eq!(driver.transaction_sql(TransactionCommand::Commit), "COMMIT");
        assert_eq!(
            driver.transaction_sql(TransactionCommand::Rollback),
            "ROLLBACK"
        );
    }

    #[test]
    fn recovery_identity_is_scoped_to_account_and_database() {
        let mut driver = driver();
        let target = driver.recovery_target();
        driver.0.name = "Renamed".into();
        driver.0.init_sql = "sensitive".into();
        assert_eq!(driver.recovery_target(), target);
        driver.0.database = "other".into();
        assert_ne!(driver.recovery_target(), target);
        driver.0.database = "app".into();
        driver.0.username = "other".into();
        assert_ne!(driver.recovery_target(), target);
    }
}
