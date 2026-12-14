//! Database types shared by session operations and the UI.
mod mutations;
mod pagination;
mod results;
#[cfg(test)]
mod tests;
mod values;

pub use mutations::{CellUpdate, ChangePreview, RowChange, TableChangeRequest};
pub use pagination::{EqualityFilter, PageCursor, TablePageQuery};
pub use results::{PreviewBudget, QueryBatch, QueryResults};
pub use values::{DateValue, SqlValue, TimeValue};

pub(crate) use mutations::{
    apply_table_changes_isolated, ensure_transactional_table, preview_table_changes,
};
pub(crate) use pagination::{read_table_page, table_select};
#[cfg(test)]
pub(crate) use results::run_query_batch;
pub(crate) use results::run_with_budget;
pub(crate) use values::{display_value, hash_row, is_binary_column};
#[cfg(test)]
pub(crate) use {mutations::apply_table_changes, pagination::filter_table_page};

use crate::{error::DatabaseError, sql::quote_identifier};
use mysql::{Conn, Row, prelude::Queryable};

const MAX_RESULT_ROWS: usize = 500;

pub(crate) fn select_database(
    connection: &mut Conn,
    database: &str,
) -> Result<Vec<String>, DatabaseError> {
    let tables = connection.query(format!("SHOW TABLES FROM {}", quote_identifier(database)))?;
    connection.query_drop(format!("USE {}", quote_identifier(database)))?;
    Ok(tables)
}

pub(crate) fn get_table_ddl(
    connection: &mut Conn,
    database: &str,
    table: &str,
) -> Result<String, DatabaseError> {
    let exists: Option<String> = connection.exec_first(
        "SELECT TABLE_NAME FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND TABLE_TYPE = 'BASE TABLE'",
        (database, table),
    )?;
    if exists.is_none() {
        return Err("Table was not found or is not accessible".into());
    }

    let sql = show_create_table_statement(database, table);
    let row: Option<Row> = connection.query_first(sql)?;
    row.and_then(|row| row.get::<String, usize>(1))
        .ok_or_else(|| "The server did not return a table definition".into())
}

fn show_create_table_statement(database: &str, table: &str) -> String {
    format!(
        "SHOW CREATE TABLE {}.{}",
        quote_identifier(database),
        quote_identifier(table)
    )
}
