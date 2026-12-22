use super::{catalog::require_main, *};
use crate::table::changes;
use crate::transfer::stream::{Field, Output};
use crate::{
    database::{Keyset, MAX_RESULT_ROWS, Selection, SqlValue},
    sql::quote_standard_identifier as quote,
    table::metadata::{
        ColumnInfo, ForeignKey, ForeignKeyRules, IndexColumnDetails, IndexInfo, TableDetails,
    },
};
use rusqlite::{Transaction, TransactionBehavior, params_from_iter, types::Value};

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
        let Selection {
            metadata,
            sql,
            args,
            keyset,
        } = self.selection(&page)?;
        let mut results = with_timeout(&mut self.conn, self.timeout, |conn| {
            let mut statement = conn.prepare(&sql)?;
            let columns = statement.column_names().map(str::to_owned).collect();
            let mut rows = statement.query(params_from_iter(args))?;
            collect_page(&mut rows, columns, page.page_size, &metadata)
        })?;
        for (json, column) in results.json_columns.iter_mut().zip(&metadata.columns) {
            *json = column.column_type.eq_ignore_ascii_case("json");
        }
        let cursor = keyset.next(&results);
        TablePage::new(page.offset, metadata, results, cursor)
    }

    fn structure(
        &mut self,
        ns: Namespace<'_>,
        table: &str,
    ) -> Result<TableStructure, DatabaseError> {
        require_main(ns)?;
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

    fn ddl(&mut self, ns: Namespace<'_>, table: &str) -> Result<String, DatabaseError> {
        require_main(ns)?;
        Ok(self.conn.query_row(
            "SELECT sql FROM main.sqlite_schema WHERE name = ? COLLATE NOCASE AND type IN ('table', 'view')",
            [table], |row| row.get(0),
        )?)
    }

    fn full_cell(&mut self, r: &CellRequest) -> Result<FullCell, DatabaseError> {
        let (target, meta) = self.writable_table(&r.database, r.schema.as_deref(), &r.table)?;
        changes::check_keys(&meta, &r.primary_key_columns, &r.source.keys)?;
        let column = meta
            .columns
            .iter()
            .find(|c| c.name == r.column)
            .ok_or("Column no longer exists")?;
        let condition = changes::predicate(meta.primary_key(), 0);
        let mut statement = self
            .conn
            .prepare(&format!("SELECT * FROM {target} WHERE {condition}"))?;
        let mut rows = statement.query(bind(&r.source.keys)?)?;
        let row = rows.next()?.ok_or_else(changes::conflict)?;
        if results::version(row)? != r.source.version {
            return Err(changes::conflict());
        }
        let text = row
            .get_ref(r.column.as_str())?
            .as_str_or_null()
            .map_err(|_| "Use CSV export for binary values.")?;
        changes::full(text, column)
    }

    fn preview_changes(
        &mut self,
        r: &TableChangeRequest,
    ) -> Result<Vec<ChangePreview>, DatabaseError> {
        let (target, meta) = self.writable_table(&r.database, r.schema.as_deref(), &r.table)?;
        Ok(changes::plan(&meta, &target, r, true)?
            .into_iter()
            .map(changes::Statement::preview)
            .collect())
    }
}

fn bind(values: &[SqlValue]) -> Result<impl rusqlite::Params, DatabaseError> {
    Ok(params_from_iter(
        values
            .iter()
            .map(parameter)
            .collect::<Result<Vec<_>, _>>()?,
    ))
}

impl Writer for Live {
    fn write_interrupt(&self) -> Interrupt {
        self.interrupt()
    }

