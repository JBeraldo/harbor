use crate::database::{EqualityFilter, ensure_transactional_table, is_binary_column, table_select};
use crate::sql::quote_identifier;
use crate::table::metadata::{TableMetadata, load_metadata};
use crate::table::row_ops::{full_text, generated, input_value};
use mysql::prelude::Queryable;
use mysql::{Conn, Opts, Transaction, TxOpts, Value, consts::MAX_PAYLOAD_LEN};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub struct Tasks {
    active: Mutex<Option<ActiveTask>>,
}
struct ActiveTask {
    id: String,
    cancel: Arc<AtomicBool>,
    options: Opts,
    connection_id: u32,
}
pub struct Job {
    pub cancel: Arc<AtomicBool>,
    tasks: Arc<Tasks>,
    id: String,
}
impl Tasks {
    pub fn begin(self: &Arc<Self>, id: String, options: Opts) -> Result<Job, String> {
        let mut active = self.active.lock().map_err(|e| e.to_string())?;
        if active.is_some() {
            return Err("Another CSV transfer is running".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *active = Some(ActiveTask {
            id: id.clone(),
            cancel: cancel.clone(),
            options,
            connection_id: 0,
        });
        Ok(Job {
            cancel,
            tasks: self.clone(),
            id,
        })
    }
    pub fn cancel_with(&self, id: &str, kill: impl FnOnce(Opts, u32)) {
        if let Ok(active) = self.active.lock()
            && let Some(task) = active.as_ref().filter(|task| task.id == id)
        {
            task.cancel.store(true, Ordering::Relaxed);
            if task.connection_id != 0 {
                kill(task.options.clone(), task.connection_id);
            }
        }
    }
}
impl Job {
    pub fn attach(&self, conn: &Conn) {
        if let Ok(mut active) = self.tasks.active.lock()
            && let Some(task) = active.as_mut().filter(|task| task.id == self.id)
        {
            task.connection_id = conn.connection_id();
        }
    }
}
impl Drop for Job {
    fn drop(&mut self) {
        if let Ok(mut active) = self.tasks.active.lock()
            && active.as_ref().is_some_and(|task| task.id == self.id)
        {
            *active = None;
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub phase: String,
    pub rows: u64,
    pub total: Option<u64>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub rows: u64,
    pub cancelled: bool,
    pub error: Option<String>,
}
impl Outcome {
    fn stopped(rows: u64, cancel: &AtomicBool, error: String) -> Self {
        Self {
            rows,
            cancelled: cancel.load(Ordering::Relaxed),
            error: (!cancel.load(Ordering::Relaxed)).then_some(error),
        }
    }
}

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
) -> Result<Outcome, String> {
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CsvPreview {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub total_rows: u64,
    pub fingerprint: String,
}

fn fingerprint(file: &mut File) -> Result<String, String> {
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    Ok(format!("{:x}", hash.finalize()))
}

fn copy_snapshot(
    source: &mut impl Read,
    snapshot: &mut impl Write,
    cancel: &AtomicBool,
) -> Result<Option<String>, String> {
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let read = match source.read(&mut buffer) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error.to_string()),
        };
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        if read == 0 {
            return Ok(Some(format!("{:x}", hash.finalize())));
        }
        snapshot
            .write_all(&buffer[..read])
            .map_err(|e| e.to_string())?;
        hash.update(&buffer[..read]);
    }
}

pub fn preview_csv(path: &Path) -> Result<CsvPreview, String> {
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let digest = fingerprint(&mut file)?;
    let mut reader = csv::Reader::from_reader(file);
    let headers = reader
        .headers()
        .map_err(|e| e.to_string())?
        .iter()
        .map(String::from)
        .collect::<Vec<_>>();
    if headers.is_empty() || headers.len() > 1000 {
        return Err("CSV must have a header row with 1–1000 columns".into());
    }
    let mut rows = Vec::new();
    let mut count = 0;
    for record in reader.records() {
        let record = record.map_err(|e| e.to_string())?;
        count += 1;
        if rows.len() < 20 {
            rows.push(
                record
                    .iter()
                    .map(|value| {
                        let mut preview: String = value.chars().take(500).collect();
                        if value.chars().count() > 500 {
                            preview.push('…');
                        }
                        preview
                    })
                    .collect(),
            );
        }
    }
    Ok(CsvPreview {
        headers,
        rows,
        total_rows: count,
        fingerprint: digest,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportRequest {
    pub database: String,
    pub table: String,
    pub path: String,
    pub fingerprint: String,
    pub mappings: Vec<Option<String>>,
    pub null_marker: String,
    pub batch_size: usize,
}

fn mapping_columns<'a>(
    metadata: &'a TableMetadata,
    mappings: &[Option<String>],
) -> Result<Vec<(usize, &'a crate::table::metadata::ColumnInfo)>, String> {
    let mut columns = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (index, name) in mappings.iter().enumerate() {
        let Some(name) = name else {
            continue;
        };
        let column = metadata
            .columns
            .iter()
            .find(|c| &c.name == name)
            .ok_or_else(|| format!("Unknown column {name}"))?;
        if generated(column) {
            return Err(format!("{name} is a generated column"));
        }
        if !seen.insert(name) {
            return Err(format!("{name} is mapped more than once"));
        }
        columns.push((index, column));
    }
    if columns.is_empty() {
        return Err("Map at least one column".into());
    }
    for column in &metadata.columns {
        if !seen.contains(&column.name)
            && !column.nullable
            && column.default_value.is_none()
            && !column.extra.contains("auto_increment")
            && !generated(column)
        {
            return Err(format!("Map required column {}", column.name));
        }
    }
    Ok(columns)
}

fn record_values(
    record: &csv::StringRecord,
    columns: &[(usize, &crate::table::metadata::ColumnInfo)],
    null_marker: &str,
) -> Result<Vec<Value>, String> {
    columns
        .iter()
        .map(|(index, column)| {
            let text = record.get(*index).ok_or("CSV column missing")?;
            let value = if text == null_marker {
                None
            } else {
                Some(text.strip_prefix("\\\\").map_or(text, |_| &text[1..]))
            };
            input_value(column, value)
        })
        .collect()
}

fn insert_csv_rows(
    tx: &mut Transaction<'_>,
    sql_prefix: &str,
    row_sql: &str,
    column_count: usize,
    parameters: Vec<Value>,
) -> Result<(), String> {
    let rows = parameters.len() / column_count;
    let sql = format!(
        "{sql_prefix}{}",
        std::iter::repeat_n(row_sql, rows)
            .collect::<Vec<_>>()
            .join(", ")
    );
    let result = tx
        .exec_iter(sql, parameters)
        .map_err(|error| error.to_string())?;
    if result.warnings() != 0 {
        return Err(
            "The server reported a data conversion warning; the current batch was rolled back"
                .into(),
        );
    }
    Ok(())
}

pub fn import_csv(
    conn: &mut Conn,
    request: &ImportRequest,
    cancel: &AtomicBool,
    mut progress: impl FnMut(Progress),
) -> Result<Outcome, String> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    }
    if !(1..=1000).contains(&request.batch_size) {
        return Err("Batch size must be between 1 and 1000".into());
    }
    if request.null_marker.is_empty() {
        return Err("NULL marker cannot be empty; empty CSV fields are empty strings".into());
    }
    ensure_transactional_table(conn, &request.database, &request.table)?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    }
    let metadata = load_metadata(conn, &request.database, &request.table)?;
    let columns = mapping_columns(&metadata, &request.mappings)?;
    // Freeze the chosen file before validation and writes; a changed source must be previewed again.
    let mut source = File::open(&request.path).map_err(|e| e.to_string())?;
    let mut snapshot = tempfile::tempfile().map_err(|e| e.to_string())?;
    progress(Progress {
        phase: "Preparing".into(),
        rows: 0,
        total: None,
    });
    let Some(digest) = copy_snapshot(&mut source, &mut snapshot, cancel)? else {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    };
    if digest != request.fingerprint {
        return Err("The CSV file changed. Preview it again before importing".into());
    }
    snapshot
        .seek(SeekFrom::Start(0))
        .map_err(|e| e.to_string())?;
    let mut reader = csv::Reader::from_reader(&mut snapshot);
    if reader.headers().map_err(|e| e.to_string())?.len() != request.mappings.len() {
        return Err("CSV mapping does not match the header".into());
    }
    let mut total = 0;
    progress(Progress {
        phase: "Validating".into(),
        rows: 0,
        total: None,
    });
    for (index, record) in reader.records().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
        }
        let record = record.map_err(|e| e.to_string())?;
        record_values(&record, &columns, &request.null_marker)
            .map_err(|e| format!("CSV row {}: {e}. No rows imported", index + 2))?;
        total += 1;
        if total % 100 == 0 {
            progress(Progress {
                phase: "Validating".into(),
                rows: total,
                total: None,
            });
        }
    }
    drop(reader);
    snapshot
        .seek(SeekFrom::Start(0))
        .map_err(|e| e.to_string())?;
    let mut reader = csv::Reader::from_reader(snapshot);
    let target = format!(
        "{}.{}",
        quote_identifier(&request.database),
        quote_identifier(&request.table)
    );
    let sql_prefix = format!(
        "INSERT INTO {target} ({}) VALUES ",
        columns
            .iter()
            .map(|(_, c)| quote_identifier(&c.name))
            .collect::<Vec<_>>()
            .join(", "),
    );
    let row_sql = format!("({})", vec!["?"; columns.len()].join(", "));
    let packet_limit = conn
        .query_first::<usize, _>("SELECT @@max_allowed_packet")
        .map_err(|error| error.to_string())?
        .ok_or("The server did not report a packet limit")?
        .min(MAX_PAYLOAD_LEN);
    // PREPARE sends the SQL text, while EXECUTE sends the values and type metadata.
    let max_statement_rows = (packet_limit.saturating_sub(sql_prefix.len() + 1)
        / (row_sql.len() + 2))
        .min(usize::from(u16::MAX) / columns.len())
        .max(1);
    let parameter_budget = packet_limit.saturating_sub(16) as u64;
    let mut records = reader.records().peekable();
    let mut committed = 0;
    progress(Progress {
        phase: "Importing".into(),
        rows: 0,
        total: Some(total),
    });
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Outcome::stopped(committed, cancel, "Cancelled".into()));
        }
        if records.peek().is_none() {
            break;
        }
        let result: Result<u64, String> = (|| {
            let mut tx = conn
                .start_transaction(TxOpts::default())
                .map_err(|e| e.to_string())?;
            // Hold a metadata lock on the target until this batch commits.
            tx.query_drop(format!("SELECT 1 FROM {target} LIMIT 0"))
                .map_err(|e| e.to_string())?;
            let engine: Option<String> = tx.exec_first("SELECT ENGINE FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?", (&request.database, &request.table)).map_err(|e| e.to_string())?;
            if !engine.is_some_and(|engine| engine.eq_ignore_ascii_case("InnoDB")) {
                return Err("Table is no longer InnoDB".into());
            }
            let mut parameters = Vec::new();
            let mut parameter_bytes = 0;
            let mut batch_rows = 0;
            for record in records.by_ref().take(request.batch_size) {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Cancelled".into());
                }
                let record = record.map_err(|e| e.to_string())?;
                let values = record_values(&record, &columns, &request.null_marker)?;
                // Reserve two type bytes and round the NULL bitmap up to one byte per parameter.
                let row_bytes = values.iter().map(|value| value.bin_len() + 3).sum::<u64>();
                if !parameters.is_empty()
                    && (parameters.len() / columns.len() == max_statement_rows
                        || parameter_bytes + row_bytes > parameter_budget)
                {
                    insert_csv_rows(
                        &mut tx,
                        &sql_prefix,
                        &row_sql,
                        columns.len(),
                        std::mem::take(&mut parameters),
                    )?;
                    parameter_bytes = 0;
                }
                parameters.extend(values);
                parameter_bytes += row_bytes;
                batch_rows += 1;
            }
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            insert_csv_rows(&mut tx, &sql_prefix, &row_sql, columns.len(), parameters)?;
            if cancel.load(Ordering::Relaxed) {
                return Err("Cancelled".into());
            }
            tx.commit().map_err(|e| e.to_string())?;
            Ok(batch_rows)
        })();
        match result {
            Ok(batch_rows) => committed += batch_rows,
            Err(error) => {
                return Ok(Outcome::stopped(
                    committed,
                    cancel,
                    format!("Batch starting at CSV row {}: {error}", committed + 2),
                ));
            }
        }
        progress(Progress {
            phase: "Importing".into(),
            rows: committed,
            total: Some(total),
        });
    }
    Ok(Outcome {
        rows: committed,
        cancelled: false,
        error: None,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_copy_stops_when_cancelled_during_a_read() {
        struct CancellingReader<'a>(&'a AtomicBool);
        impl Read for CancellingReader<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                buffer[0] = b'x';
                self.0.store(true, Ordering::Relaxed);
                Ok(1)
            }
        }

        let cancel = AtomicBool::new(false);
        let mut snapshot = Vec::new();
        let result = copy_snapshot(&mut CancellingReader(&cancel), &mut snapshot, &cancel).unwrap();
        assert!(result.is_none());
        assert!(snapshot.is_empty());
    }

    #[test]
    fn snapshot_copy_hashes_the_bytes_it_writes() {
        let cancel = AtomicBool::new(false);
        let mut snapshot = Vec::new();
        let source = vec![b'x'; 150_000];
        let digest = copy_snapshot(&mut source.as_slice(), &mut snapshot, &cancel)
            .unwrap()
            .unwrap();
        assert_eq!(snapshot, source);
        assert_eq!(digest, format!("{:x}", Sha256::digest(&snapshot)));
    }

    #[test]
    fn spreadsheet_protection_covers_formula_prefixes_and_whitespace() {
        for value in [
            "=1+1", "+SUM(A1)", "-1", "@SUM(A1)", "  =1", "\ttext", "＝1",
        ] {
            assert_eq!(spreadsheet_cell(value), format!("'{value}"));
        }
        assert_eq!(spreadsheet_cell("ordinary"), "ordinary");
    }

    #[test]
    fn csv_null_escape_binary_and_quoted_fields_are_distinct() {
        use mysql::consts::ColumnType;
        assert_eq!(
            csv_value(&Value::NULL, false, ColumnType::MYSQL_TYPE_STRING).unwrap(),
            "\\N"
        );
        assert_eq!(
            csv_value(
                &Value::Bytes(b"\\N".to_vec()),
                false,
                ColumnType::MYSQL_TYPE_STRING
            )
            .unwrap(),
            "\\\\N"
        );
        assert_eq!(
            csv_value(
                &Value::Bytes(vec![0, 255]),
                true,
                ColumnType::MYSQL_TYPE_BLOB
            )
            .unwrap(),
            "0x00FF"
        );
        let file = tempfile::NamedTempFile::with_suffix(".csv").unwrap();
        std::fs::write(
            file.path(),
            "name,note\r\n\"quoted, name\",\"two\nlines\"\r\n",
        )
        .unwrap();
        let preview = preview_csv(file.path()).unwrap();
        assert_eq!(preview.total_rows, 1);
        assert_eq!(preview.rows[0], ["quoted, name", "two\nlines"]);
    }

    #[test]
    fn csv_preserves_midnight_datetime_and_timestamp() {
        use mysql::consts::ColumnType;
        let value = Value::Date(2026, 12, 10, 0, 0, 0, 0);
        for kind in [
            ColumnType::MYSQL_TYPE_DATETIME,
            ColumnType::MYSQL_TYPE_TIMESTAMP,
        ] {
            let text = csv_value(&value, false, kind).unwrap();
            assert_eq!(text, "2026-12-10 00:00:00");
            let column = crate::table::metadata::ColumnInfo {
                name: "created".into(),
                column_type: "datetime".into(),
                nullable: false,
                default_value: None,
                extra: String::new(),
            };
            assert!(input_value(&column, Some(&text)).is_ok());
        }
        assert_eq!(
            csv_value(&value, false, ColumnType::MYSQL_TYPE_DATE).unwrap(),
            "2026-12-10"
        );
    }

    #[test]
    fn task_slots_isolate_cancellation_and_release_on_completion() {
        let tasks = Arc::new(Tasks::default());
        let job = tasks.begin("first".into(), Opts::default()).unwrap();
        assert!(tasks.begin("second".into(), Opts::default()).is_err());
        tasks.cancel_with("unknown", |_, _| panic!("unknown task was cancelled"));
        assert!(!job.cancel.load(Ordering::Relaxed));
        tasks.cancel_with("first", |_, _| panic!("task has no connection"));
        assert!(job.cancel.load(Ordering::Relaxed));
        drop(job);
        assert!(tasks.begin("next".into(), Opts::default()).is_ok());
    }

    #[test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
    fn csv_transfers_preserve_full_data_and_report_partial_commits() {
        let opts = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let mut conn = Conn::new(opts).unwrap();
        let db: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let source = format!("csv_source_{suffix}");
        let destination = format!("csv_destination_{suffix}");
        let target = format!("{}.{}", quote_identifier(&db), quote_identifier(&source));
        let imported = format!(
            "{}.{}",
            quote_identifier(&db),
            quote_identifier(&destination)
        );
        conn.query_drop(format!("CREATE TABLE {target} (id BIGINT UNSIGNED PRIMARY KEY AUTO_INCREMENT, name LONGTEXT NOT NULL, nullable_value TEXT, amount DECIMAL(25,6), payload VARBINARY(20), created DATETIME(6)) ENGINE=InnoDB")).unwrap();
        conn.query_drop(format!("CREATE TABLE {imported} LIKE {target}"))
            .unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let text = format!("multi,\nquote\" {}", "α".repeat(800));
            let mut tx = conn.start_transaction(TxOpts::default()).unwrap();
            tx.exec_batch(format!("INSERT INTO {target} (name, nullable_value, amount, payload, created) VALUES (?, ?, ?, ?, '2026-01-02 03:04:05.123456')"), (0..505).map(|i| (text.clone(), if i == 0 { Some("\\N") } else { None }, "1234567890123456789.123456", vec![0u8,255,44]))).unwrap();
            tx.commit().unwrap();
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("full.csv");
            let cancel = AtomicBool::new(false);
            let export = ExportRequest {
                database: db.clone(),
                table: source.clone(),
                path: path.to_string_lossy().into_owned(),
                filter: "".into(),
                sort_column: Some("id".into()),
                sort_descending: false,
                equality_filters: vec![],
                spreadsheet_safe: false,
            };
            assert_eq!(
                export_table(&mut conn, &export, &cancel, |_| {})
                    .unwrap()
                    .rows,
                505
            );
            let preview = preview_csv(&path).unwrap();
            assert_eq!(preview.total_rows, 505);
            assert_eq!(preview.rows.len(), 20);
            conn.query_drop("SET @harbor_export_id = 1").unwrap();
            let filtered = ExportRequest {
                database: db.clone(),
                table: source.clone(),
                path: dir
                    .path()
                    .join("filtered.csv")
                    .to_string_lossy()
                    .into_owned(),
                filter: "id = @harbor_export_id".into(),
                sort_column: None,
                sort_descending: false,
                equality_filters: vec![],
                spreadsheet_safe: false,
            };
            assert_eq!(
                export_table(&mut conn, &filtered, &cancel, |_| {})
                    .unwrap()
                    .rows,
                1
            );
            let request = ImportRequest {
                database: db.clone(),
                table: destination.clone(),
                path: export.path.clone(),
                fingerprint: preview.fingerprint,
                mappings: preview
                    .headers
                    .iter()
                    .map(|name| Some(name.clone()))
                    .collect(),
                null_marker: "\\N".into(),
                batch_size: 100,
            };
            let executions = |conn: &mut Conn| -> u64 {
                let (_, count): (String, u64) = conn
                    .query_first("SHOW SESSION STATUS LIKE 'Com_stmt_execute'")
                    .unwrap()
                    .unwrap();
                count
            };
            let before_import = executions(&mut conn);
            assert_eq!(
                import_csv(&mut conn, &request, &cancel, |_| {})
                    .unwrap()
                    .rows,
                505
            );
            assert!(executions(&mut conn) - before_import < 50);
            let copied: (String, String, String, String, String) = conn.query_first(format!("SELECT name, nullable_value, CAST(amount AS CHAR), HEX(payload), DATE_FORMAT(created, '%Y-%m-%d %H:%i:%s.%f') FROM {imported} WHERE id = 1")).unwrap().unwrap();
            assert_eq!(
                copied,
                (
                    text,
                    "\\N".into(),
                    "1234567890123456789.123456".into(),
                    "00FF2C".into(),
                    "2026-01-02 03:04:05.123456".into()
                )
            );
            let nulls: u64 = conn
                .query_first(format!(
                    "SELECT COUNT(*) FROM {imported} WHERE nullable_value IS NULL"
                ))
                .unwrap()
                .unwrap();
            assert_eq!(nulls, 504);
            conn.query_drop(format!("TRUNCATE {imported}")).unwrap();
            let partial = import_csv(&mut conn, &request, &cancel, |progress| {
                if progress.phase == "Importing" && progress.rows >= 100 {
                    cancel.store(true, Ordering::Relaxed);
                }
            })
            .unwrap();
            assert!(partial.cancelled);
            assert_eq!(partial.rows, 100);
            cancel.store(false, Ordering::Relaxed);
            let count: u64 = conn
                .query_first(format!("SELECT COUNT(*) FROM {imported}"))
                .unwrap()
                .unwrap();
            assert_eq!(count, 100);
            std::fs::write(&path, "existing destination").unwrap();
            let cancelled = export_table(&mut conn, &export, &cancel, |p| {
                if p.rows >= 100 {
                    cancel.store(true, Ordering::Relaxed);
                }
            })
            .unwrap();
            assert!(cancelled.cancelled);
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                "existing destination"
            );
            cancel.store(false, Ordering::Relaxed);
            conn.query_drop(format!("TRUNCATE {imported}")).unwrap();
            std::fs::write(&path, "id,name\n1,one\n2,two\n3,three\n3,duplicate\n").unwrap();
            let preview = preview_csv(&path).unwrap();
            let mut request = ImportRequest {
                database: db.clone(),
                table: destination.clone(),
                path: export.path.clone(),
                fingerprint: preview.fingerprint,
                mappings: vec![Some("id".into()), Some("name".into())],
                null_marker: "\\N".into(),
                batch_size: 2,
            };
            let failed = import_csv(&mut conn, &request, &cancel, |_| {}).unwrap();
            assert_eq!(failed.rows, 2);
            assert!(failed.error.is_some());
            let ids: Vec<u64> = conn
                .query(format!("SELECT id FROM {imported} ORDER BY id"))
                .unwrap();
            assert_eq!(ids, [1, 2]);
            conn.query_drop(format!("TRUNCATE {imported}")).unwrap();
            std::fs::write(&path, "id,name\n1,valid\nnot-an-int,invalid\n").unwrap();
            request.fingerprint = preview_csv(&path).unwrap().fingerprint;
            assert!(import_csv(&mut conn, &request, &cancel, |_| {}).is_err());
            let count: u64 = conn
                .query_first(format!("SELECT COUNT(*) FROM {imported}"))
                .unwrap()
                .unwrap();
            assert_eq!(count, 0);
            conn.query_drop("SET SESSION sql_mode = ''").unwrap();
            std::fs::write(
                &path,
                format!(
                    "id,name,payload\n1,valid,0xAA\n2,warning,0x{}\n",
                    "AB".repeat(30)
                ),
            )
            .unwrap();
            request.fingerprint = preview_csv(&path).unwrap().fingerprint;
            request.mappings = vec![
                Some("id".into()),
                Some("name".into()),
                Some("payload".into()),
            ];
            let warning = import_csv(&mut conn, &request, &cancel, |_| {}).unwrap();
            assert_eq!(warning.rows, 0);
            assert!(warning.error.unwrap().contains("warning"));
            assert_eq!(
                conn.query_first::<u64, _>(format!("SELECT COUNT(*) FROM {imported}"))
                    .unwrap(),
                Some(0)
            );
        }));
        conn.query_drop(format!("DROP TABLE {imported}")).unwrap();
        conn.query_drop(format!("DROP TABLE {target}")).unwrap();
        result.unwrap();
    }

    #[test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL or MariaDB database"]
    fn csv_rolls_back_all_statements_in_a_split_batch() {
        let options = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let mut conn = Conn::new(options).unwrap();
        let database: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
        let table = format!("csv_wide_{}", uuid::Uuid::new_v4().simple());
        let target = format!(
            "{}.{}",
            quote_identifier(&database),
            quote_identifier(&table)
        );
        let names: Vec<String> = std::iter::once("id".into())
            .chain((1..70).map(|index| format!("col_{index}")))
            .collect();
        let definitions = names[1..]
            .iter()
            .map(|name| format!("{} INT NOT NULL", quote_identifier(name)))
            .collect::<Vec<_>>()
            .join(", ");
        conn.query_drop(format!(
            "CREATE TABLE {target} (id INT PRIMARY KEY, {definitions}) ENGINE=InnoDB"
        ))
        .unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("wide.csv");
            let mut writer = csv::Writer::from_path(&path).unwrap();
            writer.write_record(&names).unwrap();
            for index in 1..=1000 {
                let mut row = vec!["1".to_owned(); names.len()];
                row[0] = if index == 1000 {
                    "1".into()
                } else {
                    index.to_string()
                };
                writer.write_record(row).unwrap();
            }
            writer.flush().unwrap();
            drop(writer);
            let request = ImportRequest {
                database: database.clone(),
                table: table.clone(),
                path: path.to_string_lossy().into_owned(),
                fingerprint: preview_csv(&path).unwrap().fingerprint,
                mappings: names.iter().cloned().map(Some).collect(),
                null_marker: "\\N".into(),
                batch_size: 1000,
            };
            let outcome = import_csv(&mut conn, &request, &AtomicBool::new(false), |_| {}).unwrap();
            assert_eq!(outcome.rows, 0);
            assert!(outcome.error.is_some());
            assert_eq!(
                conn.query_first::<u64, _>(format!("SELECT COUNT(*) FROM {target}"))
                    .unwrap(),
                Some(0)
            );
        }));
        conn.query_drop(format!("DROP TABLE {target}")).unwrap();
        result.unwrap();
    }
}
