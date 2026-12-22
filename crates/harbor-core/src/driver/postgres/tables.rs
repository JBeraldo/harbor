use super::*;
use crate::table::changes;
use crate::transfer::stream::{Field, Output};
use crate::{
    database::{Keyset, MAX_CELL_CHARS, MAX_RESULT_ROWS, Selection, SqlValue},
    sql::{quote_standard_identifier as quote, validate_filter},
    table::metadata::{
        CheckInfo, ColumnInfo, ForeignKey, ForeignKeyRules, IndexInfo, TableDetails,
    },
};
use futures_util::TryStreamExt;
use std::collections::BTreeSet;
use std::sync::atomic::Ordering;
use tokio_postgres::types::{Format, IsNull, Type, to_sql_checked};

const VERSION: &str = "pg_catalog.concat_ws('/',tableoid::pg_catalog.text,xmin::pg_catalog.text,ctid::pg_catalog.text)";

// Send the text representation back using PostgreSQL's input function for
// the referenced column type, including UUIDs, enums and composite keys.
#[derive(Debug)]
struct Key<'a>(&'a str);

impl ToSql for Key<'_> {
    fn to_sql(
        &self,
        _: &Type,
        out: &mut bytes::BytesMut,
    ) -> Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        out.extend_from_slice(self.0.as_bytes());
        Ok(IsNull::No)
    }
    fn accepts(_: &Type) -> bool {
        true
    }
    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }
    to_sql_checked!();
}

impl Tables for Live {
    fn read_page(&mut self, page: TablePageQuery<'_>, _: bool) -> Result<TablePage, DatabaseError> {
        if !(1..=MAX_RESULT_ROWS).contains(&page.page_size) || page.offset > i64::MAX as u64 {
            return Err(DatabaseError::Validation(
                "Invalid PostgreSQL page size or offset".into(),
            ));
        }
        let Selection {
            metadata,
            sql,
            args,
            keyset,
        } = self.selection(&page, true)?;
        let results = self.run(async {
            let rows = self.client.query_raw(&sql, args.iter()).await?;
            results::collect_page(rows, &metadata, page.page_size).await
        })??;
        let cursor = keyset.next(&results);
        TablePage::new(page.offset, metadata, results, cursor)
    }

    fn structure(
        &mut self,
        ns: Namespace<'_>,
        table: &str,
    ) -> Result<TableStructure, DatabaseError> {
        let schema = self.schema_for(ns)?;
        let metadata = self.relation(&schema, table)?.metadata;
        let details = self.details(&schema, table);
        Ok(TableStructure { metadata, details })
    }

    fn ddl(&mut self, ns: Namespace<'_>, table: &str) -> Result<String, DatabaseError> {
        let schema = self.schema_for(ns)?;
        let target = DatabaseEngine::Postgres.qualified_name(&schema, table);
        let rows = self.query(DEFINITION, &[&schema, &table])?;
        let row = rows
            .first()
            .ok_or("Table no longer exists or is not accessible")?;
        if let Some(view) = row.try_get::<_, Option<String>>(0)? {
            return Ok(format!(
                "CREATE {view} {target} AS\n{}",
                row.try_get::<_, &str>(1)?
            ));
        }
        let columns: Vec<String> = row.try_get(2)?;
        let constraints: Vec<String> = row.try_get(3)?;
        let body = columns
            .into_iter()
            .chain(constraints)
            .collect::<Vec<_>>()
            .join(",\n    ");
        Ok(format!(
            "-- PostgreSQL preview of columns and constraints only.\nCREATE TABLE {target} (\n    {body}\n);"
        ))
    }

    fn full_cell(&mut self, r: &CellRequest) -> Result<FullCell, DatabaseError> {
        let (target, meta) =
            self.write_target(&r.database, r.schema.as_deref(), &r.table, false)?;
        changes::check_keys(&meta, &r.primary_key_columns, &r.source.keys)?;
        let column = meta
            .columns
            .iter()
            .find(|c| c.name == r.column && c.column_type != "bytea")
            .ok_or("Choose a text or JSON cell.")?;
        let condition = changes::predicate(meta.primary_key(), 0);
        let sql = format!(
            "SELECT {VERSION}, pg_catalog.left({}::pg_catalog.text, 16777217) FROM {target} WHERE {condition} LIMIT 2",
            quote(&r.column)
        );
        let params = bind(&r.source.keys)?;
        let rows = self.run(self.client.query_raw(&sql, params.iter()))??;
        let rows = self.run(rows.try_collect::<Vec<_>>())??;
        if rows.len() != 1 || rows[0].try_get::<_, &str>(0)? != r.source.version {
            return Err(changes::conflict());
        }
        changes::full(rows[0].try_get(1)?, column)
    }

