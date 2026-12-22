use super::{
    MAX_RESULT_ROWS, SqlValue, display_value, hash_row, is_binary_column,
    values::is_display_truncated,
};
use crate::{
    error::DatabaseError,
    table::metadata::{OrderColumn, TableMetadata},
};
use mysql::{
    Conn, ResultSet, Value,
    consts::{ColumnFlags, ColumnType},
    prelude::{Protocol, Queryable},
};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

// Conservative per-row allowance for the parallel preview vectors and spare capacity.
pub(crate) const PREVIEW_ROW_OVERHEAD: usize = 192;
pub(crate) const MAX_QUERY_RESULTS: usize = 20;
pub(crate) const MAX_QUERY_EXPORT_BYTES: u64 = 64 * 1024 * 1024;

pub(crate) struct LimitedExport {
    pub(crate) file: tempfile::NamedTempFile,
    pub(crate) written: u64,
    pub(crate) limit: u64,
}

impl std::io::Write for LimitedExport {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() as u64 > self.limit.saturating_sub(self.written) {
            return Err(std::io::Error::other(
                "Query export exceeds its temporary storage limit",
            ));
        }
        let count = self.file.write(bytes)?;
        self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResults {
    pub columns: Vec<String>,
    pub foreign_key_values: Vec<HashMap<String, SqlValue>>,
    pub rows: Vec<Vec<String>>,
    #[serde(skip)]
    pub cell_kinds: Vec<Vec<super::CellKind>>,
    pub null_cells: Vec<Vec<bool>>,
    pub truncated_cells: Vec<Vec<bool>>,
    pub binary_columns: Vec<bool>,
    pub json_columns: Vec<bool>,
    pub primary_key_columns: Vec<String>,
    pub row_keys: Vec<Vec<SqlValue>>,
    pub row_versions: Vec<String>,
    pub affected_rows: u64,
    pub truncated: bool,
}

pub(super) struct PageRows<'a> {
    pub(super) metadata: &'a TableMetadata,
    pub(super) limit: usize,
    pub(super) cursor_order: &'a [OrderColumn<'a>],
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryBatch {
    pub results: Vec<QueryResults>,
    pub error: Option<DatabaseError>,
    pub omitted_results: usize,
    #[serde(skip)]
    pub exports: Vec<Option<tempfile::NamedTempFile>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, Serialize)]
pub enum PreviewBudget {
    Small,
    #[default]
    Standard,
    Large,
}

impl PreviewBudget {
    pub(crate) fn bytes(self) -> usize {
        let mib = match self {
            Self::Small => 8,
            Self::Standard => 32,
            Self::Large => 64,
        };
        mib * 1024 * 1024
    }
}

#[cfg(test)]
pub fn run_query_batch(connection: &mut Conn, sql: &str) -> QueryBatch {
    run_with_budget(connection, sql, PreviewBudget::default().bytes())
}

pub(crate) fn run_with_budget(
    connection: &mut Conn,
    sql: &str,
    mut remaining: usize,
) -> QueryBatch {
    let mut batch = QueryBatch {
        results: Vec::new(),
        error: None,
        omitted_results: 0,
        exports: Vec::new(),
    };
    let mut query_result = match connection.query_iter(sql) {
        Ok(result) => result,
        Err(error) => {
            batch.error = Some(error.into());
            return batch;
        }
    };
    let mut remaining_export_bytes = MAX_QUERY_EXPORT_BYTES;
    while let Some(mut result_set) = query_result.iter() {
        if batch.results.len() == MAX_QUERY_RESULTS {
            // Drain the protocol, including any server error, without formatting omitted rows.
            if let Some(error) = result_set.find_map(Result::err) {
                batch.error = Some(error.into());
                break;
            }
            batch.omitted_results += 1;
            continue;
        }
        let mut writer = if !result_set.columns().as_ref().is_empty() {
            tempfile::NamedTempFile::new().ok().map(|file| {
                csv::Writer::from_writer(LimitedExport {
                    file,
                    written: 0,
                    limit: remaining_export_bytes,
                })
            })
        } else {
            None
        };
        match collect_result_set(result_set, None, &mut writer, &mut remaining) {
            Ok((result, _)) => {
                let export = writer.and_then(|writer| writer.into_inner().ok());
                if let Some(export) = &export {
                    remaining_export_bytes = remaining_export_bytes.saturating_sub(export.written);
                }
                batch.exports.push(export.map(|export| export.file));
                batch.results.push(result);
            }

            Err(error) => {
                batch.error = Some(error);
                break;
            }
        }
    }
    batch
}

