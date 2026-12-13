#[derive(Debug, thiserror::Error)]
pub enum DatabaseError {
    #[error(transparent)]
    MySql(#[from] mysql::Error),
    #[error("Database connection lock is unavailable")]
    Unavailable,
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
