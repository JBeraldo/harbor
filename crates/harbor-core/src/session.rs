//! Database work is synchronous. Callers schedule it off the UI thread.
mod catalog;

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
pub use catalog::CompletionSchema;
use mysql::{Conn, Opts, prelude::Queryable};
use std::sync::{Arc, Mutex, MutexGuard};

struct Interactive {
    conn: Conn,
    table_metadata: TableMetadataCache,
}

pub struct DatabaseSession {
    interactive: Mutex<Interactive>,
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
}

impl Query {
    pub fn execute(self, sql: &str) -> Result<QueryResponse, DatabaseError> {
        let mut live = self.session.lock()?;
        self.job.attach(live.conn.connection_id())?;
        live.table_metadata.clear();
        let mut batch = database::run_query_batch(&mut live.conn, sql);
        if let Err(error) = self.job.finish() {
            batch.error = Some(error);
        }
        self.session.catalog.invalidate();
        // Earlier statements may have selected a different database even on error.
        let database = live
            .conn
            .query_first::<Option<String>, _>("SELECT DATABASE()")
            .map_err(DatabaseError::from)
            .and_then(|db| {
                db.ok_or_else(|| "The server did not return the current database".into())
            });
        Ok(QueryResponse { batch, database })
    }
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
        let (conn, info) = connection::open_connection(&profile, options.clone())?;
        Ok((Self::new(conn, options), info))
    }

    pub fn from_options(options: Opts) -> Result<Self, DatabaseError> {
        Ok(Self::new(Conn::new(options.clone())?, options))
    }

    fn new(conn: Conn, options: Opts) -> Self {
        Self {
            interactive: Mutex::new(Interactive {
                conn,
                table_metadata: TableMetadataCache::default(),
            }),
            options,
            queries: Arc::default(),
            catalog: catalog::Catalog::default(),
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, Interactive>, DatabaseError> {
        self.interactive
            .lock()
            .map_err(|_| DatabaseError::Unavailable)
    }

    pub fn begin_query(self: &Arc<Self>, id: String) -> Result<Query, DatabaseError> {
        let job = self.queries.begin(id, self.options.clone())?;
        Ok(Query {
            session: self.clone(),
            job,
        })
    }

    pub fn cancel_query(&self, id: &str) -> Result<(), DatabaseError> {
        Ok(self.queries.cancel(id)?)
    }

    pub fn select_database(&self, database: &str) -> Result<Vec<String>, DatabaseError> {
        database::select_database(&mut self.lock()?.conn, database)
    }

    // Table filters may refer to console variables or uncommitted rows.
    pub fn read_page(
        &self,
        page: TablePageQuery<'_>,
        refresh: bool,
    ) -> Result<TablePage, DatabaseError> {
        let mut live = self.lock()?;
        let Interactive {
            conn,
            table_metadata,
        } = &mut *live;
        let metadata = table_metadata.get(conn, page.database, page.table, refresh)?;
        match database::read_table_page(conn, metadata, page) {
            Ok((results, cursor)) => Ok(TablePage {
                metadata: metadata.clone(),
                results,
                cursor,
            }),
            Err(error) => {
                table_metadata.clear();
                Err(error)
            }
        }
    }

    pub fn table_structure(&self, db: &str, table: &str) -> Result<TableStructure, DatabaseError> {
        let mut live = self.lock()?;
        let Interactive {
            conn,
            table_metadata,
        } = &mut *live;
        let metadata = table_metadata.get(conn, db, table, true)?.clone();
        let details = metadata::load_table_details(conn, db, table);
        Ok(TableStructure { metadata, details })
    }

    pub fn table_ddl(&self, db: &str, table: &str) -> Result<String, DatabaseError> {
        database::get_table_ddl(&mut self.lock()?.conn, db, table)
    }

    pub fn full_cell(&self, request: &CellRequest) -> Result<FullCell, DatabaseError> {
        row_ops::full_cell(&mut self.lock()?.conn, request)
    }

    pub fn preview_changes(
        &self,
        request: &TableChangeRequest,
    ) -> Result<Vec<ChangePreview>, DatabaseError> {
        database::preview_table_changes(&mut self.lock()?.conn, request)
    }

    pub fn apply_changes(&self, request: &TableChangeRequest) -> Result<usize, DatabaseError> {
        database::apply_table_changes_isolated(self.options.clone(), request)
    }

    pub fn begin_transfer(
        self: &Arc<Self>,
        tasks: &Arc<Tasks>,
        id: String,
    ) -> Result<Transfer, DatabaseError> {
        let job = tasks.begin(id, self.options.clone())?;
        Ok(Transfer {
            session: self.clone(),
            job,
        })
    }
}

pub struct Transfer {
    session: Arc<DatabaseSession>,
    job: transfer::Job,
}

impl Transfer {
    pub fn import(
        self,
        request: &ImportRequest,
        update: impl FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        let mut conn = Conn::new(self.session.options.clone())?;
        self.job.attach(&conn);
        let outcome = transfer::import_csv(&mut conn, request, &self.job.cancel, update);
        drop(self.job);
        outcome
    }

    pub fn export(
        self,
        request: &ExportRequest,
        update: impl FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        let mut live = self.session.lock()?;
        self.job.attach(&live.conn);
        let outcome = transfer::export_table(&mut live.conn, request, &self.job.cancel, update);
        // Finish any in-flight cancellation before releasing the interactive connection.
        drop(self.job);
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{Server, query, select};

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
