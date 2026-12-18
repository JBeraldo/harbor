use super::{Outcome, Progress};
use crate::error::DatabaseError;
use crate::{
    database::ensure_transactional_table,
    sql::quote_identifier,
    table::{
        metadata::{TableMetadata, load_metadata},
        row_ops::{generated, input_value},
    },
};
use mysql::{Conn, Transaction, TxOpts, Value, consts::MAX_PAYLOAD_LEN, prelude::Queryable};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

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
    Ok(crate::digest_hex(&hash.finalize()))
}

pub(super) fn copy_snapshot(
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
            return Ok(Some(crate::digest_hex(&hash.finalize())));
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
    #[serde(default)]
    pub schema: Option<String>,
    pub table: String,
    pub path: String,
    pub fingerprint: String,
    pub mappings: Vec<Option<String>>,
    pub null_marker: String,
    pub batch_size: usize,
}

pub fn validate_mapping(
    metadata: &TableMetadata,
    mappings: &[Option<String>],
) -> Result<(), DatabaseError> {
    mapping_columns(metadata, mappings)
        .map(|_| ())
        .map_err(DatabaseError::Validation)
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
        return Err("Map at least one destination column".into());
    }
    for column in &metadata.columns {
        if !seen.contains(&column.name)
            && !column.nullable
            && column.default_value.is_none()
            && !crate::table::row_ops::automatic(column)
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
            let value = csv_field(text, null_marker);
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
) -> Result<Outcome, DatabaseError> {
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    }
    ensure_transactional_table(conn, &request.database, &request.table)?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    }
    let metadata = load_metadata(conn, &request.database, &request.table)?;
    let columns =
        mapping_columns(&metadata, &request.mappings).map_err(DatabaseError::Validation)?;
    let Some(mut snapshot) = snapshot(request, cancel, &mut progress)? else {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    };
    let mut reader = csv::Reader::from_reader(&mut snapshot);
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
        .query_first::<usize, _>("SELECT @@max_allowed_packet")?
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

fn snapshot(
    request: &ImportRequest,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Result<Option<File>, DatabaseError> {
    if !(1..=1000).contains(&request.batch_size) {
        return Err("Batch size must be between 1 and 1000".into());
    }
    if request.null_marker.is_empty() {
        return Err("NULL marker cannot be empty; empty CSV fields are empty strings".into());
    }
    // Freeze the chosen file before validation and writes; a changed source must be previewed again.
    let mut source = File::open(&request.path).map_err(|e| e.to_string())?;
    let mut snapshot = tempfile::tempfile().map_err(|e| e.to_string())?;
    progress(Progress {
        phase: "Preparing".into(),
        rows: 0,
        total: None,
    });
    let Some(digest) = copy_snapshot(&mut source, &mut snapshot, cancel)? else {
        return Ok(None);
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

    drop(reader);
    snapshot.rewind()?;
    Ok(Some(snapshot))
}

pub(crate) struct MappedInsert<'a> {
    pub sql: String,
    columns: Vec<(usize, &'a crate::table::metadata::ColumnInfo)>,
    marker: &'a str,
    sqlite: bool,
}

impl<'a> MappedInsert<'a> {
    pub fn new(
        request: &'a ImportRequest,
        target: &str,
        metadata: &'a TableMetadata,
        sqlite: bool,
    ) -> Result<Self, DatabaseError> {
        let columns =
            mapping_columns(metadata, &request.mappings).map_err(DatabaseError::Validation)?;
        let names = columns
            .iter()
            .map(|(_, c)| crate::sql::quote_standard_identifier(&c.name))
            .collect::<Vec<_>>()
            .join(", ");
        let placeholders = (1..=columns.len())
            .map(|i| format!("${i}"))
            .collect::<Vec<_>>()
            .join(", ");
        Ok(Self {
            sql: format!("INSERT INTO {target} ({names}) VALUES ({placeholders})"),
            columns,
            marker: &request.null_marker,
            sqlite,
        })
    }
    pub fn values(
        &self,
        record: &csv::StringRecord,
    ) -> Result<Vec<crate::database::SqlValue>, DatabaseError> {
        self.columns
            .iter()
            .map(|(i, c)| {
                let text = record.get(*i).ok_or("CSV column missing")?;
                crate::table::changes::input(c, csv_field(text, self.marker), self.sqlite)
            })
            .collect()
    }
}

pub(crate) fn import_batches(
    request: &ImportRequest,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    mapping: &MappedInsert<'_>,
    mut write: impl FnMut(
        &mut dyn Iterator<Item = Result<csv::StringRecord, DatabaseError>>,
    ) -> Result<(), DatabaseError>,
) -> Result<Outcome, DatabaseError> {
    let Some(mut file) = snapshot(request, cancel, progress)? else {
        return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
    };
    let mut total = 0;
    for record in csv::Reader::from_reader(&mut file).records() {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Outcome::stopped(0, cancel, "Cancelled".into()));
        }
        let record = record.map_err(|e| e.to_string())?;
        mapping
            .values(&record)
            .map_err(|e| format!("CSV row {}: {e}. No rows imported", total + 2))?;
        total += 1;
        if total % 100 == 0 {
            progress(Progress {
                phase: "Validating".into(),
                rows: total,
                total: None,
            });
        }
    }
    file.rewind()?;
    let mut reader = csv::Reader::from_reader(file);
    let mut rows = reader
        .records()
        .map(|r| r.map_err(|e| DatabaseError::Operation(e.to_string())));
    let mut committed = 0;
    progress(Progress {
        phase: "Importing".into(),
        rows: 0,
        total: Some(total),
    });
    while committed < total {
        if cancel.load(Ordering::Relaxed) {
            return Ok(Outcome::stopped(committed, cancel, "Cancelled".into()));
        }
        // Keep only the current CSV record in memory, even for large blobs.
        let count = (total - committed).min(request.batch_size as u64);
        if let Err(e) = write(&mut rows.by_ref().take(count as usize)) {
            return Ok(Outcome::stopped(
                committed,
                cancel,
                format!("Batch starting at CSV row {}: {e}", committed + 2),
            ));
        }
        committed += count;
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

fn csv_field<'a>(text: &'a str, null_marker: &str) -> Option<&'a str> {
    if text == null_marker {
        None
    } else {
        Some(text.strip_prefix("\\\\").map_or(text, |_| &text[1..]))
    }
}
