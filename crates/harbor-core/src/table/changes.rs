//! PostgreSQL and SQLite share standard quoted DML. The adapter binds
//! values in its native protocol and checks the source row under lock.
use super::{
    metadata::{ColumnInfo, TableMetadata},
    row_ops::{FullCell, automatic, generated},
};
use crate::{
    database::{ChangePreview, SqlValue, TableChangeRequest},
    error::DatabaseError,
    sql::quote_standard_identifier as quote,
};
use std::collections::HashSet;

pub(crate) struct Statement {
    pub sql: String,
    pub values: Vec<SqlValue>,
    pub source: Option<(Vec<SqlValue>, String)>,
    operation: &'static str,
}

impl Statement {
    pub fn preview(self) -> ChangePreview {
        ChangePreview {
            sql: self.sql,
            parameters: self.values.iter().map(SqlValue::preview).collect(),
            operation: self.operation.into(),
        }
    }
}

pub(crate) fn conflict() -> DatabaseError {
    DatabaseError::Conflict("Row or primary key changed. Refresh the table before retrying.")
}

pub(crate) fn check_keys(
    metadata: &TableMetadata,
    names: &[String],
    keys: &[SqlValue],
) -> Result<(), DatabaseError> {
    if names != metadata.primary_key()
        || keys.len() != names.len()
        || keys.is_empty()
        || keys.iter().any(|k| matches!(k, SqlValue::Null))
    {
        return Err(conflict());
    }
    Ok(())
}

pub(crate) fn predicate(names: &[String], offset: usize) -> String {
    // SQLite also supports $1, $2, ... in order of first appearance.
    names
        .iter()
        .enumerate()
        .map(|(i, name)| format!("{} = ${}", quote(name), offset + i + 1))
        .collect::<Vec<_>>()
        .join(" AND ")
}

pub(crate) fn full(value: Option<&str>, column: &ColumnInfo) -> Result<FullCell, DatabaseError> {
    if value.is_some_and(|s| s.len() > 16 * 1024 * 1024) {
        return Err(
            "This value exceeds the 16 MiB inspector limit. Use CSV export to retrieve it.".into(),
        );
    }
    Ok(FullCell {
        value: value.map(str::to_owned),
        json: matches!(
            column.column_type.to_ascii_lowercase().as_str(),
            "json" | "jsonb"
        ),
    })
}

pub(crate) fn input(
    column: &ColumnInfo,
    value: Option<&str>,
    sqlite: bool,
) -> Result<SqlValue, DatabaseError> {
    let Some(text) = value else {
        if !column.nullable {
            return Err(format!("{} cannot be NULL", column.name).into());
        }
        return Ok(SqlValue::Null);
    };
    if sqlite
        && column.column_type.eq_ignore_ascii_case("blob")
        && let Some(hex) = text.strip_prefix("0x")
    {
        if !hex.len().is_multiple_of(2) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("Expected a hexadecimal blob starting with 0x.".into());
        }
        return Ok(SqlValue::Bytes(
            (0..hex.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                .collect(),
        ));
    }
    if !sqlite && text.contains('\0') {
        return Err("PostgreSQL text cannot contain NUL.".into());
    }
    Ok(SqlValue::Text(text.into()))
}

pub(crate) fn plan(
    metadata: &TableMetadata,
    target: &str,
    req: &TableChangeRequest,
    sqlite: bool,
) -> Result<Vec<Statement>, DatabaseError> {
    let primary = metadata.primary_key();
    if req.primary_key_columns != primary {
        return Err(conflict());
    }
    let mut statements = Vec::new();
    let column = |name: &str| {
        metadata
            .columns
            .iter()
            .find(|c| c.name == name && !generated(c))
            .ok_or_else(|| DatabaseError::Validation(format!("Unknown or generated column {name}")))
    };
    for change in &req.changes {
        check_keys(metadata, primary, &change.keys)?;
        if change.version.is_empty() {
            return Err(conflict());
        }
        let mut values = Vec::new();
        let (operation, prefix) = if change.delete {
            ("delete", format!("DELETE FROM {target}"))
        } else {
            if change.updates.is_empty() {
                return Err("No cell changes to apply.".into());
            }
            let mut seen = HashSet::new();
            let mut set = Vec::new();
            for update in &change.updates {
                let c = column(&update.column)?;
                if primary.contains(&c.name) || !seen.insert(&c.name) {
                    return Err("Repeated or primary key column in update.".into());
                }
                values.push(input(c, update.value.as_deref(), sqlite)?);
                set.push(format!("{} = ${}", quote(&c.name), values.len()));
            }
            ("update", format!("UPDATE {target} SET {}", set.join(", ")))
        };
        let sql = format!("{prefix} WHERE {}", predicate(primary, values.len()));
        values.extend_from_slice(&change.keys);
        statements.push(Statement {
            sql,
            values,
            source: Some((change.keys.clone(), change.version.clone())),
            operation,
        });
    }
    for insert in &req.inserts {
        let mut seen = HashSet::new();
        for name in insert
            .values
            .iter()
            .map(|v| &v.column)
            .chain(&insert.defaults)
        {
            column(name)?;
            if !seen.insert(name) {
                return Err(format!("Repeated column {name}").into());
            }
        }
        if let Some(source) = &insert.source {
            check_keys(metadata, primary, &source.keys)?;
            if source.version.is_empty() {
                return Err(conflict());
            }
        }
        let mut values = Vec::new();
        let mut names = Vec::new();
        let mut expressions = Vec::new();
        for c in metadata.columns.iter().filter(|c| !generated(c)) {
            if let Some(v) = insert.values.iter().find(|v| v.column == c.name) {
                values.push(input(c, v.value.as_deref(), sqlite)?);
                expressions.push(format!("${}", values.len()));
            } else if insert.source.is_some() && !automatic(c) && !insert.defaults.contains(&c.name)
            {
                expressions.push(quote(&c.name));
            } else if !c.nullable && c.default_value.is_none() && !automatic(c) {
                return Err(format!("{} needs a value", c.name).into());
            } else {
                continue;
            }
            names.push(quote(&c.name));
        }
        let sql = if names.is_empty() {
            format!("INSERT INTO {target} DEFAULT VALUES")
        } else {
            let names = names.join(", ");
            let expressions = expressions.join(", ");
            if let Some(source) = &insert.source {
                let condition = predicate(primary, values.len());
                values.extend_from_slice(&source.keys);
                format!(
                    "INSERT INTO {target} ({names}) SELECT {expressions} FROM {target} WHERE {condition}"
                )
            } else {
                format!("INSERT INTO {target} ({names}) VALUES ({expressions})")
            }
        };
        statements.push(Statement {
            sql,
            values,
            source: insert
                .source
                .as_ref()
                .map(|s| (s.keys.clone(), s.version.clone())),
            operation: "insert",
        });
    }
    if statements.is_empty() {
        return Err("No row changes to apply.".into());
    }
    Ok(statements)
}
