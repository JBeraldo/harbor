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

const MAX_QUERY_EXPORT_BYTES: u64 = 64 * 1024 * 1024;

pub(super) struct LimitedExport {
    pub(super) file: tempfile::NamedTempFile,
    pub(super) written: u64,
    pub(super) limit: u64,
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResults {
    pub columns: Vec<String>,
    pub foreign_key_values: Vec<HashMap<String, SqlValue>>,
    pub rows: Vec<Vec<String>>,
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryBatch {
    pub results: Vec<QueryResults>,
    pub error: Option<DatabaseError>,
    pub omitted_results: usize,
    #[serde(skip)]
    pub exports: Vec<Option<tempfile::NamedTempFile>>,
}

pub fn run_query_batch(connection: &mut Conn, sql: &str) -> QueryBatch {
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
    while let Some(result_set) = query_result.iter() {
        let mut writer = if batch.results.len() < 20 && !result_set.columns().as_ref().is_empty() {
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
        match collect_result_set(result_set, None, &mut writer) {
            Ok((result, _)) if batch.results.len() < 20 => {
                let export = writer.and_then(|writer| writer.into_inner().ok());
                if let Some(export) = &export {
                    remaining_export_bytes = remaining_export_bytes.saturating_sub(export.written);
                }
                batch.exports.push(export.map(|export| export.file));
                batch.results.push(result);
            }
            Ok(_) => batch.omitted_results += 1,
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

pub(super) fn collect_result_set<T: Protocol>(
    mut query_result: ResultSet<'_, '_, '_, '_, T>,
    page: Option<PageRows<'_>>,
    export: &mut Option<csv::Writer<LimitedExport>>,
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
    let mut foreign_key_values = Vec::new();
    let mut null_cells = Vec::new();
    let mut truncated_cells = Vec::new();
    let mut row_keys = Vec::new();
    let mut row_versions = Vec::new();
    let mut truncated = false;
    let mut boundary = None;
    for row in query_result.by_ref() {
        let row = row?;
        if let Some(writer) = export.as_mut() {
            let values = binary_columns
                .iter()
                .enumerate()
                .map(|(index, binary)| {
                    crate::transfer::csv_value(
                        row.as_ref(index).ok_or("Missing cell")?,
                        *binary,
                        row.columns_ref()[index].column_type(),
                    )
                })
                .collect::<Result<Vec<_>, String>>();
            if values
                .and_then(|values| {
                    writer
                        .write_record(values)
                        .map_err(|error| error.to_string())
                })
                .is_err()
            {
                *export = None;
            }
        }
        if rows.len() == limit {
            truncated = true;
            continue;
        }
        if rows.len() + 1 == limit && !cursor_indices.is_empty() {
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

        let values = (0..columns.len())
            .map(|index| {
                row.as_ref(index)
                    .map(|value| {
                        display_value(value, binary_columns.get(index).copied().unwrap_or(false))
                    })
                    .unwrap_or_else(|| "<missing>".to_owned())
            })
            .collect();
        let null_values = (0..columns.len())
            .map(|index| matches!(row.as_ref(index), Some(Value::NULL)))
            .collect();
        let truncated_values = (0..columns.len())
            .map(|index| {
                row.as_ref(index).is_some_and(|value| {
                    is_display_truncated(value, binary_columns.get(index).copied().unwrap_or(false))
                })
            })
            .collect();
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
        rows.push(values);
        null_cells.push(null_values);
        truncated_cells.push(truncated_values);
        row_keys.push(keys);
    }

    Ok((
        QueryResults {
            foreign_key_values,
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