    fn preview_changes(
        &mut self,
        r: &TableChangeRequest,
    ) -> Result<Vec<ChangePreview>, DatabaseError> {
        let (target, meta) =
            self.write_target(&r.database, r.schema.as_deref(), &r.table, false)?;
        Ok(changes::plan(&meta, &target, r, false)?
            .into_iter()
            .map(changes::Statement::preview)
            .collect())
    }
}

fn bind(values: &[SqlValue]) -> Result<Vec<Option<Key<'_>>>, DatabaseError> {
    values
        .iter()
        .map(|v| match v {
            SqlValue::Text(text) if !text.contains('\0') => Ok(Some(Key(text))),
            SqlValue::Null => Ok(None),
            _ => Err("Invalid PostgreSQL parameter.".into()),
        })
        .collect()
}

impl Live {
    fn write_target(
        &mut self,
        database: &str,
        schema: Option<&str>,
        table: &str,
        lock: bool,
    ) -> Result<(String, TableMetadata), DatabaseError> {
        let schema = schema.ok_or("Refresh this table to select a PostgreSQL schema.")?;
        if self.database != database || schema.contains('\0') || table.contains('\0') {
            return Err("Invalid PostgreSQL table target.".into());
        }
        let target = DatabaseEngine::Postgres.qualified_name(schema, table);
        if lock {
            self.run(
                self.client
                    .batch_execute(&format!("LOCK TABLE {target} IN ROW EXCLUSIVE MODE")),
            )??;
        }
        let relation = self.relation(schema, table)?;
        if !relation.writable {
            return Err("Choose a persistent PostgreSQL table.".into());
        }
        Ok((target, relation.metadata))
    }
}

// The session discards this isolated connection on any error, rolling back
// the current transaction without touching the console transaction.
impl Writer for Live {
    fn write_interrupt(&self) -> Interrupt {
        self.interrupt()
    }

    fn apply_changes(&mut self, r: &TableChangeRequest) -> Result<usize, DatabaseError> {
        self.run(self.client.batch_execute("BEGIN"))??;
        let (target, meta) = self.write_target(&r.database, r.schema.as_deref(), &r.table, true)?;
        let statements = changes::plan(&meta, &target, r, false)?;
        for stmt in &statements {
            if let Some((keys, expected)) = &stmt.source {
                let condition = changes::predicate(meta.primary_key(), 0);
                let sql =
                    format!("SELECT {VERSION} FROM {target} WHERE {condition} LIMIT 2 FOR UPDATE");
                let keys = bind(keys)?;
                let params = keys
                    .iter()
                    .map(|v| v as &(dyn ToSql + Sync))
                    .collect::<Vec<_>>();
                let rows = self.query(&sql, &params)?;
                if rows.len() != 1 || rows[0].try_get::<_, &str>(0)? != expected {
                    return Err(changes::conflict());
                }
            }
            let params = bind(&stmt.values)?;
            if self.run(self.client.execute_raw(&stmt.sql, params.iter()))?? != 1 {
                return Err(changes::conflict());
            }
        }
        self.run(self.client.batch_execute("COMMIT"))??;
        Ok(statements.len())
    }

