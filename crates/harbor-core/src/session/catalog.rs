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

#[derive(Default)]
pub struct ExplorerCatalog {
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
        size_of::<Self>() + names + groups + pairs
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
    pub fn explorer_properties(
        &self,
        kind: &str,
        db: &str,
        name: &str,
    ) -> Result<BTreeMap<String, String>, DatabaseError> {
        self.read_catalog(|conn| {
            let row: Option<(Option<String>, Option<String>)> = match kind {
                "database" => conn.exec_first("SELECT DEFAULT_CHARACTER_SET_NAME, DEFAULT_COLLATION_NAME FROM information_schema.SCHEMATA WHERE SCHEMA_NAME = ?", (db,))?,
                "table" => conn.exec_first("SELECT ENGINE, TABLE_COMMENT FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND TABLE_TYPE = 'BASE TABLE'", (db, name))?,
                "view" => conn.exec_first("SELECT VIEW_DEFINITION, NULL FROM information_schema.VIEWS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?", (db, name))?,
                "function" | "procedure" => conn.exec_first("SELECT SECURITY_TYPE, ROUTINE_COMMENT FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = ? AND ROUTINE_NAME = ? AND ROUTINE_TYPE = ?", (db, name, if kind == "function" { "FUNCTION" } else { "PROCEDURE" }))?,
                "event" => conn.exec_first("SELECT STATUS, EVENT_COMMENT FROM information_schema.EVENTS WHERE EVENT_SCHEMA = ? AND EVENT_NAME = ?", (db, name))?,
                _ => return Ok(BTreeMap::new()),
            };
            let (first, second) = row.ok_or_else(|| DatabaseError::from("Object no longer exists or is not accessible"))?;
            let mut values = BTreeMap::new();
            if let Some(value) = first { values.insert("first".into(), value); }
            if let Some(value) = second { values.insert("second".into(), value); }
            if kind == "database" || kind == "table" {
                let collations: Vec<String> = conn.query("SELECT COLLATION_NAME FROM information_schema.COLLATIONS ORDER BY COLLATION_NAME")?;
                values.insert("collations".into(), collations.join(","));
                if kind == "table" {
                    let engines: Vec<String> = conn.query("SELECT ENGINE FROM information_schema.ENGINES WHERE SUPPORT IN ('YES','DEFAULT') ORDER BY ENGINE")?;
                    values.insert("engines".into(), engines.join(","));
                    let (collation, format, opts, next): (String,String,String,Option<String>) = conn.exec_first("SELECT TABLE_COLLATION, ROW_FORMAT, CREATE_OPTIONS, CAST(AUTO_INCREMENT AS CHAR) FROM information_schema.TABLES WHERE TABLE_SCHEMA=? AND TABLE_NAME=?", (db,name))?.ok_or("Table unavailable")?;
                    values.insert("collation".into(),collation);
                    values.insert("format".into(),format.to_uppercase());
                    values.insert("checksum".into(),opts.to_lowercase().contains("checksum=1").to_string());
                    if let Some(next)=next { values.insert("next".into(),next); }
                }
            }
            Ok(values)
        })
    }
    pub fn explorer_catalog(&self, db: &str) -> Result<ExplorerCatalog, DatabaseError> {
        self.read_catalog(|conn| {
            let mut catalog = ExplorerCatalog::default();
            let objects: Vec<(String, String)> = conn.exec(
                "SELECT TABLE_NAME, TABLE_TYPE FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME",
                (db,),
            )?;
            for (name, kind) in objects {
                if kind == "VIEW" { catalog.views.push(name); } else { catalog.tables.push(name); }
            }
            let columns: Vec<(String, String, String)> = conn.exec(
                "SELECT TABLE_NAME, COLUMN_NAME, COLUMN_TYPE FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME, ORDINAL_POSITION",
                (db,),
            )?;
            for (table, name, kind) in columns {
                catalog.columns.entry(table).or_default().push((name, kind));
            }
            let triggers: Vec<(String, String)> = conn.exec(
                "SELECT EVENT_OBJECT_TABLE, TRIGGER_NAME FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = ? ORDER BY EVENT_OBJECT_TABLE, TRIGGER_NAME",
                (db,),
            )?;
            for (table, name) in triggers {
                catalog.triggers.entry(table).or_default().push(name);
            }
            let indexes: Vec<(String, String)> = conn.exec(
                "SELECT DISTINCT TABLE_NAME, INDEX_NAME FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME, INDEX_NAME", (db,),
            )?;
            for (table, name) in indexes { catalog.indexes.entry(table).or_default().push(name); }
            let constraints: Vec<(String, String, String)> = conn.exec(
                "SELECT TABLE_NAME, CONSTRAINT_NAME, CONSTRAINT_TYPE FROM information_schema.TABLE_CONSTRAINTS WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME, CONSTRAINT_NAME", (db,),
            )?;
            for (table, name, kind) in constraints { catalog.constraints.entry(table).or_default().push((name, kind)); }
            let routines: Vec<(String, String)> = conn.exec(
                "SELECT ROUTINE_NAME, ROUTINE_TYPE FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = ? ORDER BY ROUTINE_NAME", (db,),
            )?;
            for (name, kind) in routines {
                if kind == "FUNCTION" { catalog.functions.push(name); } else { catalog.procedures.push(name); }
            }
            catalog.events = conn.exec("SELECT EVENT_NAME FROM information_schema.EVENTS WHERE EVENT_SCHEMA = ? ORDER BY EVENT_NAME", (db,))?;
            Ok(catalog)
        })
    }
    // Bound metadata work to one extra connection. Never replay arbitrary profile
    // initialization SQL. A server may also allow only one connection per user.
    fn read_catalog<T>(
        &self,
        read: impl FnOnce(&mut Conn) -> Result<T, DatabaseError>,
    ) -> Result<T, DatabaseError> {
        self.ensure_connected()?;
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
        self.interactive_read(|live| read(&mut live.conn))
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
    fn explorer_catalog_separates_views_and_includes_table_children() {
        let options = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let session = DatabaseSession::from_options(options).unwrap();
        let db: String = session
            .lock()
            .unwrap()
            .conn
            .query_first("SELECT DATABASE()")
            .unwrap()
            .unwrap();
        let suffix = std::process::id();
        let table = format!("harbor_catalog_{suffix}");
        let view = format!("harbor_catalog_view_{suffix}");
        let trigger = format!("harbor_catalog_trigger_{suffix}");
        let mut conn = session.lock().unwrap();
        conn.conn
            .query_drop(format!("CREATE TABLE `{table}` (id INT)"))
            .unwrap();
        conn.conn
            .query_drop(format!("CREATE VIEW `{view}` AS SELECT id FROM `{table}`"))
            .unwrap();
        conn.conn.query_drop(format!("CREATE TRIGGER `{trigger}` BEFORE INSERT ON `{table}` FOR EACH ROW SET NEW.id = NEW.id")).unwrap();
        drop(conn);
        let catalog = session.explorer_catalog(&db).unwrap();
        let mut conn = session.lock().unwrap();
        conn.conn.query_drop(format!("DROP VIEW `{view}`")).unwrap();
        conn.conn
            .query_drop(format!("DROP TABLE `{table}`"))
            .unwrap();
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
