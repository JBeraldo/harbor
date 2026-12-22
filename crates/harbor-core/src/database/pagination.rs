use super::{
    CellFilter, MAX_RESULT_ROWS, QueryResults, SqlValue,
    results::{PageRows, collect_result_set},
};
#[cfg(test)]
use crate::table::metadata::load_metadata;
use crate::{
    error::DatabaseError,
    sql::quote_identifier,
    table::metadata::{OrderColumn, TableMetadata, order_by},
};
use mysql::{Conn, Value, prelude::Queryable};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EqualityFilter {
    pub column: String,
    pub value: SqlValue,
}

// Retained for callers that want the default first page.
#[cfg(test)]
pub fn filter_table(
    connection: &mut Conn,
    database: &str,
    table: &str,
    filter_expression: Option<&str>,
    sort_column: Option<&str>,
    sort_descending: bool,
) -> Result<QueryResults, DatabaseError> {
    filter_table_page(
        connection,
        database,
        table,
        filter_expression,
        sort_column,
        sort_descending,
        500,
        0,
        &[],
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn filter_table_page(
    connection: &mut Conn,
    database: &str,
    table: &str,
    filter_expression: Option<&str>,
    sort_column: Option<&str>,
    sort_descending: bool,
    page_size: usize,
    offset: u64,
    equality_filters: &[EqualityFilter],
) -> Result<QueryResults, DatabaseError> {
    let metadata = load_metadata(connection, database, table)?;
    let (results, _) = read_table_page(
        connection,
        &metadata,
        TablePageQuery {
            database,
            schema: None,
            table,
            filter_expression,
            sort_column,
            sort_descending,
            page_size,
            offset,
            equality_filters,
            cell_filters: &[],
            cursor: None,
        },
    )?;
    Ok(results)
}

#[derive(Deserialize, Serialize)]
pub struct PageCursor {
    pub(super) order: Vec<(String, bool)>,
    pub(super) values: Vec<SqlValue>,
}

impl PageCursor {
    /// Approximate retained bytes, including owned column names and key buffers.
    pub fn retained_bytes(&self) -> usize {
        size_of::<Self>()
            + self.order.capacity() * size_of::<(String, bool)>()
            + self.values.capacity() * size_of::<SqlValue>()
            + self
                .order
                .iter()
                .map(|(name, _)| name.capacity())
                .sum::<usize>()
            + self
                .values
                .iter()
                .map(|v| match v {
                    SqlValue::Bytes(bytes) => bytes.capacity(),
                    SqlValue::Text(s)
                    | SqlValue::Int(s)
                    | SqlValue::UInt(s)
                    | SqlValue::Float(s)
                    | SqlValue::Double(s) => s.capacity(),
                    SqlValue::Null | SqlValue::Date(_) | SqlValue::Time(_) => 0,
                })
                .sum::<usize>()
    }
}

pub struct TablePageQuery<'a> {
    pub database: &'a str,
    pub schema: Option<&'a str>,
    pub table: &'a str,
    pub filter_expression: Option<&'a str>,
    pub sort_column: Option<&'a str>,
    pub sort_descending: bool,
    pub page_size: usize,
    pub offset: u64,
    pub cell_filters: &'a [CellFilter],
    pub equality_filters: &'a [EqualityFilter],
    pub cursor: Option<&'a PageCursor>,
}

impl<'a> TablePageQuery<'a> {
    pub(crate) fn namespace(&self) -> crate::driver::Namespace<'a> {
        crate::driver::Namespace {
            database: Some(self.database),
            schema: self.schema,
        }
    }
}

pub fn read_table_page(
    connection: &mut Conn,
    metadata: &TableMetadata,
    page: TablePageQuery<'_>,
) -> Result<(QueryResults, Option<PageCursor>), DatabaseError> {
    if !(1..=MAX_RESULT_ROWS).contains(&page.page_size) {
        return Err(DatabaseError::Validation(
            "Page size must be between 1 and 500".into(),
        ));
    }
    let order = metadata
        .order_columns(page.sort_column, page.sort_descending)
        .map_err(DatabaseError::Validation)?;
    let cursor_order = if metadata.supports_cursor(&order) {
        order.as_slice()
    } else {
        &[]
    };
    let (mut conditions, mut parameters) =
        table_conditions(metadata, &page).map_err(DatabaseError::Validation)?;
    let cursor = page.cursor.filter(|cursor| {
        page.offset > 0
            && !cursor_order.is_empty()
            && cursor.values.len() == cursor_order.len()
            && cursor.order.len() == cursor_order.len()
            && cursor
                .order
                .iter()
                .zip(cursor_order)
                .all(|((name, descending), field)| {
                    name == field.name && *descending == field.descending
                })
            && cursor.values.iter().all(|value| {
                matches!(
                    value,
                    SqlValue::Int(_) | SqlValue::UInt(_) | SqlValue::Bytes(_)
                )
            })
    });
    if let Some(cursor) = cursor {
        let values = cursor
            .values
            .iter()
            .map(SqlValue::to_mysql)
            .collect::<Result<Vec<_>, _>>()?;
        conditions.push(seek_condition(cursor_order, &values, &mut parameters));
    }
    let mut sql = select_table_sql(page.database, page.table, &conditions, &order);
    sql.push_str(" LIMIT ?");
    parameters.push(Value::UInt((page.page_size + 1) as u64));
    if cursor.is_none() {
        sql.push_str(" OFFSET ?");
        parameters.push(Value::UInt(page.offset));
    }

    // Match the binary protocol used by the locked read when verifying row versions.
    let mut result = connection.exec_iter(&sql, mysql::Params::Positional(parameters))?;
    let mut budget = super::TABLE_PAGE_BYTES;
    let (results, boundary) = collect_result_set(
        result.iter().ok_or("Query returned no results")?,
        Some(PageRows {
            metadata,
            limit: page.page_size,
            cursor_order,
        }),
        &mut None,
        &mut budget,
    )?;
    let next_cursor = boundary.map(|values| PageCursor {
        order: cursor_order
            .iter()
            .map(|field| (field.name.to_owned(), field.descending))
            .collect(),
        values,
    });
    Ok((results, next_cursor))
}