    fn import(
        &mut self,
        request: &ImportRequest,
        cancel: &AtomicBool,
        update: &mut dyn FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        let (target, meta) = self.write_target(
            &request.database,
            request.schema.as_deref(),
            &request.table,
            false,
        )?;
        let mapping = crate::transfer::MappedInsert::new(request, &target, &meta, false)?;
        crate::transfer::import_batches(request, cancel, update, &mapping, |records| {
            self.run(self.client.batch_execute("BEGIN"))??;
            let (target, meta) = self.write_target(
                &request.database,
                request.schema.as_deref(),
                &request.table,
                true,
            )?;
            let insert = crate::transfer::MappedInsert::new(request, &target, &meta, false)?;
            let stmt = self.run(self.client.prepare(&insert.sql))??;
            for row in records {
                if cancel.load(Ordering::Relaxed) {
                    return Err(DatabaseError::Cancelled);
                }
                let values = insert.values(&row?)?;
                let params = bind(&values)?;
                if self.run(self.client.execute_raw(&stmt, params.iter()))?? != 1 {
                    return Err(changes::conflict());
                }
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(DatabaseError::Cancelled);
            }
            self.run(self.client.batch_execute("COMMIT"))??;
            Ok(())
        })
    }
}

// A null relation selects the whole schema for diagrams. Keep these queries
// set-based so opening a diagram never costs a round trip per table.
const COLUMNS: &str = "
    SELECT c.relname, a.attname, pg_catalog.format_type(a.atttypid, a.atttypmod),
           NOT a.attnotnull, pg_catalog.pg_get_expr(d.adbin, d.adrelid),
           CASE WHEN a.attidentity = 'a' THEN 'GENERATED ALWAYS AS IDENTITY'
                WHEN a.attidentity = 'd' THEN 'GENERATED BY DEFAULT AS IDENTITY'
                WHEN a.attgenerated = 's' THEN 'STORED GENERATED'
                WHEN a.attgenerated = 'v' THEN 'VIRTUAL GENERATED' ELSE '' END,
           EXISTS (SELECT 1 FROM pg_catalog.pg_opclass op
                   JOIN pg_catalog.pg_am am ON am.oid = op.opcmethod
                   WHERE am.amname = 'btree' AND op.opcdefault AND op.opcintype = a.atttypid), c.relkind IN ('r','p') AND c.relpersistence <> 't'
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid
    LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
    WHERE n.nspname = $1 AND c.relkind IN ('r', 'p', 'v', 'm', 'f')
      AND (c.relname = $2 OR ($2 IS NULL AND c.relkind IN ('r','p','f')))
      AND a.attnum > 0 AND NOT a.attisdropped
    ORDER BY c.relname, a.attnum";

const INDEXES: &str = "
    SELECT c.relname, i.relname, x.indisprimary, x.indisunique, x.indpred IS NULL,
           ARRAY(SELECT COALESCE(a.attname::text, pg_catalog.pg_get_indexdef(i.oid, k.pos::int, true))
                 FROM pg_catalog.unnest(x.indkey) WITH ORDINALITY k(num, pos)
                 LEFT JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.num
                 WHERE k.pos <= x.indnkeyatts ORDER BY k.pos)
    FROM pg_catalog.pg_class c
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    JOIN pg_catalog.pg_index x ON x.indrelid = c.oid
    JOIN pg_catalog.pg_class i ON i.oid = x.indexrelid
    WHERE n.nspname = $1 AND ($2::name IS NULL OR c.relname = $2) AND x.indisvalid
    ORDER BY c.relname, x.indisprimary DESC, i.relname";

const FOREIGN_KEYS: &str = "
    SELECT c.relname, f.conname, pn.nspname, p.relname,
           ARRAY(SELECT a.attname::text FROM pg_catalog.unnest(f.conkey) WITH ORDINALITY k(num, pos)
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = c.oid AND a.attnum = k.num ORDER BY k.pos),
           ARRAY(SELECT a.attname::text FROM pg_catalog.unnest(f.confkey) WITH ORDINALITY k(num, pos)
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = p.oid AND a.attnum = k.num ORDER BY k.pos)
    FROM pg_catalog.pg_constraint f
    JOIN pg_catalog.pg_class c ON c.oid = f.conrelid
    JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    JOIN pg_catalog.pg_class p ON p.oid = f.confrelid
    JOIN pg_catalog.pg_namespace pn ON pn.oid = p.relnamespace
    WHERE f.contype = 'f' AND n.nspname = $1 AND ($2::name IS NULL OR c.relname = $2)
    ORDER BY c.relname, f.conname";

