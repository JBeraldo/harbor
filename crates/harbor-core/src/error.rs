#[derive(Debug, thiserror::Error)]
pub enum DatabaseError {
    #[error("Could not connect to the database: {0}")]
    Connection(#[source] mysql::Error),
    #[error("File operation failed: {0}")]
    File(#[from] std::io::Error),
    #[error("{tool}: {detail}")]
    ExternalTool { tool: &'static str, detail: String },
    #[error("{0}")]
    Transaction(&'static str),
    #[error(transparent)]
    MySql(#[from] mysql::Error),
    #[error("SQLite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("PostgreSQL: {}", postgres_message(.0))]
    Postgres(#[from] tokio_postgres::Error),
    #[error("This database driver does not support {0}")]
    Unsupported(&'static str),
    #[error("Database connection lock is unavailable")]
    Unavailable,
    #[error(
        "Connection lost. Reconnect explicitly and verify any pending changes before retrying."
    )]
    Disconnected,
    #[error("Another console query is running")]
    Busy,
    #[error("Query cancelled. Earlier statements in a batch may already have completed.")]
    Cancelled,
    #[error(
        "Query exceeded the configured timeout. Earlier statements in a batch may already have completed."
    )]
    Timeout,
    #[error("{0}")]
    Conflict(&'static str),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    Operation(String),
}

impl From<String> for DatabaseError {
    fn from(message: String) -> Self {
        Self::Operation(message)
    }
}

impl From<&str> for DatabaseError {
    fn from(message: &str) -> Self {
        Self::Operation(message.into())
    }
}

impl serde::Serialize for DatabaseError {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

fn postgres_message(error: &tokio_postgres::Error) -> String {
    use std::error::Error;
    if let Some(db) = error.as_db_error() {
        return format!("{} ({})", db.message(), db.code().code());
    }
    match error.source() {
        Some(source) => format!("{error}: {source}"),
        None => error.to_string(),
    }
}
