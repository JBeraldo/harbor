//! A driver owns connection configuration. A connection owns live transaction state.
//! Dispatch once per operation so protocol rows stay inside the adapter.
mod mysql;
mod postgres;
mod sqlite;
#[cfg(test)]
mod tests;

use crate::{
    connection::ConnectionInfo,
    database::{ChangePreview, QueryBatch, TableChangeRequest, TablePageQuery},
    error::DatabaseError,
    profiles::{DatabaseBackend, ProfileStore},
    query::control::Interrupt,
    session::{
        BackupOptions, CompletionSchema, DatabaseSession, ExplorerCatalog, TablePage,
        TableStructure, TransactionCommand, TransactionState,
    },
    table::{
        metadata::TableMetadata,
        row_ops::{CellRequest, FullCell},
    },
    transfer::{ExportRequest, ImportRequest, Outcome, Progress},
};
use std::{collections::BTreeMap, fs::File, path::Path, sync::atomic::AtomicBool, time::Duration};

/// Select a protocol before asking for any credentials.
pub(crate) fn connect(
    profiles: &ProfileStore,
    profile_id: &str,
    password: Option<String>,
) -> Result<(DatabaseSession, ConnectionInfo), DatabaseError> {
    let profile = profiles.profile(profile_id)?;
    profile
        .validate_connection_settings()
        .map_err(DatabaseError::Validation)?;
    let password = || match password {
        Some(password) => Ok(password),
        None => profiles.get_password(profile_id)?.ok_or_else(|| {
            DatabaseError::Validation(
                "No password is saved for this connection. Enter it in Connection Manager.".into(),
            )
        }),
    };
    match profile.backend {
        DatabaseBackend::Sqlite => sqlite::connect(profile),
        DatabaseBackend::MySql => mysql::connect(profile, &password()?),
        DatabaseBackend::Postgres => postgres::connect(profile, &password()?),
    }
}

/// A database and a schema can be distinct. A local file belongs to the
/// connection configuration, never to an SQL identifier.
#[derive(Clone, Copy)]
pub struct Namespace<'a> {
    pub database: Option<&'a str>,
    pub schema: Option<&'a str>,
}

impl<'a> From<&'a str> for Namespace<'a> {
    fn from(name: &'a str) -> Self {
        Self {
            database: Some(name),
            schema: None,
        }
    }
}
impl<'a> From<&'a String> for Namespace<'a> {
    fn from(name: &'a String) -> Self {
        name.as_str().into()
    }
}

pub(crate) trait Driver: Send + Sync {
    fn production(&self) -> bool;
    fn read_only(&self) -> bool;
    /// Stable account or file identity. Never include passwords or tokens.
    fn recovery_target(&self) -> String;
    fn query_timeout(&self) -> Duration;
    fn connection_lost(&self, error: &DatabaseError) -> bool;
    fn transaction_sql(&self, command: TransactionCommand) -> &'static str;
    /// Some servers accept COMMIT as a rollback in a failed transaction.
    fn starts_with_commit(&self, _sql: &str) -> bool {
        false
    }
    fn read_only_query(&self, sql: &str) -> bool;
    fn streamable_query(&self, sql: &str) -> Result<bool, DatabaseError>;
    fn preserves_schema(&self, sql: &str) -> bool;

    // The default keeps metadata reads on the live connection. Opening a
    // second connection can lose initialization state or an in-memory database.
    fn open_catalog(&self) -> Option<Box<dyn CatalogReader>> {
        None
    }
    // Network drivers isolate writes from console transactions. SQLite can
    // own a private in-memory database, so it writes under the session lock.
    fn open_writer(&self) -> Result<Option<Box<dyn Writer>>, DatabaseError> {
        Ok(None)
    }
    fn database_file(
        &self,
        live: &mut dyn Connection,
        db: &str,
        path: &Path,
        restore: bool,
        options: &BackupOptions,
    ) -> Result<(), DatabaseError> {
        live.database_file(db, path, restore, options)
    }
}

