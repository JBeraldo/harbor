use super::{DatabaseError, DatabaseSession};
use crate::table::metadata::{self, TableMetadata};
use mysql::{Conn, prelude::Queryable};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub type CompletionSchema = BTreeMap<String, Vec<String>>;

struct Snapshot {
    database: String,
    generation: u64,
    loaded: Instant,
    schema: Arc<CompletionSchema>,
}

#[derive(Default)]
pub(super) struct Catalog {
    reader: Mutex<Option<Conn>>,
    completions: Mutex<Option<Snapshot>>,
    generation: AtomicU64,
}

impl Catalog {
    pub(super) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }
}

impl DatabaseSession {
    // Bound metadata work to one extra connection. Never replay arbitrary profile
    // initialization SQL. A server may also allow only one connection per user.
    fn read_catalog<T>(
        &self,
        read: impl FnOnce(&mut Conn) -> Result<T, DatabaseError>,
    ) -> Result<T, DatabaseError> {
        if self.options.get_init().is_empty() {
            let mut reader = self
                .catalog
                .reader
                .lock()
                .map_err(|_| DatabaseError::Unavailable)?;
            if reader.is_none() {
                *reader = Conn::new(self.options.clone()).ok();
            }
            if let Some(conn) = reader.as_mut() {
                let result = read(conn);
                if result.is_err() {
                    *reader = None;
                }
                return result;
            }
        }
        read(&mut self.lock()?.conn)
    }

    pub fn list_tables(&self, db: &str) -> Result<Vec<String>, DatabaseError> {
        self.read_catalog(|conn| {
            Ok(conn.exec(
                "SELECT TABLE_NAME FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME",
                (db,),
            )?)
        })
    }

    pub fn schema_metadata(
        &self,
        db: &str,
    ) -> Result<BTreeMap<String, TableMetadata>, DatabaseError> {
        self.read_catalog(|conn| metadata::load_schema_metadata(conn, db))
    }

    pub fn completions(&self, db: &str) -> Result<Arc<CompletionSchema>, DatabaseError> {
        // Hold this lock through the load so simultaneous tab restores share one query.
        let mut cached = self
            .catalog
            .completions
            .lock()
            .map_err(|_| DatabaseError::Unavailable)?;
        let generation = self.catalog.generation.load(Ordering::Acquire);
        if let Some(snapshot) = cached.as_ref()
            && snapshot.database == db
            && snapshot.generation == generation
            && snapshot.loaded.elapsed() < Duration::from_secs(30)
        {
            return Ok(snapshot.schema.clone());
        }
        let schema = self.read_catalog(|conn| {
            let rows: Vec<(String, String)> = conn.exec(
                "SELECT TABLE_NAME, COLUMN_NAME FROM information_schema.COLUMNS \
                 WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME, ORDINAL_POSITION",
                (db,),
            )?;
            let mut schema = CompletionSchema::new();
            for (table, name) in rows {
                schema.entry(table).or_default().push(name);
            }
            Ok(Arc::new(schema))
        })?;
        *cached = Some(Snapshot {
            database: db.into(),
            generation,
            loaded: Instant::now(),
            schema: schema.clone(),
        });
        Ok(schema)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mysql::{Opts, OptsBuilder};

    #[test]
    #[ignore = "requires a disposable MYSQL_TEST_URL"]
    fn catalog_uses_the_initialized_session_when_a_profile_has_startup_sql() {
        let options = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let options = OptsBuilder::from_opts(options).init(vec!["SET @harbor_initial = 1"]);
        let session = DatabaseSession::from_options(options.into()).unwrap();
        session
            .lock()
            .unwrap()
            .conn
            .query_drop("SET @harbor_initial = 2")
            .unwrap();
        let value: Option<u64> = session
            .read_catalog(|conn| Ok(conn.query_first("SELECT @harbor_initial")?))
            .unwrap();
        assert_eq!(value, Some(2));
    }
}
