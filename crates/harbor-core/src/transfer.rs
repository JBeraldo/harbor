mod control;
mod export;
mod import;
pub(crate) mod stream;
#[cfg(test)]
mod tests;

pub(crate) use control::Job;
pub use control::Tasks;
pub use export::{ExportRequest, export_query_result};
pub(crate) use export::{csv_value, export_file, export_table};
pub use import::{CsvPreview, ImportRequest, preview_csv, validate_mapping};
pub(crate) use import::{MappedInsert, import_batches, import_csv};

use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};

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