#[cfg(test)]
pub fn run_query(connection: &mut Conn, sql: &str) -> Result<QueryResults, String> {
    let mut batch = run_query_batch(connection, sql);
    match batch.error {
        Some(error) => Err(error.to_string()),
        None => batch
            .results
            .drain(..)
            .next()
            .ok_or_else(|| "Query returned no results".into()),
    }
}

// Write one field at a time. A single oversized BLOB must not be expanded
// into a hex string that cannot possibly fit in the remaining disk budget.
fn spool_row(writer: &mut csv::Writer<LimitedExport>, row: &mysql::Row, binary: &[bool]) -> bool {
    for (i, &is_binary) in binary.iter().enumerate() {
        let Some(value) = row.as_ref(i) else {
            return false;
        };
        if let Value::Bytes(bytes) = value {
            let minimum = if is_binary {
                bytes.len().saturating_mul(2).saturating_add(2)
            } else {
                bytes.len()
            };
            let out = writer.get_ref();
            if minimum as u64 > out.limit.saturating_sub(out.written) {
                return false;
            }
        }
        let Ok(field) =
            crate::transfer::csv_value(value, is_binary, row.columns_ref()[i].column_type())
        else {
            return false;
        };
        if writer.write_field(field).is_err() {
            return false;
        }
    }
    writer.write_record(std::iter::empty::<&str>()).is_ok()
}