const DEFINITION: &str = "
    SELECT CASE c.relkind WHEN 'v' THEN 'VIEW' WHEN 'm' THEN 'MATERIALIZED VIEW' END,
           CASE WHEN c.relkind IN ('v','m') THEN pg_catalog.pg_get_viewdef(c.oid, true) END,
           ARRAY(SELECT pg_catalog.quote_ident(a.attname) || ' ' ||
                 pg_catalog.format_type(a.atttypid, a.atttypmod) ||
                 CASE WHEN a.attidentity = 'a' THEN ' GENERATED ALWAYS AS IDENTITY'
                      WHEN a.attidentity = 'd' THEN ' GENERATED BY DEFAULT AS IDENTITY'
                      WHEN a.attgenerated <> '' THEN ' GENERATED ALWAYS AS (' ||
                          pg_catalog.pg_get_expr(d.adbin, d.adrelid) || ')' ||
                          CASE WHEN a.attgenerated = 's' THEN ' STORED' ELSE ' VIRTUAL' END
                      WHEN d.oid IS NOT NULL THEN ' DEFAULT ' || pg_catalog.pg_get_expr(d.adbin, d.adrelid)
                      ELSE '' END || CASE WHEN a.attnotnull THEN ' NOT NULL' ELSE '' END
                 FROM pg_catalog.pg_attribute a
                 LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid = c.oid AND d.adnum = a.attnum
                 WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum),
           ARRAY(SELECT 'CONSTRAINT ' || pg_catalog.quote_ident(f.conname) || ' ' ||
                         pg_catalog.pg_get_constraintdef(f.oid)
                 FROM pg_catalog.pg_constraint f WHERE f.conrelid = c.oid AND f.contype IN ('c','f','p','u','x')
                 ORDER BY f.conname)
    FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
    WHERE n.nspname = $1 AND c.relname = $2 AND c.relkind IN ('r','p','v','m','f')";

#[derive(Default)]
struct Relation {
    metadata: TableMetadata,
    text_order: BTreeSet<String>,
    writable: bool,
}

impl Live {
    fn relation(&mut self, schema: &str, table: &str) -> Result<Relation, DatabaseError> {
        self.relations(schema, Some(table))?
            .remove(table)
            .ok_or_else(|| "Table no longer exists or is not accessible".into())
    }

    pub(super) fn schema_tables(
        &mut self,
        schema: &str,
    ) -> Result<BTreeMap<String, TableMetadata>, DatabaseError> {
        Ok(self
            .relations(schema, None)?
            .into_iter()
            .map(|(name, relation)| (name, relation.metadata))
            .collect())
    }

    fn relations(
        &mut self,
        schema: &str,
        table: Option<&str>,
    ) -> Result<BTreeMap<String, Relation>, DatabaseError> {
        let mut tables = BTreeMap::<String, Relation>::new();
        let params: &[&(dyn ToSql + Sync)] = &[&schema, &table];
        for row in self.query(COLUMNS, params)? {
            let relation = tables.entry(row.try_get(0)?).or_default();
            relation.writable = row.try_get(7)?;
            let name: String = row.try_get(1)?;
            if table.is_some() && !row.try_get::<_, bool>(6)? {
                relation.text_order.insert(name.clone());
            }
            relation.metadata.columns.push(ColumnInfo {
                name,
                column_type: row.try_get(2)?,
                nullable: row.try_get(3)?,
                default_value: row.try_get(4)?,
                extra: row.try_get(5)?,
            });
        }
        for row in self.query(INDEXES, params)? {
            let Some(relation) = tables.get_mut(row.try_get::<_, &str>(0)?) else {
                continue;
            };
            let columns: Vec<String> = row.try_get(5)?;
            relation.metadata.indexes.push(IndexInfo {
                name: if row.try_get(2)? {
                    "PRIMARY".into()
                } else if row.try_get::<_, &str>(1)? == "PRIMARY" {
                    quote("PRIMARY")
                } else {
                    row.try_get(1)?
                },
                // A partial index cannot identify rows outside its predicate.
                unique: row.try_get::<_, bool>(3)? && row.try_get(4)?,
                directions: vec![None; columns.len()],
                columns,
            });
        }
        for row in self.query(FOREIGN_KEYS, params)? {
            let Some(relation) = tables.get_mut(row.try_get::<_, &str>(0)?) else {
                continue;
            };
            relation.metadata.foreign_keys.push(ForeignKey {
                name: row.try_get(1)?,
                referenced_database: self.database.clone(),
                referenced_schema: Some(row.try_get(2)?),
                referenced_table: row.try_get(3)?,
                columns: row.try_get(4)?,
                referenced_columns: row.try_get(5)?,
            });
        }
        Ok(tables)
    }