    fn apply_changes(&mut self, r: &TableChangeRequest) -> Result<usize, DatabaseError> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
        let (target, meta) = self.writable_table(&r.database, r.schema.as_deref(), &r.table)?;
        let statements = changes::plan(&meta, &target, r, true)?;
        for stmt in &statements {
            if let Some((keys, expected)) = &stmt.source {
                let condition = changes::predicate(meta.primary_key(), 0);
                let mut check = tx.prepare(&format!("SELECT * FROM {target} WHERE {condition}"))?;
                let mut rows = check.query(bind(keys)?)?;
                let row = rows.next()?.ok_or_else(changes::conflict)?;
                if results::version(row)? != *expected || rows.next()?.is_some() {
                    return Err(changes::conflict());
                }
            }
            if tx.execute(&stmt.sql, bind(&stmt.values)?)? != 1 {
                return Err(changes::conflict());
            }
        }
        tx.commit()?;
        Ok(statements.len())
    }

    fn import(
        &mut self,
        request: &ImportRequest,
        cancel: &AtomicBool,
        update: &mut dyn FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        let (target, meta) =
            self.writable_table(&request.database, request.schema.as_deref(), &request.table)?;
        let mapping = crate::transfer::MappedInsert::new(request, &target, &meta, true)?;
        crate::transfer::import_batches(request, cancel, update, &mapping, |records| {
            let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Immediate)?;
            let (target, meta) =
                self.writable_table(&request.database, request.schema.as_deref(), &request.table)?;
            let insert = crate::transfer::MappedInsert::new(request, &target, &meta, true)?;
            let mut stmt = tx.prepare(&insert.sql)?;
            for row in records {
                if cancel.load(Ordering::Relaxed) {
                    return Err(DatabaseError::Cancelled);
                }
                if stmt.execute(bind(&insert.values(&row?)?)?)? != 1 {
                    return Err(changes::conflict());
                }
            }
            drop(stmt);
            if cancel.load(Ordering::Relaxed) {
                return Err(DatabaseError::Cancelled);
            }
            tx.commit()?;
            Ok(())
        })
    }
}

impl Live {
    fn writable_table(
        &self,
        database: &str,
        schema: Option<&str>,
        table: &str,
    ) -> Result<(String, TableMetadata), DatabaseError> {
        require_main(Namespace {
            database: Some(database),
            schema,
        })?;
        let valid: bool = self.conn.query_row("SELECT EXISTS(SELECT 1 FROM main.pragma_table_list WHERE schema='main' AND name=? AND type='table' AND name NOT GLOB 'sqlite_*')", [table], |r| r.get(0))?;
        if !valid {
            return Err("Choose an ordinary SQLite table.".into());
        }
        let mut metadata = TableMetadata::default();
        self.columns(table, &mut metadata)?;
        Ok((format!("main.{}", quote(table)), metadata))
    }

