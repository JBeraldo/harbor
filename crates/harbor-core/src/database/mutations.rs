use super::{SqlValue, hash_row};
use crate::{error::DatabaseError, sql::quote_identifier, table::metadata::load_metadata};
use mysql::{Conn, Row, TxOpts, Value, prelude::Queryable};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowChange {
    pub keys: Vec<SqlValue>,
    pub version: String,
    pub delete: bool,
    pub updates: Vec<CellUpdate>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CellUpdate {
    pub column: String,
    pub value: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableChangeRequest {
    pub database: String,
    pub table: String,
    pub primary_key_columns: Vec<String>,
    pub changes: Vec<RowChange>,
    #[serde(default)]
    pub inserts: Vec<crate::table::row_ops::InsertRow>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChangePreview {
    pub sql: String,
    pub parameters: Vec<String>,
    pub operation: String,
}

struct PreparedChange {
    preview: ChangePreview,
    parameters: Vec<Value>,
    key_parameters: Vec<Value>,
    expected_version: String,
}

pub fn preview_table_changes(
    connection: &mut Conn,
    request: &TableChangeRequest,
) -> Result<Vec<ChangePreview>, DatabaseError> {
    ensure_transactional_table(connection, &request.database, &request.table)?;
    build_table_changes(connection, request)
        .map(|changes| changes.into_iter().map(|change| change.preview).collect())
}

pub fn apply_table_changes_isolated(
    options: mysql::Opts,
    request: &TableChangeRequest,
) -> Result<usize, DatabaseError> {
    // A console may own an open transaction. START TRANSACTION on that session
    // would implicitly commit it, including when a grid change later fails.
    let mut connection = Conn::new(options).map_err(DatabaseError::Connection)?;
    apply_table_changes(&mut connection, request)
}

pub fn apply_table_changes(
    connection: &mut Conn,
    request: &TableChangeRequest,
) -> Result<usize, DatabaseError> {
    ensure_transactional_table(connection, &request.database, &request.table)?;
    let changes = build_table_changes(connection, request)?;
    let mut transaction = connection.start_transaction(TxOpts::default())?;
    transaction.query_drop(format!(
        "SELECT 1 FROM {}.{} LIMIT 0",
        quote_identifier(&request.database),
        quote_identifier(&request.table)
    ))?;
    let engine: Option<String> = transaction.exec_first(
        "SELECT ENGINE FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
        (&request.database, &request.table),
    )?;
    if !engine
        .as_deref()
        .is_some_and(|engine| engine.eq_ignore_ascii_case("InnoDB"))
    {
        return Err(DatabaseError::Conflict(
            "The table is no longer an InnoDB table; edits were rolled back",
        ));
    }

    let actual_primary_keys: Vec<String> = transaction.exec(
        "SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND CONSTRAINT_NAME = 'PRIMARY' \
             ORDER BY ORDINAL_POSITION",
        (&request.database, &request.table),
    )?;
    if actual_primary_keys != request.primary_key_columns {
        return Err(DatabaseError::Conflict(
            "The table primary key changed; refresh it before applying edits",
        ));
    }

    for change in &changes {
        if !change.expected_version.is_empty() {
            let where_clause = actual_primary_keys
                .iter()
                .map(|column| format!("{} = ?", quote_identifier(column)))
                .collect::<Vec<_>>()
                .join(" AND ");
            let select_sql = format!(
                "SELECT * FROM {}.{} WHERE {where_clause} FOR UPDATE",
                quote_identifier(&request.database),
                quote_identifier(&request.table)
            );
            let current_row = transaction
                .exec_first::<Row, _, _>(&select_sql, change.key_parameters.clone())?
                .ok_or_else(|| {
                    DatabaseError::Conflict(
                        "A row changed or disappeared before the edit; all edits were rolled back",
                    )
                })?;
            if hash_row(&current_row) != change.expected_version {
                return Err(DatabaseError::Conflict(
                    "A row changed after it was loaded; refresh it and reapply the edit",
                ));
            }
        }

        let result = transaction.exec_iter(&change.preview.sql, change.parameters.clone())?;
        let affected_rows = result.affected_rows();
        let warnings = result.warnings();
        drop(result);
        if warnings > 0 {
            return Err(
                "The server reported a conversion warning; all changes were rolled back".into(),
            );
        }

        if affected_rows > 1 {
            return Err(
                "A primary-key change matched more than one row; all edits were rolled back".into(),
            );
        }
        if change.preview.operation == "delete" && affected_rows == 0 {
            return Err(DatabaseError::Conflict(
                "A row changed or disappeared before deletion; all edits were rolled back",
            ));
        }
    }

    transaction.commit()?;
    Ok(changes.len())
}

pub(crate) fn ensure_transactional_table(
    connection: &mut Conn,
    database: &str,
    table: &str,
) -> Result<(), DatabaseError> {
    let engine: Option<String> = connection.exec_first(
        "SELECT ENGINE FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
        (database, table),
    )?;
    match engine {
        Some(engine) if engine.eq_ignore_ascii_case("InnoDB") => Ok(()),
        Some(engine) => Err(DatabaseError::Validation(format!(
            "Staged edits require a transactional InnoDB table; this table uses {engine}"
        ))),
        None => Err(DatabaseError::Conflict("Table metadata was not found")),
    }
}

fn build_table_changes(
    connection: &mut Conn,
    request: &TableChangeRequest,
) -> Result<Vec<PreparedChange>, DatabaseError> {
    if request.changes.is_empty() && request.inserts.is_empty() {
        return Err(DatabaseError::Validation(
            "There are no pending table changes".into(),
        ));
    }

    let actual_primary_keys: Vec<String> = connection.exec(
        "SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND CONSTRAINT_NAME = 'PRIMARY' \
             ORDER BY ORDINAL_POSITION",
        (&request.database, &request.table),
    )?;
    if actual_primary_keys.is_empty()
        && (!request.changes.is_empty() || request.inserts.iter().any(|row| row.source.is_some()))
    {
        return Err(DatabaseError::Validation(
            "Editing requires a table with a primary key".into(),
        ));
    }
    if actual_primary_keys != request.primary_key_columns {
        return Err(DatabaseError::Conflict(
            "The table primary key changed; refresh the table before applying edits",
        ));
    }

    let metadata = load_metadata(connection, &request.database, &request.table)?;
    let mut prepared = Vec::with_capacity(request.changes.len());

    for change in &request.changes {
        if change.keys.len() != actual_primary_keys.len()
            || change.keys.iter().any(|key| matches!(key, SqlValue::Null))
        {
            return Err(DatabaseError::Validation(
                "A pending change has an invalid primary key".into(),
            ));
        }
        if change.version.is_empty() {
            return Err(DatabaseError::Validation(
                "A pending change is missing its row version".into(),
            ));
        }
        if !change.delete && change.updates.is_empty() {
            return Err(DatabaseError::Validation(
                "An update has no changed columns".into(),
            ));
        }
        let where_clause = actual_primary_keys
            .iter()
            .map(|column| format!("{} = ?", quote_identifier(column)))
            .collect::<Vec<_>>()
            .join(" AND ");
        let mut key_parameters = Vec::with_capacity(actual_primary_keys.len());
        let mut key_previews = Vec::with_capacity(actual_primary_keys.len());
        for column in &actual_primary_keys {
            let index = request
                .primary_key_columns
                .iter()
                .position(|requested| requested == column)
                .ok_or_else(|| "The table primary key changed".to_owned())?;
            key_parameters.push(change.keys[index].to_mysql()?);
            key_previews.push(change.keys[index].preview());
        }
        let mut parameters = Vec::new();
        let (sql, preview_parameters, operation) = if change.delete {
            parameters.extend(key_parameters.iter().cloned());
            (
                format!(
                    "DELETE FROM {}.{} WHERE {where_clause} LIMIT 1",
                    quote_identifier(&request.database),
                    quote_identifier(&request.table)
                ),
                key_previews.clone(),
                "delete",
            )
        } else {
            let mut seen_columns = std::collections::HashSet::new();
            for update in &change.updates {
                if !metadata
                    .columns
                    .iter()
                    .any(|column| column.name == update.column)
                    || actual_primary_keys.contains(&update.column)
                {
                    return Err(DatabaseError::Validation(format!(
                        "Column {} cannot be edited in the data grid",
                        update.column
                    )));
                }
                if !seen_columns.insert(&update.column) {
                    return Err(DatabaseError::Validation(format!(
                        "Column {} was edited more than once",
                        update.column
                    )));
                }
            }

            let assignments = change
                .updates
                .iter()
                .map(|update| format!("{} = ?", quote_identifier(&update.column)))
                .collect::<Vec<_>>()
                .join(", ");
            let mut preview_parameters = Vec::new();
            for update in &change.updates {
                let column = metadata
                    .columns
                    .iter()
                    .find(|column| column.name == update.column)
                    .ok_or_else(|| format!("Column {} no longer exists", update.column))?;
                if crate::table::row_ops::generated(column) {
                    return Err(DatabaseError::Validation(format!(
                        "{} is generated by the database",
                        column.name
                    )));
                }
                parameters.push(
                    crate::table::row_ops::input_value(column, update.value.as_deref())
                        .map_err(DatabaseError::Validation)?,
                );
                match &update.value {
                    Some(value) => {
                        preview_parameters.push(format!("{:?}", value));
                    }
                    None => {
                        preview_parameters.push("NULL".to_owned());
                    }
                }
            }
            for parameter in &key_parameters {
                parameters.push(parameter.clone());
            }
            preview_parameters.extend(key_previews);
            (
                format!(
                    "UPDATE {}.{} SET {assignments} WHERE {where_clause} LIMIT 1",
                    quote_identifier(&request.database),
                    quote_identifier(&request.table)
                ),
                preview_parameters,
                "update",
            )
        };

        prepared.push(PreparedChange {
            preview: ChangePreview {
                sql,
                parameters: preview_parameters,
                operation: operation.to_owned(),
            },
            parameters,
            key_parameters,
            expected_version: change.version.clone(),
        });
    }

    for insert in &request.inserts {
        let plan = crate::table::row_ops::insert_plan(
            &request.database,
            &request.table,
            &metadata,
            insert,
        )
        .map_err(DatabaseError::Validation)?;
        let key_parameters = insert
            .source
            .as_ref()
            .map(|source| {
                source
                    .keys
                    .iter()
                    .map(SqlValue::to_mysql)
                    .collect::<Result<Vec<_>, _>>()
            })
            .transpose()?
            .unwrap_or_default();
        prepared.push(PreparedChange {
            preview: ChangePreview {
                sql: plan.sql,
                parameters: plan
                    .parameters
                    .iter()
                    .map(|v| SqlValue::from_mysql(v).preview())
                    .collect(),
                operation: "insert".into(),
            },
            parameters: plan.parameters,
            key_parameters,
            expected_version: insert
                .source
                .as_ref()
                .map(|s| s.version.clone())
                .unwrap_or_default(),
        });
    }
    prepared.sort_by_key(|change| change.preview.operation != "insert");
    Ok(prepared)
}