pub(super) fn collect_result_set<T: Protocol>(
    mut query_result: ResultSet<'_, '_, '_, '_, T>,
    page: Option<PageRows<'_>>,
    export: &mut Option<csv::Writer<LimitedExport>>,
    budget: &mut usize,
) -> Result<(QueryResults, Option<Vec<SqlValue>>), DatabaseError> {
    let (columns, binary_columns, mut json_columns, mut primary_key_indices) = {
        let metadata = query_result.columns();
        let columns = metadata
            .as_ref()
            .iter()
            .map(|column| column.name_str().into_owned())
            .collect::<Vec<_>>();
        let binary_columns = metadata
            .as_ref()
            .iter()
            .map(|column| is_binary_column(column.column_type(), column.character_set()))
            .collect::<Vec<_>>();
        let json_columns = metadata
            .as_ref()
            .iter()
            .map(|column| column.column_type() == ColumnType::MYSQL_TYPE_JSON)
            .collect::<Vec<_>>();
        let primary_key_indices = metadata
            .as_ref()
            .iter()
            .enumerate()
            .filter_map(|(index, column)| {
                column
                    .flags()
                    .contains(ColumnFlags::PRI_KEY_FLAG)
                    .then_some(index)
            })
            .collect::<Vec<_>>();
        (columns, binary_columns, json_columns, primary_key_indices)
    };
    let mut reference_indices = Vec::new();
    let mut cursor_indices = Vec::new();
    if let Some(page) = &page {
        let visible_columns = page.metadata.columns.iter().filter(|column| {
            !column
                .extra
                .split_whitespace()
                .any(|flag| flag.eq_ignore_ascii_case("invisible"))
        });
        let schema_changed =
            "The table structure changed. Refresh the table to reload its columns and keys.";
        if !visible_columns.map(|column| &column.name).eq(&columns) {
            return Err(DatabaseError::Conflict(schema_changed));
        }
        let key = page.metadata.primary_key();
        if key.is_empty() {
            // Result metadata for a view can expose keys from its base tables.
            primary_key_indices.clear();
        } else {
            let ordered = key
                .iter()
                .filter_map(|name| columns.iter().position(|column| column == name))
                .collect::<Vec<_>>();
            if ordered.len() != primary_key_indices.len()
                || !ordered
                    .iter()
                    .all(|index| primary_key_indices.contains(index))
            {
                return Err(DatabaseError::Conflict(schema_changed));
            }
            // Editing requires every component of the key, including invisible columns.
            primary_key_indices = if ordered.len() == key.len() {
                ordered
            } else {
                Vec::new()
            };
        }
        let reference_columns = page
            .metadata
            .foreign_keys
            .iter()
            .flat_map(|key| key.columns.iter())
            .collect::<HashSet<_>>();
        let declared_json = page
            .metadata
            .columns
            .iter()
            .filter(|column| column.column_type == "json")
            .map(|column| &column.name)
            .collect::<HashSet<_>>();
        for (index, name) in columns.iter().enumerate() {
            json_columns[index] |= declared_json.contains(name);
            if reference_columns.contains(name) {
                reference_indices.push(index);
            }
        }
        if let Some(indices) = page
            .cursor_order
            .iter()
            .map(|field| columns.iter().position(|name| name == field.name))
            .collect::<Option<Vec<_>>>()
        {
            cursor_indices = indices;
        }
    }
    let editable = page.is_some();
    let limit = page.map_or(MAX_RESULT_ROWS, |page| page.limit);
    if export
        .as_mut()
        .is_some_and(|writer| writer.write_record(&columns).is_err())
    {
        *export = None;
    }
    let primary_key_columns = primary_key_indices
        .iter()
        .map(|index| columns[*index].clone())
        .collect::<Vec<_>>();
    let affected_rows = query_result.affected_rows();

    let mut rows = Vec::new();
    let mut cell_kinds = Vec::new();
    let mut foreign_key_values = Vec::new();
    let mut null_cells = Vec::new();
    let mut truncated_cells = Vec::new();
    let mut row_keys = Vec::new();
    let mut row_versions = Vec::new();
    let mut truncated = false;
    let mut boundary = None;
    for row in query_result.by_ref() {
        let row = row?;
        if let Some(writer) = export.as_mut()
            && !spool_row(writer, &row, &binary_columns)
        {
            *export = None;
        }
        if truncated || rows.len() == limit || *budget < PREVIEW_ROW_OVERHEAD {
            truncated = true;
            continue;
        }
        let values: Vec<String> = (0..columns.len())
            .map(|index| {
                row.as_ref(index)
                    .map(|value| {
                        display_value(value, binary_columns.get(index).copied().unwrap_or(false))
                    })
                    .unwrap_or_else(|| "<missing>".to_owned())
            })
            .collect();
        // Budget retained preview data, independent of the full CSV spool. Include
        // row vectors and per-cell string headers and flags, not just text lengths.
        let mut cost = PREVIEW_ROW_OVERHEAD
            + values
                .iter()
                .map(|v| size_of::<String>() + v.capacity() + 3)
                .sum::<usize>();
        if editable {
            // MySQL retains full binary keys even when the displayed cell is shortened.
            let key_cost = |i: &usize| match row.as_ref(*i) {
                Some(Value::Bytes(bytes)) => bytes.len() + size_of::<SqlValue>(),
                _ => 32 + size_of::<SqlValue>(),
            };
            cost += 64
                + primary_key_indices.iter().map(key_cost).sum::<usize>()
                + reference_indices
                    .iter()
                    .map(|i| key_cost(i) + columns[*i].len() + size_of::<String>())
                    .sum::<usize>();
        }
        let Some(next) = budget.checked_sub(cost) else {
            truncated = true;
            continue;
        };
        *budget = next;
        // A byte-limited page can end before the requested row count.
        if !cursor_indices.is_empty() {
            boundary = cursor_indices
                .iter()
                .map(|index| {
                    row.as_ref(*index)
                        .filter(|value| {
                            matches!(value, Value::Int(_) | Value::UInt(_) | Value::Bytes(_))
                        })
                        .map(SqlValue::from_mysql)
                })
                .collect::<Option<Vec<_>>>();
        }

        let null_values = (0..columns.len())
            .map(|index| matches!(row.as_ref(index), Some(Value::NULL)))
            .collect();
        let truncated_values: Vec<bool> = (0..columns.len())
            .map(|index| {
                row.as_ref(index).is_some_and(|value| {
                    is_display_truncated(value, binary_columns.get(index).copied().unwrap_or(false))
                })
            })
            .collect();
        // Read-only console grids never issue optimistic updates or follow foreign keys.
        if editable {
            let keys = primary_key_indices
                .iter()
                .filter_map(|index| row.as_ref(*index).map(SqlValue::from_mysql))
                .collect();
            foreign_key_values.push(
                reference_indices
                    .iter()
                    .filter_map(|&index| {
                        row.as_ref(index)
                            .map(|v| (columns[index].clone(), SqlValue::from_mysql(v)))
                    })
                    .collect(),
            );
            row_versions.push(hash_row(&row));
            row_keys.push(keys);
        }
        cell_kinds.push(
            row.columns_ref()
                .iter()
                .enumerate()
                .map(|(i, col)| {
                    use super::CellKind;
                    match row.as_ref(i) {
                        None => CellKind::Unavailable,
                        _ if binary_columns[i] => CellKind::Binary,
                        Some(Value::Bytes(b))
                            if !truncated_values[i] && std::str::from_utf8(b).is_err() =>
                        {
                            CellKind::Unavailable
                        }
                        _ if col.column_type().is_numeric_type() => CellKind::Number,
                        _ => CellKind::Text,
                    }
                })
                .collect(),
        );
        rows.push(values);
        null_cells.push(null_values);
        truncated_cells.push(truncated_values);
    }

    Ok((
        QueryResults {
            foreign_key_values,
            cell_kinds,
            columns,
            rows,
            null_cells,
            truncated_cells,
            binary_columns,
            json_columns,
            primary_key_columns,
            row_keys,
            row_versions,
            affected_rows,
            truncated,
        },
        boundary.filter(|_| truncated),
    ))
}