    fn columns(&self, table: &str, metadata: &mut TableMetadata) -> Result<(), DatabaseError> {
        // Only a rowid alias implies NOT NULL on ordinary SQLite tables. Other
        // primary keys have a separate backing index and can allow nulls.
        let mut statement = self.conn.prepare(
            r#"SELECT name, type, "notnull", dflt_value, pk, hidden, pk = 1 AND type = 'INTEGER' COLLATE NOCASE
                       AND NOT EXISTS (SELECT 1 FROM main.pragma_index_list(?1, 'main') WHERE origin = 'pk')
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
                nullable: !row.get::<_, bool>(2)? && !row.get::<_, bool>(6)?,
                default_value: row.get(3)?,
                extra: match row.get::<_, i64>(5)? {
                    2 => "VIRTUAL GENERATED".into(),
                    3 => "STORED GENERATED".into(),
                    _ if row.get::<_, bool>(6)? => "ROWID".into(),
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
            let mut name: String = row.get(0)?;
            if name == "PRIMARY" {
                name = quote(&name);
            }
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
                    referenced_schema: None,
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

impl Live {
    fn selection(&mut self, page: &TablePageQuery<'_>) -> Result<Selection<Value>, DatabaseError> {
        let metadata = self.structure(page.namespace(), page.table)?.metadata;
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
            crate::sql::validate_filter(filter, false)?;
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
        for filter in page.cell_filters {
            conditions.push(
                filter
                    .condition(&metadata, DatabaseEngine::Sqlite, |value| {
                        args.push(parameter(value).map_err(|e| e.to_string())?);
                        Ok("?".into())
                    })
                    .map_err(DatabaseError::Validation)?,
            );
        }
        // A PRIMARY KEY can override the declared collation. For example,
        // a BINARY index allows 'a' and 'A' where ORDER BY ... NOCASE ties.
        // A rowid alias already imposes a unique integer order.
        let unique_order = metadata.primary_key().iter().all(|key| {
            metadata
                .columns
                .iter()
                .any(|c| c.name == *key && c.extra == "ROWID")
                || self
                    .conn
                    .column_metadata(Some("main"), page.table, key.as_str())
                    .ok()
                    .and_then(|(_, collation, ..)| collation)
                    .is_some_and(|name| name.as_bytes().eq_ignore_ascii_case(b"BINARY"))
        });
        let keyset = Keyset::new(&metadata, &order, |_| unique_order);
        let seek = keyset.seek(page, |value| {
            args.push(parameter(value)?);
            Ok(format!("?{}", args.len()))
        })?;
        let use_offset = seek.is_none();
        conditions.extend(seek);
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
        if page.page_size != 0 {
            sql.push_str(" LIMIT ?");
            args.push(Value::Integer((page.page_size + 1) as i64));
            if use_offset {
                sql.push_str(" OFFSET ?");
                args.push(Value::Integer(page.offset.try_into().map_err(|_| {
                    DatabaseError::Validation("SQLite offset out of range".into())
                })?));
            }
        }
        Ok(Selection {
            metadata,
            sql,
            args,
            keyset,
        })
    }
}

impl Live {
    pub(super) fn export_selection(
        &mut self,
        r: &ExportRequest,
        cancel: &AtomicBool,
        update: &mut dyn FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        let path = Path::new(&r.path);
        self.check_destination(path)?;
        let Selection {
            metadata: meta,
            sql,
            args,
            ..
        } = self.selection(&r.selection())?;
        let target = DatabaseEngine::Sqlite.qualified_name("main", &r.table);
        let inserts = path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("sql"));
        let columns = meta
            .columns
            .iter()
            .enumerate()
            .filter(|(_, c)| !inserts || !crate::table::row_ops::generated(c))
            .map(|(i, c)| (i, c.name.clone()))
            .collect::<Vec<_>>();
        crate::transfer::export_file(r, cancel, update, |file, checkpoint| {
            let writer = Output::new(
                path,
                file,
                r.spreadsheet_safe,
                DatabaseEngine::Sqlite,
                &target,
                columns.iter().map(|(_, name)| name.clone()).collect(),
            )?;
            with_timeout(&mut self.conn, self.timeout, |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let mut rows = stmt.query(params_from_iter(args))?;
                stream_rows(&mut rows, &columns, writer, checkpoint)
            })
        })
    }

    pub(super) fn stream_query(
        &mut self,
        sql: &str,
        path: &Path,
        out: &mut File,
        safe: bool,
        cancel: &AtomicBool,
    ) -> Result<u64, DatabaseError> {
        self.check_destination(path)?;
        let mut stmt = self.conn.prepare(sql)?;
        if !stmt.readonly() {
            return Err("Choose a read-only SELECT.".into());
        }
        let columns = stmt
            .column_names()
            .map(str::to_owned)
            .enumerate()
            .collect::<Vec<_>>();
        let writer = Output::new(
            path,
            out,
            safe,
            DatabaseEngine::Sqlite,
            "\"query_result\"",
            columns.iter().map(|(_, name)| name.clone()).collect(),
        )?;
        let mut rows = stmt.query([])?;
        stream_rows(&mut rows, &columns, writer, &mut |_| {
            if cancel.load(Ordering::Relaxed) {
                Err("Cancelled".into())
            } else {
                Ok(())
            }
        })
    }
}

fn stream_rows(
    rows: &mut rusqlite::Rows<'_>,
    columns: &[(usize, String)],
    mut writer: Output<'_>,
    checkpoint: &mut dyn FnMut(u64) -> Result<(), String>,
) -> Result<u64, DatabaseError> {
    use rusqlite::types::ValueRef;
    let mut n = 0;
    while let Some(row) = rows.next()? {
        checkpoint(n)?;
        let mut fields = Vec::new();
        for (i, _) in columns {
            fields.push(match row.get_ref(*i)? {
                ValueRef::Null => Field::Null,
                ValueRef::Text(b) => Field::Text(
                    std::str::from_utf8(b)
                        .map_err(|_| "Invalid UTF-8 in SQLite text.")?
                        .into(),
                ),
                ValueRef::Integer(n) => Field::Number(n.to_string()),
                ValueRef::Real(n) => Field::Number(if n.is_infinite() {
                    if n.is_sign_positive() {
                        "9e999".into()
                    } else {
                        "-9e999".into()
                    }
                } else {
                    format!("{n:?}")
                }),
                ValueRef::Blob(b) => {
                    use std::fmt::Write;
                    let mut hex = String::from("0x");
                    for byte in b {
                        write!(&mut hex, "{byte:02X}").unwrap();
                    }
                    Field::Binary(hex)
                }
            });
        }
        writer.write(fields)?;
        n += 1;
    }
    writer.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::EqualityFilter;

    fn page(table: &str) -> TablePageQuery<'_> {
        TablePageQuery {
            database: "main",
            schema: None,
            table,
            filter_expression: None,
            sort_column: None,
            sort_descending: false,
            page_size: 2,
            offset: 0,
            equality_filters: &[],
            cell_filters: &[],
            cursor: None,
        }
    }

    #[test]
    fn keysets_handle_ties_direction_filters_and_fallbacks() -> Result<(), DatabaseError> {
        let mut db = Live::in_memory()?;
        db.conn.execute_batch(
            r#"
            CREATE TABLE items(id INTEGER PRIMARY KEY, "sort""key" TEXT NOT NULL, tenant INTEGER);
            INSERT INTO items VALUES (1,'b',1),(2,'b',1),(3,'b',1),(4,'a',1),(5,'c',1),(6,'c',2);
            CREATE VIEW keyless AS SELECT * FROM items;
            CREATE TABLE nullable(k TEXT PRIMARY KEY);
            INSERT INTO nullable VALUES(NULL),(NULL),('a');
            CREATE TABLE tied(k TEXT NOT NULL COLLATE NOCASE, PRIMARY KEY(k COLLATE BINARY));
            INSERT INTO tied VALUES('0'),('a'),('A');
        "#,
        )?;
        let filter = [EqualityFilter {
            column: "tenant".into(),
            value: SqlValue::Int("1".into()),
        }];
        for (sort, desc, expected) in [
            (None, false, ["1", "2", "3", "4", "5"]),
            (Some("id"), true, ["5", "4", "3", "2", "1"]),
            (Some("sort\"key"), false, ["4", "1", "2", "3", "5"]),
            (Some("sort\"key"), true, ["5", "1", "2", "3", "4"]),
        ] {
            let mut cursor = None;
            let mut ids = Vec::new();
            loop {
                let request = TablePageQuery {
                    sort_column: sort,
                    sort_descending: desc,
                    equality_filters: &filter,
                    // A sentinel offset proves that the cursor, including the tie breaker, is used.
                    offset: if cursor.is_some() { 999 } else { 0 },
                    cursor: cursor.as_ref(),
                    ..page("items")
                };
                let result = db.read_page(request, false)?;
                ids.extend(result.results.rows.into_iter().map(|row| row[0].clone()));
                if result.next_offset.is_none() {
                    assert!(result.cursor.is_none());
                    break;
                }
                cursor = result.cursor;
                assert!(cursor.is_some() && ids.len() < 5);
            }
            assert_eq!(ids, expected);
        }
        let first = db.read_page(page("items"), false)?;
        let changed = db.read_page(
            TablePageQuery {
                offset: 2,
                sort_column: Some("id"),
                sort_descending: true,
                cursor: first.cursor.as_ref(),
                ..page("items")
            },
            false,
        )?;
        assert_eq!(changed.results.rows[0][0], "4");
        for request in [
            page("keyless"),
            page("nullable"),
            page("tied"),
            TablePageQuery {
                sort_column: Some("tenant"),
                ..page("items")
            },
        ] {
            let result = db.read_page(request, false)?;
            assert!(result.cursor.is_none());
            assert_eq!(result.next_offset, Some(2));
        }
        Ok(())
    }

    #[test]
    fn wide_table_pages_keep_rows_keys_and_offsets_aligned() -> Result<(), DatabaseError> {
        let mut db = Live::in_memory()?;
        let columns = (0..40)
            .map(|i| format!(", c{i} TEXT GENERATED ALWAYS AS (printf('%0500d',id))"))
            .collect::<String>();
        db.conn.execute_batch(&format!(
            "CREATE TABLE wide(id INTEGER PRIMARY KEY{columns});
            WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<500)
            INSERT INTO wide(id) SELECT x FROM n;
            CREATE VIEW v AS SELECT * FROM wide;"
        ))?;
        for table in ["wide", "v"] {
            let mut cursor = None;
            let mut offset = 0;
            let mut ids = Vec::new();
            loop {
                let result = db.read_page(
                    TablePageQuery {
                        offset,
                        page_size: 500,
                        cursor: cursor.as_ref(),
                        ..page(table)
                    },
                    false,
                )?;
                let data = result.results;
                if table == "wide" {
                    assert_eq!(data.row_keys.len(), data.rows.len());
                    assert_eq!(data.row_versions.len(), data.rows.len());
                }
                assert!(
                    data.rows.iter().flatten().map(String::len).sum::<usize>()
                        <= crate::database::TABLE_PAGE_BYTES
                );
                ids.extend(data.rows.iter().map(|row| row[0].parse::<usize>().unwrap()));
                if offset == 0 {
                    assert!(data.truncated && !ids.is_empty() && ids.len() < 500);
                    assert_eq!(result.cursor.is_some(), table == "wide");
                }
                let Some(next) = result.next_offset else {
                    break;
                };
                assert_eq!(next, ids.len() as u64);
                assert!(next > offset && next < 500);
                offset = next;
                cursor = result.cursor;
            }
            assert_eq!(ids, (1..=500).collect::<Vec<_>>());
        }
        Ok(())
    }

