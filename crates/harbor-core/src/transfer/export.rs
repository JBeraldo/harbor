use super::{Outcome, Progress};
use crate::{
    database::{EqualityFilter, table_select},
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
    #[serde(default)]
    pub schema: Option<String>,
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
    export_file(request, cancel, &mut progress, |file, checkpoint| {
        let query = conn.exec_iter(sql, mysql::Params::Positional(params))?;
        Ok(super::stream::write_rows(
            query,
            Path::new(&request.path),
            &request.table,
            file,
            request.spreadsheet_safe,
            checkpoint,
        )?)
    })
}

impl ExportRequest {
    pub(crate) fn selection(&self) -> crate::database::TablePageQuery<'_> {
        crate::database::TablePageQuery {
            database: &self.database,
            schema: self.schema.as_deref(),
            table: &self.table,
            filter_expression: Some(&self.filter),
            sort_column: self.sort_column.as_deref(),
            sort_descending: self.sort_descending,
            equality_filters: &self.equality_filters,
            page_size: 0,
            offset: 0,
            cursor: None,
        }
    }
}

pub(crate) fn export_file(
    request: &ExportRequest,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    write: impl FnOnce(
        &mut std::fs::File,
        &mut dyn FnMut(u64) -> Result<(), String>,
    ) -> Result<u64, crate::error::DatabaseError>,
) -> Result<Outcome, crate::error::DatabaseError> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    }
    let destination = Path::new(&request.path);
    let parent = destination.parent().ok_or("Choose a destination file")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    let mut count = 0;
    progress(Progress {
        phase: "Exporting".into(),
        rows: 0,
        total: None,
    });
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    }
    let result = write(temporary.as_file_mut(), &mut |n| {
        count = n;
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled".into());
        }
        if n > 0 && n % 100 == 0 {
            progress(Progress {
                phase: "Exporting".into(),
                rows: n,
                total: None,
            });
        }
        Ok(())
    });
    count = match result {
        Ok(rows) => rows,
        Err(error) if cancel.load(Ordering::Relaxed) => {
            return Ok(Outcome::stopped(count, cancel, error.to_string()));
        }
        Err(error) => return Err(error),
    };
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
        use std::fmt::Write as _;
        let mut text = String::with_capacity(2 + bytes.len() * 2);
        text.push_str("0x");
        for byte in bytes {
            write!(text, "{byte:02X}").expect("writing to a String cannot fail");
        }
        return Ok(text);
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
