use super::*;

const RELATIONS: &str = "
    SELECT c.relname, c.relkind::text
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
    ORDER BY c.relname";

const COLUMNS: &str = "
    SELECT c.relname, a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod)
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid
    WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
      AND a.attnum > 0 AND NOT a.attisdropped
    ORDER BY c.relname, a.attnum";

impl Live {
    pub(super) fn schema_for(&mut self, ns: Namespace<'_>) -> Result<String, DatabaseError> {
        if ns.database.is_some_and(|db| db != self.database) {
            return Err(DatabaseError::Validation(
                "Connect to the requested PostgreSQL database first.".into(),
            ));
        }
        if let Some(schema) = ns.schema {
            return Ok(schema.to_owned());
        }
        self.run(
            self.client
                .query_one("SELECT pg_catalog.current_schema()", &[]),
        )??
        .try_get::<_, Option<String>>(0)?
        .ok_or_else(|| {
            DatabaseError::Validation("No schema is available in the current search path.".into())
        })
    }
}

impl CatalogReader for Live {
    fn properties(
        &mut self,
        _kind: &str,
        _ns: Namespace<'_>,
        _name: &str,
    ) -> Result<BTreeMap<String, String>, DatabaseError> {
        Err(DatabaseError::Unsupported("PostgreSQL object properties"))
    }

    fn objects(&mut self, ns: Namespace<'_>) -> Result<ExplorerCatalog, DatabaseError> {
        let schema = self.schema_for(ns)?;
        let mut catalog = ExplorerCatalog::default();
        for row in self.query(RELATIONS, &[&schema])? {
            let name = row.try_get(0)?;
            match row.try_get::<_, &str>(1)? {
                "v" | "m" => catalog.views.push(name),
                _ => catalog.tables.push(name),
            }
        }
        for row in self.query(COLUMNS, &[&schema])? {
            catalog
                .columns
                .entry(row.try_get(0)?)
                .or_default()
                .push((row.try_get(1)?, row.try_get(2)?));
        }
        for row in self.query(
            "
            SELECT c.relname, i.relname, NULL::text
            FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            JOIN pg_catalog.pg_index x ON x.indrelid = c.oid
            JOIN pg_catalog.pg_class i ON i.oid = x.indexrelid
            WHERE n.nspname = $1
            UNION ALL
            SELECT c.relname, f.conname, CASE f.contype
                WHEN 'p' THEN 'PRIMARY KEY' WHEN 'u' THEN 'UNIQUE' WHEN 'c' THEN 'CHECK'
                WHEN 'f' THEN 'FOREIGN KEY' WHEN 'x' THEN 'EXCLUDE' ELSE f.contype::text END
            FROM pg_catalog.pg_class c
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            JOIN pg_catalog.pg_constraint f ON f.conrelid = c.oid
            WHERE n.nspname = $1 ORDER BY 1, 2",
            &[&schema],
        )? {
            let table = row.try_get(0)?;
            let name = row.try_get(1)?;
            if let Some(kind) = row.try_get(2)? {
                catalog
                    .constraints
                    .entry(table)
                    .or_default()
                    .push((name, kind));
            } else {
                catalog.indexes.entry(table).or_default().push(name);
            }
        }
        for row in self.query(
            "SELECT c.relname, t.tgname
             FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_class c ON c.oid=t.tgrelid
             JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace
             WHERE n.nspname=$1 AND NOT t.tgisinternal ORDER BY c.relname,t.tgname",
            &[&schema],
        )? {
            catalog
                .triggers
                .entry(row.try_get(0)?)
                .or_default()
                .push(row.try_get(1)?);
        }
        for row in self.query(
            "SELECT DISTINCT p.proname, p.prokind='p'
             FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace
             WHERE n.nspname=$1 AND p.prokind IN ('f','p','w') ORDER BY 1",
            &[&schema],
        )? {
            let group = if row.try_get(1)? {
                &mut catalog.procedures
            } else {
                &mut catalog.functions
            };
            group.push(row.try_get(0)?);
        }
        catalog.schema = Some(schema);
        Ok(catalog)
    }

    fn list_tables(&mut self, ns: Namespace<'_>) -> Result<Vec<String>, DatabaseError> {
        let schema = self.schema_for(ns)?;
        self.query(RELATIONS, &[&schema])?
            .iter()
            .map(|row| row.try_get(0).map_err(DatabaseError::from))
            .collect()
    }

    fn schema_metadata(
        &mut self,
        ns: Namespace<'_>,
    ) -> Result<BTreeMap<String, TableMetadata>, DatabaseError> {
        let schema = self.schema_for(ns)?;
        self.schema_tables(&schema)
    }

    fn completions(&mut self, ns: Namespace<'_>) -> Result<CompletionSchema, DatabaseError> {
        let schema = self.schema_for(ns)?;
        let mut result = CompletionSchema::new();
        for row in self.query(COLUMNS, &[&schema])? {
            result
                .entry(row.try_get(0)?)
                .or_default()
                .push(row.try_get(1)?);
        }
        Ok(result)
    }
}
