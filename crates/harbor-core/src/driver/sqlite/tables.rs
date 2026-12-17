use super::{catalog::require_main, *};
use crate::{
    database::{MAX_RESULT_ROWS, SqlValue},
    table::metadata::{
        ColumnInfo, ForeignKey, ForeignKeyRules, IndexColumnDetails, IndexInfo, TableDetails,
    },
};
use rusqlite::{params_from_iter, types::Value};

fn quote(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

// A filter must stay inside its enclosing parentheses.
fn validate_filter(filter: &str) -> Result<(), DatabaseError> {
    if filter.len() > 2_000 {
        return Err(DatabaseError::Validation(
            "Filter expression is too long".into(),
        ));
    }
    let mut rest = filter;
    let mut depth = 0;
    let invalid = || {
        DatabaseError::Validation(
            "Enter one SQLite filter expression without comments or parameters.".into(),
        )
    };
    for token in crate::sql::sqlite_tokens(filter).map_err(|_| invalid())? {
        // The tokenizer omits comments. Only whitespace may separate tokens here.
        rest = rest.trim_start().strip_prefix(token).ok_or_else(invalid)?;
        match token {
            "(" => depth += 1,
            ")" if depth > 0 => depth -= 1,
            ")" | ";" | "?" | ":" | "@" | "$" | "\0" => return Err(invalid()),
            _ => {}
        }
    }
    if depth != 0 || !rest.trim().is_empty() {
        return Err(invalid());
    }
    Ok(())
}

fn parameter(value: &SqlValue) -> Result<Value, DatabaseError> {
    let invalid = || DatabaseError::Validation("Invalid SQLite filter value".into());
    Ok(match value {
        SqlValue::Null => Value::Null,
        SqlValue::Int(s) | SqlValue::UInt(s) => Value::Integer(s.parse().map_err(|_| invalid())?),
        SqlValue::Float(s) | SqlValue::Double(s) => Value::Real(s.parse().map_err(|_| invalid())?),
        SqlValue::Text(text) => Value::Text(text.clone()),
        SqlValue::Bytes(bytes) => Value::Blob(bytes.clone()),
        SqlValue::Date(_) | SqlValue::Time(_) => return Err(invalid()),
    })
}

impl Tables for Live {
    fn read_page(
        &mut self,
        page: TablePageQuery<'_>,
        _refresh: bool,
    ) -> Result<TablePage, DatabaseError> {
        if !(1..=MAX_RESULT_ROWS).contains(&page.page_size) {
            return Err(DatabaseError::Validation(format!(
                "Page size must be between 1 and {MAX_RESULT_ROWS}"
            )));
        }
        let metadata = self.structure(page.database, page.table)?.metadata;
        let order = metadata
            .order_columns(page.sort_column, page.sort_descending)
            .map_err(DatabaseError::Validation)?;
        let mut conditions = Vec::new();
        let mut args = Vec::new();
        if let Some(filter) = page
            .filter_expression
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            validate_filter(filter)?;
            conditions.push(format!("({filter})"));
        }
        for filter in page.equality_filters {
            if !metadata
                .columns
                .iter()
                .any(|c| c.name.eq_ignore_ascii_case(&filter.column))
            {
                return Err(DatabaseError::Validation(
                    "Related column no longer exists".into(),
                ));
            }
            conditions.push(format!("{} IS ?", quote(&filter.column)));
            args.push(parameter(&filter.value)?);
        }
        let mut sql = format!("SELECT * FROM main.{}", quote(page.table));
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        sql.push_str(" ORDER BY ");
        for (i, column) in order.iter().enumerate() {
            if i > 0 {
                sql.push_str(", ");
            }
            sql.push_str(&quote(column.name));
            if column.descending {
                sql.push_str(" DESC");
            }
        }
        sql.push_str(" LIMIT ? OFFSET ?");
        args.push(Value::Integer((page.page_size + 1) as i64));
        args.push(Value::Integer(page.offset.try_into().map_err(|_| {
            DatabaseError::Validation("SQLite offset out of range".into())
        })?));

        let mut results = with_timeout(&mut self.conn, self.timeout, |conn| {
            let mut statement = conn.prepare(&sql)?;
            let columns = statement.column_names().map(str::to_owned).collect();
            let mut rows = statement.query(params_from_iter(args))?;
            collect_page(&mut rows, columns, page.page_size, &metadata)
        })?;
        for (json, column) in results.json_columns.iter_mut().zip(&metadata.columns) {
            *json = column.column_type.eq_ignore_ascii_case("json");
        }
        Ok(TablePage {
            metadata,
            results,
            cursor: None,
        })
    }

    fn structure(&mut self, db: &str, table: &str) -> Result<TableStructure, DatabaseError> {
        require_main(db.into())?;
        let mut metadata = TableMetadata::default();
        let mut details = TableDetails {
            engine: Some("SQLite".into()),
            collation: None,
            auto_increment: None,
            row_format: None,
            create_options: String::new(),
            checks: Vec::new(),
            checks_error: None,
            foreign_key_rules: BTreeMap::new(),
            index_details: BTreeMap::new(),
        };
        self.columns(table, &mut metadata)?;
        self.indexes(table, &mut metadata, &mut details)?;
        self.foreign_keys(table, &mut metadata, &mut details)?;
        Ok(TableStructure {
            metadata,
            details: Ok(details),
        })
    }

    fn ddl(&mut self, db: &str, table: &str) -> Result<String, DatabaseError> {
        require_main(db.into())?;
        Ok(self.conn.query_row(
            "SELECT sql FROM main.sqlite_schema WHERE name = ? COLLATE NOCASE AND type IN ('table', 'view')",
            [table], |row| row.get(0),
        )?)
    }

    fn full_cell(&mut self, _: &CellRequest) -> Result<FullCell, DatabaseError> {
        Err(DatabaseError::Unsupported("loading full SQLite cells"))
    }

    fn preview_changes(
        &mut self,
        _: &TableChangeRequest,
    ) -> Result<Vec<ChangePreview>, DatabaseError> {
        Err(DatabaseError::Unsupported("SQLite grid edits"))
    }
}

