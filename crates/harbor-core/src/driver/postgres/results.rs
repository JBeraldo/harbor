use crate::database::{
    LimitedExport, MAX_CELL_CHARS, MAX_QUERY_EXPORT_BYTES, MAX_QUERY_RESULTS, MAX_RESULT_ROWS,
    PREVIEW_ROW_OVERHEAD, QueryBatch, QueryResults, truncate_chars,
};
use crate::{database::SqlValue, table::metadata::TableMetadata};
use futures_util::{StreamExt, TryStreamExt};
use tokio_postgres::{Client, SimpleQueryMessage};

pub(super) async fn execute(client: &Client, sql: &str, mut preview_bytes: usize) -> QueryBatch {
    let mut batch = QueryBatch::default();
    let stream = match client.simple_query_raw(sql).await {
        Ok(stream) => stream,
        Err(error) => {
            batch.error = Some(error.into());
            return batch;
        }
    };
    let mut stream = std::pin::pin!(stream);
    let mut export_bytes = MAX_QUERY_EXPORT_BYTES;
    let mut result = QueryResults::default();
    let mut export = None;
    while let Some(message) = stream.next().await {
        let message = match message {
            Ok(message) => message,
            Err(error) => {
                batch.error = Some(error.into());
                break;
            }
        };
        if batch.results.len() == MAX_QUERY_RESULTS {
            if matches!(message, SimpleQueryMessage::CommandComplete(_)) {
                batch.omitted_results += 1;
            }
            continue;
        }
        match message {
            SimpleQueryMessage::RowDescription(columns) => {
                result.columns = columns
                    .iter()
                    .map(|column| column.name().to_owned())
                    .collect();
                // The simple query protocol API exposes names and textual values only.
                result.binary_columns = vec![false; columns.len()];
                result.json_columns = vec![false; columns.len()];
                export = tempfile::NamedTempFile::new().ok().and_then(|file| {
                    let mut writer = csv::Writer::from_writer(LimitedExport {
                        file,
                        written: 0,
                        limit: export_bytes,
                    });
                    writer.write_record(&result.columns).ok()?;
                    Some(writer)
                });
            }
            SimpleQueryMessage::Row(row) => {
                if result.truncated && export.is_none() {
                    continue;
                }
                let fields = (0..row.len())
                    .map(|index| row.try_get(index))
                    .collect::<Result<Vec<_>, _>>();
                let fields = match fields {
                    Ok(fields) => fields,
                    Err(error) => {
                        batch.error = Some(error.into());
                        break;
                    }
                };
                if let Some(writer) = &mut export
                    && !spool_row(writer, &fields)
                {
                    export = None;
                }
                retain_preview(&mut result, &fields, &mut preview_bytes);
            }
            SimpleQueryMessage::CommandComplete(affected_rows) => {
                result.affected_rows = affected_rows;
                batch.results.push(std::mem::take(&mut result));
                let file = export
                    .take()
                    .and_then(|writer| writer.into_inner().ok())
                    .map(|export| {
                        export_bytes = export_bytes.saturating_sub(export.written);
                        export.file
                    });
                batch.exports.push(file);
            }
            _ => {}
        }
    }
    batch
}