    fn details(&mut self, schema: &str, table: &str) -> Result<TableDetails, DatabaseError> {
        let mut details = TableDetails {
            engine: Some("PostgreSQL".into()),
            ..Default::default()
        };
        let action = |code: &str| {
            match code {
                "a" => "NO ACTION",
                "r" => "RESTRICT",
                "c" => "CASCADE",
                "n" => "SET NULL",
                "d" => "SET DEFAULT",
                _ => "Unknown",
            }
            .to_owned()
        };
        for row in self.query(
            "
            SELECT f.conname, f.contype::text, pg_catalog.pg_get_constraintdef(f.oid),
                   f.confupdtype::text, f.confdeltype::text
            FROM pg_catalog.pg_constraint f
            JOIN pg_catalog.pg_class c ON c.oid = f.conrelid
            JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
            WHERE n.nspname = $1 AND c.relname = $2 AND f.contype IN ('c','f')
            ORDER BY f.conname",
            &[&schema, &table],
        )? {
            let name = row.try_get(0)?;
            if row.try_get::<_, &str>(1)? == "c" {
                details.checks.push(CheckInfo {
                    name,
                    clause: row.try_get(2)?,
                });
            } else {
                details.foreign_key_rules.insert(
                    name,
                    ForeignKeyRules {
                        update_rule: action(row.try_get(3)?),
                        delete_rule: action(row.try_get(4)?),
                    },
                );
            }
        }
        Ok(details)
    }
}

