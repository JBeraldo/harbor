use super::{Outcome, Progress};
use crate::{
    database::{EqualityFilter, is_binary_column, table_select},
    table::{metadata::load_metadata, row_ops::full_text},
};
use mysql::{Conn, Value, prelude::Queryable};
use serde::Deserialize;
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportRequest {
    pub database: String,
    pub table: String,
    pub path: String,
    pub filter: String,
    pub sort_column: Option<String>,
    pub sort_descending: bool,
    #[serde(default)]
    pub equality_filters: Vec<EqualityFilter>,
    #[serde(default)]
    pub spreadsheet_safe: bool,
}

pub(crate) fn spreadsheet_cell(value: &str) -> String {
    let trimmed = value.trim_start_matches(|c: char| c.is_whitespace() || c.is_control());
    if value.starts_with(['\t', '\r', '\n'])
        || trimmed.starts_with(['=', '+', '-', '@', '＝', '＋', '－', '＠'])
    {
        format!("'{value}")
    } else {
        value.to_owned()
    }
}

pub fn export_table(
    conn: &mut Conn,
    request: &ExportRequest,
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<Outcome, crate::error::DatabaseError> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    }
    let destination = Path::new(&request.path);
    let parent = destination.parent().ok_or("Choose a destination file")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let metadata = load_metadata(conn, &request.database, &request.table)?;
    let (sql, params) = table_select(
        &metadata,
        &request.database,
        &request.table,
        Some(&request.filter),
        request.sort_column.as_deref(),
        request.sort_descending,
        &request.equality_filters,
    )?;
    let mut count = 0;
    progress(Progress {
        phase: "Exporting".into(),
        rows: 0,
        total: None,
    });
    let result: Result<(), String> = (|| {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        let query = conn
            .exec_iter(sql, mysql::Params::Positional(params))
            .map_err(|e| e.to_string())?;
        let columns = query.columns().as_ref().to_vec();
        let mut writer = csv::Writer::from_writer(temporary.as_file_mut());
        writer
            .write_record(columns.iter().map(|c| {
                let name = c.name_str();
                if request.spreadsheet_safe {
                    spreadsheet_cell(&name)
                } else {
                    name.into_owned()
                }
            }))
            .map_err(|e| e.to_string())?;
        for row in query {
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            let row = row.map_err(|e| e.to_string())?;
            let values = columns
                .iter()
                .enumerate()
                .map(|(index, column)| {
                    csv_value(
                        row.as_ref(index).ok_or("Missing cell")?,
                        is_binary_column(column.column_type(), column.character_set()),
                        column.column_type(),
                    )
                })
                .collect::<Result<Vec<_>, String>>()?;
            let values = values.into_iter().map(|value| {
                if request.spreadsheet_safe {
                    spreadsheet_cell(&value)
                } else {
                    value
                }
            });
            writer.write_record(values).map_err(|e| e.to_string())?;
            count += 1;
            if count % 100 == 0 {
                progress(Progress {
                    phase: "Exporting".into(),
                    rows: count,
                    total: None,
                });
            }
        }
        writer.flush().map_err(|e| e.to_string())?;
        Ok(())
    })();
    if let Err(error) = result {
        return Ok(Outcome::stopped(count, cancel, error));
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::stopped(count, cancel, "Cancelled".into()));
    }
    temporary.as_file().sync_all().map_err(|e| e.to_string())?;
    temporary.persist(destination).map_err(|e| e.to_string())?;
    progress(Progress {
        phase: "Exported".into(),
        rows: count,
        total: Some(count),
    });
    Ok(Outcome {
        rows: count,
        cancelled: false,
        error: None,
    })
}

pub(crate) fn csv_value(
    value: &Value,
    binary: bool,
    column_type: mysql::consts::ColumnType,
) -> Result<String, String> {
    if matches!(value, Value::NULL) {
        return Ok("\\N".into());
    }
    if let Value::Bytes(bytes) = value
        && binary
    {
        return Ok(format!(
            "0x{}",
            bytes.iter().map(|b| format!("{b:02X}")).collect::<String>()
        ));
    }
    let value = match (value, column_type) {
        (
            Value::Date(year, month, day, 0, 0, 0, 0),
            mysql::consts::ColumnType::MYSQL_TYPE_DATETIME
            | mysql::consts::ColumnType::MYSQL_TYPE_TIMESTAMP
            | mysql::consts::ColumnType::MYSQL_TYPE_DATETIME2
            | mysql::consts::ColumnType::MYSQL_TYPE_TIMESTAMP2,
        ) => {
            format!("{year:04}-{month:02}-{day:02} 00:00:00")
        }
        _ => full_text(value)?.unwrap_or_default(),
    };
    Ok(if value.starts_with('\\') {
        format!("\\{value}")
    } else {
        value
    })
}

pub fn export_query_result(
    source: &Path,
    destination: &Path,
    spreadsheet_safe: bool,
) -> Result<(), String> {
    let parent = destination.parent().ok_or("Choose a destination file")?;
    let temporary = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    if spreadsheet_safe {
        let mut reader = csv::ReaderBuilder::new()
            .has_headers(false)
            .from_path(source)
            .map_err(|error| error.to_string())?;
        let mut writer = csv::Writer::from_writer(temporary.as_file());
        for record in reader.records() {
            let record = record.map_err(|error| error.to_string())?;
            writer
                .write_record(record.iter().map(spreadsheet_cell))
                .map_err(|error| error.to_string())?;
        }
        writer.flush().map_err(|error| error.to_string())?;
    } else {
        std::fs::copy(source, temporary.path()).map_err(|error| error.to_string())?;
    }
    temporary
        .as_file()
        .sync_all()
        .map_err(|error| error.to_string())?;
    temporary
        .persist(destination)
        .map_err(|error| error.to_string())?;
    Ok(())
}
