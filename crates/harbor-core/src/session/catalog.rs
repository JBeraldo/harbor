use super::{DatabaseError, DatabaseSession};
use crate::{
    driver::{CatalogReader, Namespace},
    table::metadata::TableMetadata,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

pub type CompletionSchema = BTreeMap<String, Vec<String>>;

#[derive(Default)]
pub struct ExplorerCatalog {
    pub schema: Option<String>,
    pub tables: Vec<String>,
    pub views: Vec<String>,
    pub columns: BTreeMap<String, Vec<(String, String)>>,
    pub triggers: BTreeMap<String, Vec<String>>,
    pub indexes: BTreeMap<String, Vec<String>>,
    pub constraints: BTreeMap<String, Vec<(String, String)>>,
    pub functions: Vec<String>,
    pub procedures: Vec<String>,
    pub events: Vec<String>,
}

impl ExplorerCatalog {
    /// Estimate owned payloads once on the catalog reader, excluding map node overhead.
    pub fn retained_bytes(&self) -> usize {
        fn strings(values: &Vec<String>) -> usize {
            values.capacity() * size_of::<String>()
                + values.iter().map(String::capacity).sum::<usize>()
        }

        let names = [
            &self.tables,
            &self.views,
            &self.functions,
            &self.procedures,
            &self.events,
        ]
        .into_iter()
        .map(strings)
        .sum::<usize>();
        let groups = self
            .triggers
            .iter()
            .chain(&self.indexes)
            .map(|(name, values)| {
                size_of::<(String, Vec<String>)>() + name.capacity() + strings(values)
            })
            .sum::<usize>();
        let pairs = self
            .columns
            .iter()
            .chain(&self.constraints)
            .map(|(name, values)| {
                size_of::<(String, Vec<(String, String)>)>()
                    + name.capacity()
                    + values.capacity() * size_of::<(String, String)>()
                    + values
                        .iter()
                        .map(|(a, b)| a.capacity() + b.capacity())
                        .sum::<usize>()
            })
            .sum::<usize>();
        size_of::<Self>()
            + self.schema.as_ref().map_or(0, String::capacity)
            + names
            + groups
            + pairs
    }
}

#[test]
fn catalog_estimate_includes_nested_buffers_and_unused_capacity() {
    let mut data = ExplorerCatalog::default();
    let empty = data.retained_bytes();
    data.tables.push(String::with_capacity(200));
    data.triggers
        .insert("users".into(), vec![String::with_capacity(300)]);
    data.columns.insert(
        "users".into(),
        vec![("name".into(), String::with_capacity(500))],
    );
    assert!(data.retained_bytes() >= empty + 1000);
}

struct Snapshot {
    database: Option<String>,
    schema_name: Option<String>,
    generation: u64,
    loaded: Instant,
    schema: Arc<CompletionSchema>,
}

#[derive(Default)]
pub(super) struct Catalog {
    reader: Mutex<Option<Box<dyn CatalogReader>>>,
    completions: Mutex<Option<Snapshot>>,
    generation: AtomicU64,
}

impl Catalog {
    pub(super) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::Release);
    }
}

impl DatabaseSession {
    pub fn completion_generation(&self) -> u64 {
        self.catalog.generation.load(Ordering::Acquire)
    }