impl Live {
    fn selection<'a>(
        &mut self,
        page: &TablePageQuery<'a>,
        preview: bool,
    ) -> Result<Selection<Key<'a>>, DatabaseError> {
        let mut conditions = Vec::new();
        if let Some(filter) = page
            .filter_expression
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            validate_filter(filter, true)?;
            if self.protected && !PostgresDriver::is_read(&format!("SELECT 1 WHERE ({filter})")) {
                return Err(DatabaseError::Validation(
                    "Use a read-only filter on this connection.".into(),
                ));
            }
            conditions.push(format!("({filter})"));
        }
        let schema = self.schema_for(page.namespace())?;
        let Relation {
            metadata,
            text_order,
            ..
        } = self.relation(&schema, page.table)?;
        let mut args = Vec::new();
        for filter in page.equality_filters {
            if !metadata.columns.iter().any(|c| c.name == filter.column) {
                return Err(DatabaseError::Validation(
                    "Related column no longer exists".into(),
                ));
            }
            let name = quote(&filter.column);
            match &filter.value {
                SqlValue::Null => conditions.push(format!("{name} IS NULL")),
                SqlValue::Text(value) => {
                    args.push(Key(value));
                    conditions.push(format!("{name} = ${}", args.len()));
                }
                _ => {
                    return Err(DatabaseError::Validation(
                        "Invalid PostgreSQL filter value".into(),
                    ));
                }
            }
        }

        for filter in page.cell_filters {
            conditions.push(
                filter
                    .condition(&metadata, DatabaseEngine::Postgres, |value| {
                        let SqlValue::Text(text) = value else {
                            return Err("Invalid PostgreSQL cell filter".into());
                        };
                        args.push(Key(text));
                        Ok(format!("${}", args.len()))
                    })
                    .map_err(DatabaseError::Validation)?,
            );
        }

        let order = metadata
            .order_columns(page.sort_column, page.sort_descending)
            .map_err(DatabaseError::Validation)?;
        // Only use types with a lossless text round trip and native ordering.
        let keyset = Keyset::new(&metadata, &order, |column| {
            !text_order.contains(&column.name)
                && matches!(
                    column.column_type.as_str(),
                    "smallint" | "integer" | "bigint" | "text" | "uuid" | "boolean"
                )
        });
        let seek = keyset.seek(page, |value| {
            let SqlValue::Text(value) = value else {
                return Err(DatabaseError::Validation(
                    "Invalid PostgreSQL cursor".into(),
                ));
            };
            args.push(Key(value));
            Ok(format!("${}", args.len()))
        })?;
        let use_offset = seek.is_none();
        conditions.extend(seek);

        // Bound each preview on the server. The extra character and row tell
        // the grid which cells are shortened and whether another page exists.
        let mut projection = metadata
            .columns
            .iter()
            .map(|c| {
                if !preview {
                    return format!("{}::pg_catalog.text", quote(&c.name));
                }
                format!(
                    "pg_catalog.left({}::pg_catalog.text, {})",
                    quote(&c.name),
                    MAX_CELL_CHARS + 1
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        if preview && !metadata.primary_key().is_empty() {
            projection.push_str(", ");
            projection.push_str(VERSION);
        }
        let mut sql = format!(
            "SELECT {projection} FROM {}",
            DatabaseEngine::Postgres.qualified_name(&schema, page.table)
        );
        if !conditions.is_empty() {
            sql.push_str(" WHERE ");
            sql.push_str(&conditions.join(" AND "));
        }
        let mut ordering = Vec::new();
        for field in order {
            // Some PostgreSQL types (notably json and xml) have no btree
            // operator. They must still be browsable on keyless views.
            let mut name = format!("{}.{}", quote(page.table), quote(field.name));
            if text_order.contains(field.name) {
                name.push_str("::pg_catalog.text");
            }
            if field.descending {
                name.push_str(" DESC");
            }
            ordering.push(name);
        }
        if !ordering.is_empty() {
            sql.push_str(" ORDER BY ");
            sql.push_str(&ordering.join(", "));
        }
        if preview {
            sql.push_str(&format!(" LIMIT {}", page.page_size + 1));
            if use_offset {
                sql.push_str(&format!(" OFFSET {}", page.offset));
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
        let Selection {
            metadata: meta,
            sql,
            args,
            ..
        } = self.selection(&r.selection(), false)?;
        let schema = self.schema_for(r.selection().namespace())?;
        let target = DatabaseEngine::Postgres.qualified_name(&schema, &r.table);
        crate::transfer::export_file(r, cancel, update, |file, checkpoint| {
            let path = Path::new(&r.path);
            let inserts = path
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("sql"));
            let columns = meta
                .columns
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    !inserts
                        || !crate::table::row_ops::generated(c)
                        || c.extra.ends_with("AS IDENTITY")
                })
                .collect::<Vec<_>>();
            let names = columns.iter().map(|(_, c)| c.name.clone()).collect();
            let mut writer = Output::new(
                path,
                file,
                r.spreadsheet_safe,
                DatabaseEngine::Postgres,
                &target,
                names,
            )?;
            self.run(async {
                let rows = self.client.query_raw(&sql, args.iter()).await?;
                let mut rows = std::pin::pin!(rows);
                let mut n = 0;
                while let Some(row) = rows.try_next().await? {
                    checkpoint(n)?;
                    let mut fields = Vec::new();
                    for &(i, _) in &columns {
                        fields.push(Field::text(row.try_get(i)?));
                    }
                    writer.write(fields)?;
                    n += 1;
                }
                writer.finish()
            })?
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
        self.run(async {
            // Parse through the extended protocol to enforce one statement.
            // The simple protocol then gives text for arbitrary PostgreSQL types.
            let statement = self.client.prepare(sql).await?;
            let names = statement
                .columns()
                .iter()
                .map(|c| c.name().to_owned())
                .collect();
            let mut writer = Output::new(
                path,
                out,
                safe,
                DatabaseEngine::Postgres,
                "\"query_result\"",
                names,
            )?;
            let messages = self.client.simple_query_raw(sql).await?;
            let mut messages = std::pin::pin!(messages);
            while let Some(msg) = messages.try_next().await? {
                if cancel.load(Ordering::Relaxed) {
                    return Err(DatabaseError::Cancelled);
                }
                if let SimpleQueryMessage::Row(row) = msg {
                    let mut fields = Vec::new();
                    for i in 0..row.len() {
                        fields.push(Field::text(row.try_get(i)?));
                    }
                    writer.write(fields)?;
                }
            }
            writer.finish()
        })?
    }
}
