use super::*;

pub(super) fn require_main(ns: Namespace<'_>) -> Result<(), DatabaseError> {
    if [ns.database, ns.schema]
        .into_iter()
        .flatten()
        .any(|name| !name.eq_ignore_ascii_case("main"))
    {
        return Err(DatabaseError::Unsupported(
            "browsing SQLite databases other than main",
        ));
    }
    Ok(())
}

impl Live {
    fn relations(&self, ns: Namespace<'_>) -> Result<Vec<(String, bool)>, DatabaseError> {
        require_main(ns)?;
        let mut statement = self.conn.prepare(
            "SELECT name, type = 'view' FROM main.pragma_table_list
             WHERE schema = 'main' AND type != 'shadow' AND name NOT GLOB 'sqlite_*'
             ORDER BY name",
        )?;
        Ok(statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?)
    }

    fn visit_columns(
        &self,
        relations: &[(String, bool)],
        mut visit: impl FnMut(&str, String, String, bool),
    ) -> Result<(), DatabaseError> {
        let mut statement = self.conn.prepare(
            "SELECT name, type, pk = 1 FROM main.pragma_table_xinfo(?, 'main')
             WHERE hidden != 1 ORDER BY cid",
        )?;
        for (name, view) in relations {
            let mut rows = statement.query([name])?;
            loop {
                match rows.next() {
                    Ok(Some(row)) => visit(name, row.get(0)?, row.get(1)?, row.get(2)?),
                    Ok(None) => break,
                    // A view may still refer to a dropped table. Keep the rest of
                    // the schema browsable, and surface the error on opening it.
                    Err(e)
                        if *view && e.sqlite_error_code() == Some(rusqlite::ErrorCode::Unknown) =>
                    {
                        break;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(())
    }
}

impl CatalogReader for Live {
    fn properties(
        &mut self,
        _kind: &str,
        ns: Namespace<'_>,
        _name: &str,
    ) -> Result<BTreeMap<String, String>, DatabaseError> {
        require_main(ns)?;
        Err(DatabaseError::Unsupported("SQLite object properties"))
    }

    fn objects(&mut self, ns: Namespace<'_>) -> Result<ExplorerCatalog, DatabaseError> {
        let mut catalog = ExplorerCatalog::default();
        let relations = self.relations(ns)?;
        self.visit_columns(&relations, |table, column, kind, primary| {
            if primary {
                catalog
                    .constraints
                    .entry(table.to_owned())
                    .or_default()
                    .push(("PRIMARY".into(), "PRIMARY KEY".into()));
            }
            catalog
                .columns
                .entry(table.to_owned())
                .or_default()
                .push((column, kind));
        })?;
        for (name, view) in relations {
            if view {
                catalog.views.push(name);
            } else {
                catalog.tables.push(name);
            }
        }
        let mut statement = self.conn.prepare(
            "SELECT tbl_name, name, type = 'trigger' FROM main.sqlite_schema
             WHERE type IN ('index', 'trigger') AND name NOT GLOB 'sqlite_*'
             ORDER BY tbl_name, name",
        )?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let children = if row.get(2)? {
                &mut catalog.triggers
            } else {
                &mut catalog.indexes
            };
            children.entry(row.get(0)?).or_default().push(row.get(1)?);
        }
        Ok(catalog)
    }

    fn list_tables(&mut self, ns: Namespace<'_>) -> Result<Vec<String>, DatabaseError> {
        Ok(self
            .relations(ns)?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }

    fn schema_metadata(
        &mut self,
        ns: Namespace<'_>,
    ) -> Result<BTreeMap<String, TableMetadata>, DatabaseError> {
        self.relations(ns)?
            .into_iter()
            .filter(|(_, view)| !view)
            .map(|(table, _)| {
                let metadata = self.structure("main", &table)?.metadata;
                Ok((table, metadata))
            })
            .collect()
    }

    fn completions(&mut self, ns: Namespace<'_>) -> Result<CompletionSchema, DatabaseError> {
        let mut schema = CompletionSchema::new();
        self.visit_columns(&self.relations(ns)?, |table, column, _, _| {
            schema.entry(table.to_owned()).or_default().push(column);
        })?;
        Ok(schema)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_and_completions_use_main_on_the_live_connection() -> Result<(), DatabaseError> {
        let mut db = Live::in_memory()?;
        db.conn.execute_batch(
            "BEGIN;
             CREATE TABLE items(id INTEGER PRIMARY KEY AUTOINCREMENT, x TEXT, len AS (length(x)));
             CREATE INDEX by_value ON items(x);
             CREATE TRIGGER trim_item AFTER INSERT ON items BEGIN SELECT 1; END;
             CREATE VIEW summary AS SELECT len FROM items;
             CREATE VIEW broken AS SELECT * FROM absent;
             CREATE TEMP TABLE summary(hidden TEXT);
             CREATE TEMP TABLE items(hidden TEXT);",
        )?;
        let ns = "main".into();
        assert_eq!(db.list_tables(ns)?, ["broken", "items", "summary"]);
        let catalog = db.objects(ns)?;
        assert_eq!(catalog.tables, ["items"]);
        assert!(!catalog.columns.contains_key("broken"));
        assert_eq!(catalog.views, ["broken", "summary"]);
        assert_eq!(catalog.triggers["items"], ["trim_item"]);
        assert_eq!(catalog.indexes["items"], ["by_value"]);
        assert_eq!(catalog.columns["items"][1], ("x".into(), "TEXT".into()));
        assert_eq!(db.completions(ns)?["items"], ["id", "x", "len"]);
        assert_eq!(db.completions(ns)?["summary"], ["len"]);
        let schema = db.schema_metadata(ns)?;
        assert_eq!(schema.len(), 1);
        assert_eq!(schema["items"].primary_key(), ["id"]);
        assert!(db.objects("temp".into()).is_err());
        assert!(
            db.completions(Namespace {
                database: Some("main"),
                schema: Some("other")
            })
            .is_err()
        );
        db.conn.execute_batch("ROLLBACK")?;
        assert!(db.list_tables(ns)?.is_empty());
        Ok(())
    }
}