    pub fn explorer_properties<'a>(
        &self,
        kind: &str,
        ns: impl Into<Namespace<'a>>,
        name: &str,
    ) -> Result<BTreeMap<String, String>, DatabaseError> {
        self.read_catalog(|conn| conn.properties(kind, ns.into(), name))
    }
    pub fn explorer_catalog<'a>(
        &self,
        ns: impl Into<Namespace<'a>>,
    ) -> Result<ExplorerCatalog, DatabaseError> {
        self.read_catalog(|conn| conn.objects(ns.into()))
    }

    // One optional dedicated reader per session. Drop its lock before falling
    // back to the interactive connection and never retry a failed read.
    fn read_catalog<T>(
        &self,
        read: impl FnOnce(&mut dyn CatalogReader) -> Result<T, DatabaseError>,
    ) -> Result<T, DatabaseError> {
        self.ensure_connected()?;
        let mut reader = self
            .catalog
            .reader
            .lock()
            .map_err(|_| DatabaseError::Unavailable)?;
        if reader.is_none() {
            *reader = self.driver.open_catalog();
        }
        if let Some(conn) = reader.as_deref_mut() {
            let result = read(conn);
            if result.is_err() {
                *reader = None;
            }
            return result;
        }
        drop(reader);
        self.interactive_read(|live| read(live.catalog()?))
    }

    pub fn list_tables<'a>(
        &self,
        ns: impl Into<Namespace<'a>>,
    ) -> Result<Vec<String>, DatabaseError> {
        self.read_catalog(|conn| conn.list_tables(ns.into()))
    }

    pub fn schema_metadata<'a>(
        &self,
        ns: impl Into<Namespace<'a>>,
    ) -> Result<BTreeMap<String, TableMetadata>, DatabaseError> {
        self.read_catalog(|conn| conn.schema_metadata(ns.into()))
    }

    pub fn completions<'a>(
        &self,
        ns: impl Into<Namespace<'a>>,
    ) -> Result<Arc<CompletionSchema>, DatabaseError> {
        let ns = ns.into();
        // Hold this lock through the load so simultaneous tab restores share one query.
        let mut cached = self
            .catalog
            .completions
            .lock()
            .map_err(|_| DatabaseError::Unavailable)?;
        let generation = self.catalog.generation.load(Ordering::Acquire);
        if let Some(snapshot) = cached.as_ref()
            && snapshot.database.as_deref() == ns.database
            && snapshot.schema_name.as_deref() == ns.schema
            && snapshot.generation == generation
            && snapshot.loaded.elapsed() < Duration::from_secs(30)
        {
            return Ok(snapshot.schema.clone());
        }
        let schema = Arc::new(self.read_catalog(|conn| conn.completions(ns))?);
        *cached = Some(Snapshot {
            database: ns.database.map(str::to_owned),
            schema_name: ns.schema.map(str::to_owned),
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
    use mysql::{Conn, Opts, OptsBuilder, prelude::Queryable};

    #[test]
    #[ignore = "requires a disposable MYSQL_TEST_URL"]
    fn explorer_catalog_separates_views_and_includes_table_children() {
        let options = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let mut conn = Conn::new(options.clone()).unwrap();
        let session = DatabaseSession::from_options(options).unwrap();
        let db: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
        let suffix = std::process::id();
        let table = format!("harbor_catalog_{suffix}");
        let view = format!("harbor_catalog_view_{suffix}");
        let trigger = format!("harbor_catalog_trigger_{suffix}");
        conn.query_drop(format!("CREATE TABLE `{table}` (id INT)"))
            .unwrap();
        conn.query_drop(format!("CREATE VIEW `{view}` AS SELECT id FROM `{table}`"))
            .unwrap();
        conn.query_drop(format!(
            "CREATE TRIGGER `{trigger}` BEFORE INSERT ON `{table}` FOR EACH ROW SET NEW.id = NEW.id"
        ))
        .unwrap();
        let catalog = session.explorer_catalog(&db).unwrap();
        let page = session
            .read_page(
                crate::database::TablePageQuery {
                    database: &db,
                    schema: None,
                    table: &view,
                    filter_expression: None,
                    sort_column: Some("id"),
                    sort_descending: false,
                    page_size: 50,
                    offset: 0,
                    equality_filters: &[],
                    cell_filters: &[],
                    cursor: None,
                },
                false,
            )
            .unwrap();
        assert_eq!(page.results.columns, ["id"]);
        assert!(session.table_structure(&db, &view).unwrap().details.is_ok());
        assert!(session.table_ddl(&db, &view).unwrap().contains("VIEW"));
        conn.query_drop(format!("DROP VIEW `{view}`")).unwrap();
        conn.query_drop(format!("DROP TABLE `{table}`")).unwrap();
        assert!(catalog.tables.contains(&table));
        assert!(!catalog.tables.contains(&view));
        assert!(catalog.views.contains(&view));
        assert_eq!(catalog.columns[&table][0].0, "id");
        assert!(catalog.triggers[&table].contains(&trigger));
    }

    #[test]
    #[ignore = "requires a disposable MYSQL_TEST_URL"]
    fn catalog_uses_the_initialized_session_when_a_profile_has_startup_sql() {
        let options = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let options = OptsBuilder::from_opts(options).init(vec!["SET @harbor_initial = 1"]);
        let session = Arc::new(DatabaseSession::from_options(options.into()).unwrap());
        let run = |sql| {
            session
                .begin_query("init".into())
                .unwrap()
                .execute(sql)
                .unwrap()
                .batch
        };
        assert!(run("SET @harbor_initial = 2").error.is_none());
        let db = session.lock().unwrap().current_database().unwrap().unwrap();
        session.list_tables(&db).unwrap();
        assert!(session.catalog.reader.lock().unwrap().is_none());
        assert_eq!(run("SELECT @harbor_initial").results[0].rows[0], ["2"]);
    }
}