    #[test]
    fn cell_filters_compose_with_where_and_preserve_sql_values() -> Result<(), DatabaseError> {
        use crate::database::{CellFilter, FilterOp};
        let mut db = Live::in_memory()?;
        db.conn.execute_batch("CREATE TABLE t(id INTEGER PRIMARY KEY, name TEXT, v, label TEXT GENERATED ALWAYS AS (name) VIRTUAL);
            INSERT INTO t(name,v) VALUES ('O''Brien%_',42),('O''Brien%_','42'),('',NULL),(NULL,X'FF')")?;
        let mut request = page("t");
        request.page_size = 10;
        let first = db.read_page(request, false)?;
        let data = first.results;
        let engine = DatabaseEngine::Sqlite;
        assert_eq!(
            data.sql_values(engine, &[0, 1, 2, 3], 2).unwrap(),
            "42, '42', NULL, X'ff'"
        );
        assert_eq!(
            data.sql_inserts(engine, "t", &first.metadata, &[0, 2], true)
                .unwrap(),
            "INSERT INTO \"t\" (\"name\", \"v\") VALUES ('O''Brien%_', 42);\nINSERT INTO \"t\" (\"name\", \"v\") VALUES ('', NULL);"
        );
        for (op, value, expected) in [
            (FilterOp::Contains, "%_", vec!["1", "2"]),
            (FilterOp::Equal, "", vec!["3"]),
            (FilterOp::NotEqual, "O'Brien%_", vec!["3"]),
            (FilterOp::IsNull, "", vec!["4"]),
            (FilterOp::IsNotNull, "", vec!["1", "2", "3"]),
        ] {
            let filters = [CellFilter {
                column: "name".into(),
                op,
                value: SqlValue::Text(value.into()),
            }];
            let mut request = page("t");
            request.page_size = 10;
            request.filter_expression = Some("id = 1 OR id > 1");
            request.cell_filters = &filters;
            let result = db.read_page(request, false)?.results;
            assert_eq!(
                result
                    .rows
                    .iter()
                    .map(|r| r[0].as_str())
                    .collect::<Vec<_>>(),
                expected
            );
        }
        Ok(())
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
        assert!(db.ddl("main".into(), "v")?.starts_with("CREATE VIEW"));
        assert!(db.ddl("main".into(), "a\"b")?.starts_with("CREATE TABLE"));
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
        let parent = db.structure("main".into(), "parent")?;
        assert_eq!(parent.metadata.primary_key(), ["b", "a"]);
        let child = db.structure("main".into(), "child")?;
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
        assert!(db.ddl("other".into(), "t").is_err());
        assert!(db.ddl("main".into(), "t").is_ok());
        Ok(())
    }
}