pub(super) async fn collect_page(
    rows: tokio_postgres::RowStream,
    metadata: &TableMetadata,
    limit: usize,
) -> Result<QueryResults, tokio_postgres::Error> {
    let mut rows = std::pin::pin!(rows);
    let mut result = QueryResults {
        primary_key_columns: metadata.primary_key().to_vec(),
        columns: metadata.columns.iter().map(|c| c.name.clone()).collect(),
        binary_columns: metadata
            .columns
            .iter()
            .map(|c| c.column_type == "bytea")
            .collect(),
        json_columns: metadata
            .columns
            .iter()
            .map(|c| matches!(c.column_type.as_str(), "json" | "jsonb"))
            .collect(),
        ..Default::default()
    };
    let references = result
        .columns
        .iter()
        .enumerate()
        .filter(|(_, name)| {
            metadata
                .foreign_keys
                .iter()
                .any(|fk| fk.columns.contains(name))
        })
        .map(|(i, _)| i)
        .collect::<Vec<_>>();
    let primary = metadata
        .primary_key()
        .iter()
        .filter_map(|key| result.columns.iter().position(|c| c == key))
        .collect::<Vec<_>>();
    let mut budget = crate::database::TABLE_PAGE_BYTES;
    while let Some(row) = rows.try_next().await? {
        if result.truncated || result.rows.len() == limit {
            result.truncated = true;
            continue;
        }
        let fields: Vec<Option<&str>> = (0..result.columns.len())
            .map(|i| row.try_get(i))
            .collect::<Result<Vec<_>, _>>()?;
        let key_bytes = primary
            .iter()
            .map(|&i| size_of::<SqlValue>() + fields[i].map_or(0, str::len))
            .sum::<usize>()
            + references
                .iter()
                .map(|&i| {
                    size_of::<(String, SqlValue)>()
                        + result.columns[i].len()
                        + fields[i].map_or(0, str::len)
                })
                .sum::<usize>();
        budget = budget.saturating_sub(key_bytes + if primary.is_empty() { 0 } else { 64 });
        retain_preview(&mut result, &fields, &mut budget);
        if result.truncated {
            continue;
        }
        if !primary.is_empty() {
            let truncated = result.truncated_cells.last().unwrap();
            let keys = primary
                .iter()
                .map(|&i| {
                    if truncated[i] {
                        return None;
                    }
                    Some(SqlValue::Text(fields[i]?.into()))
                })
                .collect::<Option<Vec<_>>>()
                .unwrap_or_default();
            result.row_keys.push(keys);
            result.row_versions.push(row.try_get(result.columns.len())?);
        }
        if !references.is_empty() {
            let truncated = &result.truncated_cells[result.rows.len() - 1];
            result.foreign_key_values.push(
                references
                    .iter()
                    .filter_map(|&i| {
                        let value = fields[i]?;
                        (!truncated[i])
                            .then(|| (result.columns[i].clone(), SqlValue::Text(value.into())))
                    })
                    .collect(),
            );
        }
    }
    Ok(result)
}

fn retain_preview(result: &mut QueryResults, fields: &[Option<&str>], budget: &mut usize) {
    if result.truncated || result.rows.len() == MAX_RESULT_ROWS || *budget < PREVIEW_ROW_OVERHEAD {
        result.truncated = true;
        return;
    }

    let values: Vec<_> = fields
        .iter()
        .map(|field| truncate_chars(field.unwrap_or("NULL"), MAX_CELL_CHARS))
        .collect();
    let cost = PREVIEW_ROW_OVERHEAD
        + values
            .iter()
            .map(|value| size_of::<String>() + value.capacity() + 2)
            .sum::<usize>();
    let Some(remaining) = budget.checked_sub(cost) else {
        result.truncated = true;
        return;
    };
    *budget = remaining;
    result.rows.push(values);
    result
        .null_cells
        .push(fields.iter().map(Option::is_none).collect());
    result.truncated_cells.push(
        fields
            .iter()
            .map(|field| field.is_some_and(|value| value.chars().nth(MAX_CELL_CHARS).is_some()))
            .collect(),
    );
}

fn spool_row(writer: &mut csv::Writer<LimitedExport>, fields: &[Option<&str>]) -> bool {
    for field in fields {
        let output = writer.get_ref();
        let written = match field {
            None => writer.write_field(r"\N"),
            Some(value) => {
                let escape = value.starts_with('\\');
                let size = value.len().saturating_add(usize::from(escape));
                if size as u64 > output.limit.saturating_sub(output.written) {
                    return false;
                }
                if escape {
                    writer.write_field(format!("\\{value}"))
                } else {
                    writer.write_field(value)
                }
            }
        };
        if written.is_err() {
            return false;
        }
    }
    writer.write_record(std::iter::empty::<&str>()).is_ok()
}
