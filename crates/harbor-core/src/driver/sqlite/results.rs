use super::{DatabaseError, Live, Ordering, QueryBatch, TableMetadata};
use crate::database::{
    LimitedExport, MAX_BINARY_BYTES, MAX_CELL_CHARS, MAX_QUERY_EXPORT_BYTES, MAX_QUERY_RESULTS,
    MAX_RESULT_ROWS, PREVIEW_ROW_OVERHEAD, QueryResults, SqlValue, format_binary, truncate_chars,
};
use rusqlite::{Batch, Row, Rows, fallible_iterator::FallibleIterator, types::ValueRef};
use std::fmt::Write;

type Export = csv::Writer<LimitedExport>;

impl Live {
    pub(super) fn run(
        &self,
        sql: &str,
        mut budget: usize,
        batch: &mut QueryBatch,
    ) -> Result<(), DatabaseError> {
        let mut export_bytes = MAX_QUERY_EXPORT_BYTES;
        // Let SQLite find statement boundaries, including trigger bodies. Prepare
        // lazily so each statement can use the schema created by its predecessor.
        let mut statements = Batch::new(&self.conn, sql);
        while !self.cancelled.load(Ordering::Relaxed) {
            let Some(mut stmt) = statements.next()? else {
                break;
            };
            if self.cancelled.load(Ordering::Relaxed) {
                break;
            }
            if batch.results.len() == MAX_QUERY_RESULTS {
                let mut rows = stmt.query([])?;
                while rows.next()?.is_some() {}
                batch.omitted_results += 1;
                continue;
            }
            let columns: Vec<_> = stmt.column_names().map(str::to_owned).collect();
            let mut writer = start_export(&columns, export_bytes);
            let before = self.conn.total_changes();
            let mut result = collect(
                &mut stmt.query([])?,
                columns,
                MAX_RESULT_ROWS,
                &mut budget,
                &mut writer,
                &[],
            )?;
            // changes() still describes the last DML after SELECT and DDL.
            if self.conn.total_changes() != before {
                result.affected_rows = self.conn.changes();
            }
            let file = writer.and_then(|w| w.into_inner().ok()).map(|out| {
                export_bytes = export_bytes.saturating_sub(out.written);
                out.file
            });
            batch.exports.push(file);
            batch.results.push(result);
        }
        Ok(())
    }
}

fn start_export(columns: &[String], limit: u64) -> Option<Export> {
    if columns.is_empty() || limit == 0 {
        return None;
    }
    let mut writer = csv::Writer::from_writer(LimitedExport {
        file: tempfile::NamedTempFile::new().ok()?,
        written: 0,
        limit,
    });
    writer.write_record(columns).ok()?;
    Some(writer)
}

fn spool(writer: &mut Export, row: &Row<'_>, width: usize) -> Option<()> {
    for i in 0..width {
        let out = writer.get_ref();
        let left = out.limit.saturating_sub(out.written);
        match row.get_ref(i).ok()? {
            ValueRef::Null => writer.write_field(r"\N"),
            ValueRef::Integer(n) => writer.write_field(n.to_string()),
            ValueRef::Real(n) => writer.write_field(n.to_string()),
            ValueRef::Text(bytes) => {
                let text = std::str::from_utf8(bytes).ok()?;
                if bytes.len() as u64 > left {
                    return None;
                }
                if text.starts_with('\\') {
                    writer.write_field(format!("\\{text}"))
                } else {
                    writer.write_field(text)
                }
            }
            ValueRef::Blob(bytes) => {
                if bytes.len() as u64 * 2 + 2 > left {
                    return None;
                }
                let mut hex = String::with_capacity(2 + bytes.len() * 2);
                hex.push_str("0x");
                for byte in bytes {
                    write!(&mut hex, "{byte:02X}").ok()?;
                }
                writer.write_field(hex)
            }
        }
        .ok()?;
    }
    writer.write_record(std::iter::empty::<&str>()).ok()
}

