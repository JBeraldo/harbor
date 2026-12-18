use super::*;
use crate::table::metadata;

pub(super) fn database(ns: Namespace<'_>) -> Result<&str, DatabaseError> {
    match (ns.database, ns.schema) {
        (Some(a), Some(b)) if a != b => Err(DatabaseError::Unsupported(
            "separate database and schema names",
        )),
        (Some(name), _) | (_, Some(name)) => Ok(name),
        _ => Err(DatabaseError::Validation("Choose a database.".into())),
    }
}

impl CatalogReader for Conn {
    fn properties(
        &mut self,
        kind: &str,
        ns: Namespace<'_>,
        name: &str,
    ) -> Result<BTreeMap<String, String>, DatabaseError> {
        let db = database(ns)?;
        let row: Option<(Option<String>, Option<String>)> = match kind {
            "database" => self.exec_first(
                "SELECT DEFAULT_CHARACTER_SET_NAME, DEFAULT_COLLATION_NAME \
                 FROM information_schema.SCHEMATA \
                 WHERE SCHEMA_NAME = ?",
                (db,),
            )?,
            "table" => self.exec_first(
                "SELECT ENGINE, TABLE_COMMENT \
                 FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND TABLE_TYPE = 'BASE TABLE'",
                (db, name),
            )?,
            "view" => self.exec_first(
                "SELECT VIEW_DEFINITION, NULL \
                 FROM information_schema.VIEWS \
                 WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
                (db, name),
            )?,
            "function" | "procedure" => self.exec_first(
                "SELECT SECURITY_TYPE, ROUTINE_COMMENT \
                 FROM information_schema.ROUTINES \
                 WHERE ROUTINE_SCHEMA = ? AND ROUTINE_NAME = ? AND ROUTINE_TYPE = ?",
                (
                    db,
                    name,
                    if kind == "function" {
                        "FUNCTION"
                    } else {
                        "PROCEDURE"
                    },
                ),
            )?,
            "event" => self.exec_first(
                "SELECT STATUS, EVENT_COMMENT \
                 FROM information_schema.EVENTS \
                 WHERE EVENT_SCHEMA = ? AND EVENT_NAME = ?",
                (db, name),
            )?,
            _ => return Ok(BTreeMap::new()),
        };
        let (first, second) =
            row.ok_or_else(|| DatabaseError::from("Object no longer exists or is not accessible"))?;
        let mut values = BTreeMap::new();
        if let Some(value) = first {
            values.insert("first".into(), value);
        }
        if let Some(value) = second {
            values.insert("second".into(), value);
        }
        if kind == "database" || kind == "table" {
            let collations: Vec<String> = self.query(
                "SELECT COLLATION_NAME \
                 FROM information_schema.COLLATIONS \
                 ORDER BY COLLATION_NAME",
            )?;
            values.insert("collations".into(), collations.join(","));
            if kind == "table" {
                let engines: Vec<String> = self.query(
                    "SELECT ENGINE \
                 FROM information_schema.ENGINES \
                 WHERE SUPPORT IN ('YES','DEFAULT') \
                 ORDER BY ENGINE",
                )?;
                values.insert("engines".into(), engines.join(","));
                let (collation, format, opts, next): (String,String,String,Option<String>) = self.exec_first(
                "SELECT TABLE_COLLATION, ROW_FORMAT, CREATE_OPTIONS, CAST(AUTO_INCREMENT AS CHAR) \
                 FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA=? AND TABLE_NAME=?",
                (db,name),
            )?.ok_or("Table unavailable")?;
                values.insert("collation".into(), collation);
                values.insert("format".into(), format.to_uppercase());
                values.insert(
                    "checksum".into(),
                    opts.to_lowercase().contains("checksum=1").to_string(),
                );
                if let Some(next) = next {
                    values.insert("next".into(), next);
                }
            }
        }
        Ok(values)
    }
    fn objects(&mut self, ns: Namespace<'_>) -> Result<ExplorerCatalog, DatabaseError> {
        let db = database(ns)?;
        let mut catalog = ExplorerCatalog::default();
        let objects: Vec<(String, String)> = self.exec(
            "SELECT TABLE_NAME, TABLE_TYPE \
                 FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = ? \
                 ORDER BY TABLE_NAME",
            (db,),
        )?;
        for (name, kind) in objects {
            if kind == "VIEW" {
                catalog.views.push(name);
            } else {
                catalog.tables.push(name);
            }
        }
        let columns: Vec<(String, String, String)> = self.exec(
            "SELECT TABLE_NAME, COLUMN_NAME, COLUMN_TYPE \
                 FROM information_schema.COLUMNS \
                 WHERE TABLE_SCHEMA = ? \
                 ORDER BY TABLE_NAME, ORDINAL_POSITION",
            (db,),
        )?;
        for (table, name, kind) in columns {
            catalog.columns.entry(table).or_default().push((name, kind));
        }
        let triggers: Vec<(String, String)> = self.exec(
            "SELECT EVENT_OBJECT_TABLE, TRIGGER_NAME \
                 FROM information_schema.TRIGGERS \
                 WHERE TRIGGER_SCHEMA = ? \
                 ORDER BY EVENT_OBJECT_TABLE, TRIGGER_NAME",
            (db,),
        )?;
        for (table, name) in triggers {
            catalog.triggers.entry(table).or_default().push(name);
        }
        let indexes: Vec<(String, String)> = self.exec(
            "SELECT DISTINCT TABLE_NAME, INDEX_NAME \
                 FROM information_schema.STATISTICS \
                 WHERE TABLE_SCHEMA = ? \
                 ORDER BY TABLE_NAME, INDEX_NAME",
            (db,),
        )?;
        for (table, name) in indexes {
            catalog.indexes.entry(table).or_default().push(name);
        }
        let constraints: Vec<(String, String, String)> = self.exec(
            "SELECT TABLE_NAME, CONSTRAINT_NAME, CONSTRAINT_TYPE \
                 FROM information_schema.TABLE_CONSTRAINTS \
                 WHERE TABLE_SCHEMA = ? \
                 ORDER BY TABLE_NAME, CONSTRAINT_NAME",
            (db,),
        )?;
        for (table, name, kind) in constraints {
            catalog
                .constraints
                .entry(table)
                .or_default()
                .push((name, kind));
        }
        let routines: Vec<(String, String)> = self.exec(
            "SELECT ROUTINE_NAME, ROUTINE_TYPE \
                 FROM information_schema.ROUTINES \
                 WHERE ROUTINE_SCHEMA = ? \
                 ORDER BY ROUTINE_NAME",
            (db,),
        )?;
        for (name, kind) in routines {
            if kind == "FUNCTION" {
                catalog.functions.push(name);
            } else {
                catalog.procedures.push(name);
            }
        }
        catalog.events = self.exec(
            "SELECT EVENT_NAME \
                 FROM information_schema.EVENTS \
                 WHERE EVENT_SCHEMA = ? \
                 ORDER BY EVENT_NAME",
            (db,),
        )?;
        Ok(catalog)
    }
    fn list_tables(&mut self, ns: Namespace<'_>) -> Result<Vec<String>, DatabaseError> {
        let db = database(ns)?;
        Ok(self.exec(
            "SELECT TABLE_NAME FROM information_schema.TABLES \
                 WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME",
            (db,),
        )?)
    }
    fn schema_metadata(
        &mut self,
        ns: Namespace<'_>,
    ) -> Result<BTreeMap<String, TableMetadata>, DatabaseError> {
        metadata::load_schema_metadata(self, database(ns)?)
    }
    fn completions(&mut self, ns: Namespace<'_>) -> Result<CompletionSchema, DatabaseError> {
        let db = database(ns)?;
        let rows: Vec<(String, String)> = self.exec(
            "SELECT TABLE_NAME, COLUMN_NAME FROM information_schema.COLUMNS \
                 WHERE TABLE_SCHEMA = ? ORDER BY TABLE_NAME, ORDINAL_POSITION",
            (db,),
        )?;
        let mut schema = CompletionSchema::new();
        for (table, name) in rows {
            schema.entry(table).or_default().push(name);
        }

        Ok(schema)
    }
}

#[test]
fn mysql_does_not_silently_ignore_a_distinct_schema() {
    assert!(
        database(Namespace {
            database: Some("app"),
            schema: Some("internal")
        })
        .is_err()
    );
    assert_eq!(
        database(Namespace {
            database: None,
            schema: Some("app")
        })
        .unwrap(),
        "app"
    );
}