impl Live {
    fn columns(&self, table: &str, metadata: &mut TableMetadata) -> Result<(), DatabaseError> {
        // Only a rowid alias implies NOT NULL on ordinary SQLite tables. Other
        // primary keys have a separate backing index and can allow nulls.
        let mut statement = self.conn.prepare(
            r#"SELECT name, type, "notnull" OR (pk = 1 AND type = 'INTEGER' COLLATE NOCASE
                       AND NOT EXISTS (SELECT 1 FROM main.pragma_index_list(?1, 'main') WHERE origin = 'pk')),
                      dflt_value, pk, hidden
               FROM main.pragma_table_xinfo(?1, 'main') WHERE hidden != 1 ORDER BY cid"#,
        )?;
        let mut rows = statement.query([table])?;
        let mut primary = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let position: i64 = row.get(4)?;
            if position > 0 {
                primary.insert(position, name.clone());
            }
            metadata.columns.push(ColumnInfo {
                name,
                column_type: row.get(1)?,
                nullable: !row.get::<_, bool>(2)?,
                default_value: row.get(3)?,
                extra: match row.get::<_, i64>(5)? {
                    2 => "VIRTUAL GENERATED".into(),
                    3 => "STORED GENERATED".into(),
                    _ => String::new(),
                },
            });
        }
        if metadata.columns.is_empty() {
            return Err("Table no longer exists or is not accessible".into());
        }
        if !primary.is_empty() {
            metadata.indexes.push(IndexInfo {
                name: "PRIMARY".into(),
                unique: true,
                directions: vec![None; primary.len()],
                columns: primary.into_values().collect(),
            });
        }
        Ok(())
    }

    fn indexes(
        &self,
        table: &str,
        metadata: &mut TableMetadata,
        details: &mut TableDetails,
    ) -> Result<(), DatabaseError> {
        let mut statement = self.conn.prepare(
            r#"SELECT i.name, i."unique", x.name, x.desc
               FROM main.pragma_index_list(?, 'main') i
               CROSS JOIN main.pragma_index_xinfo(i.name, 'main') x
               WHERE i.origin != 'pk' AND x.key = 1 ORDER BY i.name, x.seqno"#,
        )?;
        let mut rows = statement.query([table])?;
        while let Some(row) = rows.next()? {
            let name: String = row.get(0)?;
            let column: Option<String> = row.get(2)?;
            let descending: bool = row.get(3)?;
            let detail = details.index_details.entry(name.clone()).or_default();
            if detail.columns.is_empty() {
                metadata.indexes.push(IndexInfo {
                    name,
                    unique: row.get(1)?,
                    columns: Vec::new(),
                    directions: Vec::new(),
                });
            }
            if let Some(index) = metadata.indexes.last_mut() {
                index
                    .columns
                    .push(column.clone().unwrap_or_else(|| "(expression)".into()));
                index.directions.push(Some(descending));
            }
            detail.columns.push(IndexColumnDetails {
                name: column,
                prefix_length: None,
                direction: Some(if descending { "D" } else { "A" }.into()),
            });
        }
        Ok(())
    }

    fn foreign_keys(
        &self,
        table: &str,
        metadata: &mut TableMetadata,
        details: &mut TableDetails,
    ) -> Result<(), DatabaseError> {
        // REFERENCES parent without a column list uses the parent's primary key in key order.
        let mut statement = self.conn.prepare(
            r#"SELECT f.id, f."from", f."table",
                      coalesce(f."to", (SELECT name FROM main.pragma_table_xinfo(f."table", 'main') WHERE pk = f.seq + 1)),
                      f.on_update, f.on_delete, f.seq
               FROM main.pragma_foreign_key_list(?, 'main') f ORDER BY f.id, f.seq"#,
        )?;
        let mut rows = statement.query([table])?;
        while let Some(row) = rows.next()? {
            if row.get::<_, i64>(6)? == 0 {
                let name = format!("fk_{}", row.get::<_, i64>(0)?);
                details.foreign_key_rules.insert(
                    name.clone(),
                    ForeignKeyRules {
                        update_rule: row.get(4)?,
                        delete_rule: row.get(5)?,
                    },
                );
                metadata.foreign_keys.push(ForeignKey {
                    name,
                    columns: Vec::new(),
                    referenced_database: "main".into(),
                    referenced_table: row.get(2)?,
                    referenced_columns: Vec::new(),
                });
            }
            if let Some(key) = metadata.foreign_keys.last_mut() {
                key.columns.push(row.get(1)?);
                if let Some(column) = row.get(3)? {
                    key.referenced_columns.push(column);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::EqualityFilter;

    fn page(table: &str) -> TablePageQuery<'_> {
        TablePageQuery {
            database: "main",
            table,
            filter_expression: None,
            sort_column: None,
            sort_descending: false,
            page_size: 2,
            offset: 0,
            equality_filters: &[],
            cursor: None,
        }
    }

    #[test]
    fn reads_quoted_tables_views_and_bound_filters() -> Result<(), DatabaseError> {
        let mut db = Live::in_memory()?;
        db.conn.execute_batch(
            r#"CREATE TABLE "a""b" (id INTEGER PRIMARY KEY, "key" TEXT, val BLOB);
               INSERT INTO "a""b" VALUES (1, 'a;--', NULL), (2, 'a;--', X'0102'), (3, 'z', NULL);
               CREATE VIEW v AS SELECT * FROM "a""b";
               CREATE TEMP TABLE v(wrong);"#,
        )?;
        let mut request = page("a\"b");
        request.sort_column = Some("key");
        request.sort_descending = true;
        let first = db.read_page(request, false)?;
        assert!(!first.metadata.columns[0].nullable);
        let first = first.results;
        assert_eq!(first.rows[0][0], "3");
        assert_eq!(first.rows[1][0], "1");
        assert!(first.truncated);
        assert!(first.null_cells[1][2]);
        let mut request = page("v");
        request.offset = 1;
        request.filter_expression = Some("key = 'a;--'");
        let filters = [EqualityFilter {
            column: "key".into(),
            value: SqlValue::Text("a;--".into()),
        }];
        request.equality_filters = &filters;
        let second = db.read_page(request, false)?.results;
        assert_eq!(second.rows, [["2", "a;--", "0x0102"]]);
        assert!(!second.truncated);
        assert!(db.ddl("main", "v")?.starts_with("CREATE VIEW"));
        assert!(db.ddl("main", "a\"b")?.starts_with("CREATE TABLE"));
        Ok(())
    }

    #[test]
    fn browses_read_only_files_with_a_separate_sql_namespace() -> Result<(), DatabaseError> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("quoted 'name;.db");
        Sqlite::open(&path)?.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY, data JSON);
             INSERT INTO items VALUES(1, '{}');",
        )?;
        let mut profile =
            ConnectionProfile::sqlite("read".into(), "Test".into(), path.to_str().unwrap().into());
        profile.read_only = true;
        let (session, _) = connect(profile)?;
        assert_eq!(session.explorer_catalog("main")?.tables, ["items"]);
        let result = session.read_page(page("items"), false)?.results;
        assert_eq!(result.rows, [["1", "{}"]]);
        assert_eq!(result.json_columns, [false, true]);
        assert!(session.table_ddl(path.to_str().unwrap(), "items").is_err());
        Ok(())
    }

    #[test]
    fn metadata_preserves_key_order_and_foreign_key_actions() -> Result<(), DatabaseError> {
        let mut db = Live::in_memory()?;
        db.conn.execute_batch(
            "CREATE TABLE parent(a INT, b INT, PRIMARY KEY(b, a)) WITHOUT ROWID;
             CREATE TABLE child(x, y, z AS (x+y) STORED, FOREIGN KEY(x,y) REFERENCES parent ON DELETE CASCADE);
             CREATE INDEX child_idx ON child(y DESC, lower(x));",
        )?;
        let parent = db.structure("main", "parent")?;
        assert_eq!(parent.metadata.primary_key(), ["b", "a"]);
        let child = db.structure("main", "child")?;
        assert!(child.metadata.columns[2].extra.contains("STORED"));
        assert_eq!(child.metadata.indexes[0].columns, ["y", "(expression)"]);
        let fk = &child.metadata.foreign_keys[0];
        assert_eq!(fk.columns, ["x", "y"]);
        assert_eq!(fk.referenced_columns, ["b", "a"]);
        let details = child.details?;
        assert_eq!(details.foreign_key_rules[&fk.name].delete_rule, "CASCADE");
        assert_eq!(
            details.index_details["child_idx"].columns[0]
                .direction
                .as_deref(),
            Some("D")
        );
        Ok(())
    }

    #[test]
    fn follows_composite_keys_without_converting_blobs_to_text() -> Result<(), DatabaseError> {
        let mut db = Live::in_memory()?;
        db.conn.execute_batch(
            "CREATE TABLE parent(code TEXT, token BLOB, PRIMARY KEY(code, token));
             CREATE TABLE child(code TEXT, token BLOB, FOREIGN KEY(code, token) REFERENCES parent);
             INSERT INTO parent VALUES ('009', X'3132'), ('009', '12');
             INSERT INTO child VALUES ('009', X'3132');",
        )?;
        let child = db.read_page(page("child"), false)?;
        let fk = &child.metadata.foreign_keys[0];
        let values = &child.results.foreign_key_values[0];
        let filters: Vec<_> = fk
            .columns
            .iter()
            .zip(&fk.referenced_columns)
            .map(|(source, target)| EqualityFilter {
                column: target.clone(),
                value: values[source].clone(),
            })
            .collect();
        let mut parent = page("parent");
        parent.equality_filters = &filters;
        assert_eq!(
            db.read_page(parent, false)?.results.rows,
            [["009", "0x3132"]]
        );
        Ok(())
    }

    #[test]
    fn timed_out_filter_leaves_the_session_usable() -> Result<(), DatabaseError> {
        let mut db = Live::in_memory()?;
        db.conn
            .execute_batch("CREATE TABLE t(x); INSERT INTO t VALUES(1)")?;
        db.timeout = Duration::ZERO;
        let mut request = page("t");
        request.filter_expression = Some(
            "(WITH RECURSIVE seq(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM seq WHERE n<100000)
              SELECT sum(n) FROM seq) > 0",
        );
        assert!(matches!(
            db.read_page(request, false),
            Err(DatabaseError::Timeout)
        ));
        let batch = db.execute(
            "WITH RECURSIVE t(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM t WHERE n<1000)
             SELECT max(n) FROM t",
            1024,
        );
        assert_eq!(batch.results[0].rows, [["1000"]]);
        Ok(())
    }

    #[test]
    fn rejects_invalid_pages_and_unsafe_filters() -> Result<(), DatabaseError> {
        let mut db = Live::in_memory()?;
        db.conn.execute_batch("CREATE TABLE t(x)")?;
        for filter in [
            "1; DROP TABLE t",
            "1 --comment",
            "1 /*",
            "1) UNION SELECT 2 WHERE (1",
        ] {
            let mut request = page("t");
            request.filter_expression = Some(filter);
            assert!(db.read_page(request, false).is_err());
        }
        let mut request = page("t");
        request.sort_column = Some("x; DROP TABLE t");
        assert!(db.read_page(request, false).is_err());
        let mut request = page("t");
        request.page_size = 501;
        assert!(db.read_page(request, false).is_err());
        assert!(db.ddl("other", "t").is_err());
        assert!(db.ddl("main", "t").is_ok());
        Ok(())
    }
}