pub(crate) trait Connection: Send {
    /// Capture only the current connection's cancellation handle. The callback
    /// may run repeatedly while execute holds the session lock.
    fn interrupt(&self) -> Interrupt;
    /// Preserve earlier results when a later statement in the batch fails.
    fn execute(&mut self, sql: &str, preview_bytes: usize) -> QueryBatch;
    fn current_database(&mut self) -> Result<Option<String>, DatabaseError>;
    fn transaction_state(&mut self) -> Result<TransactionState, DatabaseError>;
    fn writer(&mut self) -> Result<&mut dyn Writer, DatabaseError> {
        Err(DatabaseError::Unsupported("table writes"))
    }
    fn database_file(
        &mut self,
        _db: &str,
        _path: &Path,
        _restore: bool,
        _options: &BackupOptions,
    ) -> Result<(), DatabaseError> {
        Err(DatabaseError::Unsupported("database backup and restore"))
    }
    fn invalidate_metadata(&mut self) {}
    fn catalog(&mut self) -> Result<&mut dyn CatalogReader, DatabaseError> {
        Err(DatabaseError::Unsupported("catalog reads"))
    }
    fn tables(&mut self) -> Result<&mut dyn Tables, DatabaseError> {
        Err(DatabaseError::Unsupported("table browsing"))
    }
    fn select_database(&mut self, _db: &str) -> Result<Vec<String>, DatabaseError> {
        Err(DatabaseError::Unsupported(
            "switching databases on an open connection",
        ))
    }
    fn stream(
        &mut self,
        _sql: &str,
        _path: &Path,
        _out: &mut File,
        _safe: bool,
        _cancel: &AtomicBool,
    ) -> Result<u64, DatabaseError> {
        Err(DatabaseError::Unsupported("streaming query exports"))
    }
    fn export(
        &mut self,
        _request: &ExportRequest,
        _cancel: &AtomicBool,
        _update: &mut dyn FnMut(Progress),
    ) -> Result<Outcome, DatabaseError> {
        Err(DatabaseError::Unsupported("table export"))
    }
}

pub(crate) trait Writer: Send {
    fn apply_changes(&mut self, request: &TableChangeRequest) -> Result<usize, DatabaseError>;
    fn write_interrupt(&self) -> Interrupt;
    fn import(
        &mut self,
        request: &ImportRequest,
        cancel: &AtomicBool,
        update: &mut dyn FnMut(Progress),
    ) -> Result<Outcome, DatabaseError>;
}

pub(crate) trait CatalogReader: Send {
    fn properties(
        &mut self,
        kind: &str,
        ns: Namespace<'_>,
        name: &str,
    ) -> Result<BTreeMap<String, String>, DatabaseError>;
    fn objects(&mut self, ns: Namespace<'_>) -> Result<ExplorerCatalog, DatabaseError>;
    fn list_tables(&mut self, ns: Namespace<'_>) -> Result<Vec<String>, DatabaseError>;
    fn schema_metadata(
        &mut self,
        ns: Namespace<'_>,
    ) -> Result<BTreeMap<String, TableMetadata>, DatabaseError>;
    fn completions(&mut self, ns: Namespace<'_>) -> Result<CompletionSchema, DatabaseError>;
}

pub(crate) trait Tables {
    fn read_page(
        &mut self,
        page: TablePageQuery<'_>,
        refresh: bool,
    ) -> Result<TablePage, DatabaseError>;
    fn structure(
        &mut self,
        ns: Namespace<'_>,
        table: &str,
    ) -> Result<TableStructure, DatabaseError>;
    fn ddl(&mut self, ns: Namespace<'_>, table: &str) -> Result<String, DatabaseError>;
    fn full_cell(&mut self, request: &CellRequest) -> Result<FullCell, DatabaseError>;
    fn preview_changes(
        &mut self,
        request: &TableChangeRequest,
    ) -> Result<Vec<ChangePreview>, DatabaseError>;
}