// The expanded comparison allows MySQL to use a range scan on composite indexes.
fn seek_condition(
    order: &[OrderColumn<'_>],
    values: &[Value],
    parameters: &mut Vec<Value>,
) -> String {
    let mut alternatives = Vec::with_capacity(order.len());
    for (index, field) in order.iter().enumerate() {
        let mut equalities = Vec::with_capacity(index + 1);
        for (prefix, value) in order[..index].iter().zip(&values[..index]) {
            equalities.push(format!("{} = ?", quote_identifier(prefix.name)));
            parameters.push(value.clone());
        }
        let comparison = if field.descending { '<' } else { '>' };
        equalities.push(format!("{} {comparison} ?", quote_identifier(field.name)));
        parameters.push(values[index].clone());
        alternatives.push(equalities.join(" AND "));
    }
    format!("({})", alternatives.join(" OR "))
}

pub(crate) fn table_select(
    metadata: &TableMetadata,
    page: &TablePageQuery<'_>,
) -> Result<(String, Vec<Value>), String> {
    let (conditions, parameters) = table_conditions(metadata, page)?;
    let order = metadata.order_columns(page.sort_column, page.sort_descending)?;
    Ok((
        select_table_sql(page.database, page.table, &conditions, &order),
        parameters,
    ))
}

fn table_conditions(
    metadata: &TableMetadata,
    page: &TablePageQuery<'_>,
) -> Result<(Vec<String>, Vec<Value>), String> {
    let filter_expression = page.filter_expression.unwrap_or_default().trim();
    if filter_expression.len() > 2_000 {
        return Err("Filter expression must be 2000 characters or fewer".into());
    }
    if contains_unsafe_filter_syntax(filter_expression) {
        return Err("Quick filters cannot contain SQL comments or statement separators".into());
    }
    let mut conditions = Vec::new();
    let mut parameters = Vec::new();
    if !filter_expression.is_empty() {
        conditions.push(format!("({filter_expression})"));
    }
    for filter in page.equality_filters {
        if !metadata.columns.iter().any(|c| c.name == filter.column) {
            return Err("Related column no longer exists".into());
        }
        conditions.push(format!("{} <=> ?", quote_identifier(&filter.column)));
        parameters.push(filter.value.to_mysql()?);
    }
    for filter in page.cell_filters {
        conditions.push(filter.condition(
            metadata,
            crate::connection::DatabaseEngine::MySql,
            |value| {
                parameters.push(value.to_mysql()?);
                Ok("?".into())
            },
        )?);
    }
    Ok((conditions, parameters))
}

fn select_table_sql(
    database: &str,
    table: &str,
    conditions: &[String],
    order: &[OrderColumn<'_>],
) -> String {
    let mut sql = format!(
        "SELECT * FROM {}.{}",
        quote_identifier(database),
        quote_identifier(table)
    );
    if !conditions.is_empty() {
        sql.push_str(&format!(" WHERE {}", conditions.join(" AND ")));
    }
    sql.push_str(&order_by(order));
    sql
}

pub(crate) fn contains_unsafe_filter_syntax(expression: &str) -> bool {
    unsafe_filter_with_escapes(expression, true) || unsafe_filter_with_escapes(expression, false)
}

fn unsafe_filter_with_escapes(expression: &str, backslash_escapes: bool) -> bool {
    let bytes = expression.as_bytes();
    let mut index = 0;
    let mut quote = None;

    while index < bytes.len() {
        let current = bytes[index];
        let next = bytes.get(index + 1).copied();
        if let Some(delimiter) = quote {
            if backslash_escapes && delimiter != b'`' && current == b'\\' {
                index = (index + 2).min(bytes.len());
            } else if current == delimiter {
                if next == Some(delimiter) {
                    index += 2;
                } else {
                    quote = None;
                    index += 1;
                }
            } else {
                index += 1;
            }
            continue;
        }

        match current {
            b'\'' | b'"' | b'`' => {
                quote = Some(current);
                index += 1;
            }
            b';' | b'#' => return true,
            b'/' if next == Some(b'*') => return true,
            b'-' if next == Some(b'-')
                && bytes.get(index + 2).is_none_or(|character| {
                    character.is_ascii_whitespace() || character.is_ascii_control()
                }) =>
            {
                return true;
            }
            _ => index += 1,
        }
    }

    false
}