pub(super) fn collect_page(
    rows: &mut Rows<'_>,
    columns: Vec<String>,
    limit: usize,
    metadata: &TableMetadata,
) -> Result<QueryResults, DatabaseError> {
    let mut budget = usize::MAX;
    let references = columns
        .iter()
        .enumerate()
        .filter_map(|(i, name)| {
            metadata
                .foreign_keys
                .iter()
                .flat_map(|fk| &fk.columns)
                .find(|column| column.eq_ignore_ascii_case(name))
                .map(|column| (i, column.as_str()))
        })
        .collect::<Vec<_>>();
    collect(rows, columns, limit, &mut budget, &mut None, &references)
}

// Bind the original storage class when following a key. A UTF-8 blob and
// the same bytes stored as text can identify two different parent rows.
fn key_value(value: ValueRef<'_>) -> Option<SqlValue> {
    Some(match value {
        ValueRef::Null => SqlValue::Null,
        ValueRef::Integer(n) => SqlValue::Int(n.to_string()),
        ValueRef::Real(n) => SqlValue::Double(n.to_string()),
        ValueRef::Text(bytes) => SqlValue::Text(std::str::from_utf8(bytes).ok()?.into()),
        ValueRef::Blob(bytes) => SqlValue::Bytes(bytes.to_vec()),
    })
}

fn collect(
    rows: &mut Rows<'_>,
    columns: Vec<String>,
    limit: usize,
    budget: &mut usize,
    writer: &mut Option<Export>,
    references: &[(usize, &str)],
) -> Result<QueryResults, DatabaseError> {
    let width = columns.len();
    let mut result = QueryResults {
        columns,
        binary_columns: vec![false; width],
        json_columns: vec![false; width],
        ..Default::default()
    };
    while let Some(row) = rows.next()? {
        if let Some(out) = writer
            && spool(out, row, width).is_none()
        {
            *writer = None;
        }
        if result.truncated || result.rows.len() == limit || *budget < PREVIEW_ROW_OVERHEAD {
            result.truncated = true;
            continue;
        }
        let mut cost = PREVIEW_ROW_OVERHEAD;
        let mut values = Vec::with_capacity(width);
        let mut nulls = Vec::with_capacity(width);
        let mut truncated = Vec::with_capacity(width);
        for (i, binary) in result.binary_columns.iter_mut().enumerate() {
            let value = row.get_ref(i)?;
            let (text, shortened) = match value {
                ValueRef::Null => ("NULL".into(), false),
                ValueRef::Integer(n) => (n.to_string(), false),
                ValueRef::Real(n) => (n.to_string(), false),
                ValueRef::Blob(bytes) => {
                    *binary = true;
                    (format_binary(bytes), bytes.len() > MAX_BINARY_BYTES)
                }
                ValueRef::Text(bytes) => {
                    let prefix = &bytes[..bytes.len().min((MAX_CELL_CHARS + 1) * 4)];
                    let s = String::from_utf8_lossy(prefix);
                    (
                        truncate_chars(&s, MAX_CELL_CHARS),
                        s.chars().nth(MAX_CELL_CHARS).is_some(),
                    )
                }
            };
            cost += size_of::<String>() + text.capacity() + 2;
            values.push(text);
            nulls.push(matches!(value, ValueRef::Null));
            truncated.push(shortened);
        }
        if let Some(left) = budget.checked_sub(cost) {
            *budget = left;
            if !references.is_empty() {
                let mut keys = std::collections::HashMap::with_capacity(references.len());
                for &(i, name) in references {
                    // Do not retain unbounded values behind a shortened preview.
                    if !truncated[i]
                        && let Some(key) = key_value(row.get_ref(i)?)
                    {
                        keys.insert(name.to_owned(), key);
                    }
                }
                result.foreign_key_values.push(keys);
            }
            result.rows.push(values);
            result.null_cells.push(nulls);
            result.truncated_cells.push(truncated);
        } else {
            result.truncated = true;
        }
    }
    Ok(result)
}
