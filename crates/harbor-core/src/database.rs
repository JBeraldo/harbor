use crate::sql::quote_identifier;
use crate::table::metadata::{OrderColumn, TableMetadata, load_metadata, order_by};
use mysql::consts::{ColumnFlags, ColumnType};
use mysql::prelude::{Protocol, Queryable};
use mysql::{Conn, ResultSet, Row, TxOpts, Value};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

const MAX_RESULT_ROWS: usize = 500;
const MAX_CELL_CHARS: usize = 500;
const MAX_BINARY_BYTES: usize = 248;
const MAX_QUERY_EXPORT_BYTES: u64 = 64 * 1024 * 1024;

struct LimitedExport {
    file: tempfile::NamedTempFile,
    written: u64,
    limit: u64,
}

impl std::io::Write for LimitedExport {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() as u64 > self.limit.saturating_sub(self.written) {
            return Err(std::io::Error::other(
                "Query export exceeds its temporary storage limit",
            ));
        }
        let count = self.file.write(bytes)?;
        self.written += count as u64;
        Ok(count)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryResults {
    pub columns: Vec<String>,
    pub foreign_key_values: Vec<HashMap<String, SqlValue>>,
    pub rows: Vec<Vec<String>>,
    pub null_cells: Vec<Vec<bool>>,
    pub truncated_cells: Vec<Vec<bool>>,
    pub binary_columns: Vec<bool>,
    pub json_columns: Vec<bool>,
    pub primary_key_columns: Vec<String>,
    pub row_keys: Vec<Vec<SqlValue>>,
    pub row_versions: Vec<String>,
    pub affected_rows: u64,
    pub truncated: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", content = "value")]
pub enum SqlValue {
    #[serde(rename = "null")]
    Null,
    #[serde(rename = "bytes")]
    Bytes(Vec<u8>),
    #[serde(rename = "int")]
    Int(String),
    #[serde(rename = "uint")]
    UInt(String),
    #[serde(rename = "float")]
    Float(String),
    #[serde(rename = "double")]
    Double(String),
    #[serde(rename = "date")]
    Date(DateValue),
    #[serde(rename = "time")]
    Time(TimeValue),
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DateValue {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub micros: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeValue {
    pub negative: bool,
    pub days: u32,
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    pub micros: u32,
}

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

impl SqlValue {
    fn from_mysql(value: &Value) -> Self {
        match value {
            Value::NULL => Self::Null,
            Value::Bytes(value) => Self::Bytes(value.clone()),
            Value::Int(value) => Self::Int(value.to_string()),
            Value::UInt(value) => Self::UInt(value.to_string()),
            Value::Float(value) => Self::Float(value.to_string()),
            Value::Double(value) => Self::Double(value.to_string()),
            Value::Date(year, month, day, hour, minute, second, micros) => Self::Date(DateValue {
                year: *year,
                month: *month,
                day: *day,
                hour: *hour,
                minute: *minute,
                second: *second,
                micros: *micros,
            }),
            Value::Time(negative, days, hours, minutes, seconds, micros) => Self::Time(TimeValue {
                negative: *negative,
                days: *days,
                hours: *hours,
                minutes: *minutes,
                seconds: *seconds,
                micros: *micros,
            }),
        }
    }

    pub(crate) fn to_mysql(&self) -> Result<Value, String> {
        match self {
            Self::Null => Ok(Value::NULL),
            Self::Bytes(value) => Ok(Value::Bytes(value.clone())),
            Self::Int(value) => value
                .parse::<i64>()
                .map(Value::Int)
                .map_err(|error| format!("Invalid integer primary key: {error}")),
            Self::UInt(value) => value
                .parse::<u64>()
                .map(Value::UInt)
                .map_err(|error| format!("Invalid unsigned primary key: {error}")),
            Self::Float(value) => value
                .parse::<f32>()
                .map(Value::Float)
                .map_err(|error| format!("Invalid float primary key: {error}")),
            Self::Double(value) => value
                .parse::<f64>()
                .map(Value::Double)
                .map_err(|error| format!("Invalid numeric primary key: {error}")),
            Self::Date(value) => Ok(Value::Date(
                value.year,
                value.month,
                value.day,
                value.hour,
                value.minute,
                value.second,
                value.micros,
            )),
            Self::Time(value) => Ok(Value::Time(
                value.negative,
                value.days,
                value.hours,
                value.minutes,
                value.seconds,
                value.micros,
            )),
        }
    }

    pub(crate) fn preview(&self) -> String {
        match self {
            Self::Null => "NULL".to_owned(),
            Self::Bytes(value) => match String::from_utf8(value.clone()) {
                Ok(text) => format!("{text:?}"),
                Err(_) => {
                    use std::fmt::Write as _;
                    let mut hex = String::with_capacity(2 + value.len() * 2);
                    hex.push_str("0x");
                    for byte in value {
                        write!(&mut hex, "{byte:02x}").expect("writing to a String cannot fail");
                    }
                    hex
                }
            },
            Self::Int(value) | Self::UInt(value) | Self::Float(value) | Self::Double(value) => {
                value.clone()
            }
            Self::Date(value) => format!(
                "{:?}",
                format!(
                    "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:06}",
                    value.year,
                    value.month,
                    value.day,
                    value.hour,
                    value.minute,
                    value.second,
                    value.micros
                )
            ),
            Self::Time(value) => format!(
                "{:?}",
                format!(
                    "{}{}:{:02}:{:02}.{:06}",
                    if value.negative { "-" } else { "" },
                    u64::from(value.days) * 24 + u64::from(value.hours),
                    value.minutes,
                    value.seconds,
                    value.micros
                )
            ),
        }
    }
}

pub fn load_tables(connection: &mut Conn, database: &str) -> Result<Vec<String>, String> {
    let tables = connection
        .query(format!("SHOW TABLES FROM {}", quote_identifier(database)))
        .map_err(|error| error.to_string())?;
    connection
        .query_drop(format!("USE {}", quote_identifier(database)))
        .map_err(|error| error.to_string())?;
    Ok(tables)
}

pub fn get_table_ddl(connection: &mut Conn, database: &str, table: &str) -> Result<String, String> {
    let exists: Option<String> = connection
        .exec_first(
            "SELECT TABLE_NAME FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND TABLE_TYPE = 'BASE TABLE'",
            (database, table),
        )
        .map_err(|error| error.to_string())?;
    if exists.is_none() {
        return Err("Table was not found or is not accessible".to_owned());
    }

    let sql = show_create_table_statement(database, table);
    let row: Option<Row> = connection
        .query_first(sql)
        .map_err(|error| error.to_string())?;
    row.and_then(|row| row.get::<String, usize>(1))
        .ok_or_else(|| "The server did not return a table definition".to_owned())
}

fn show_create_table_statement(database: &str, table: &str) -> String {
    format!(
        "SHOW CREATE TABLE {}.{}",
        quote_identifier(database),
        quote_identifier(table)
    )
}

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
) -> Result<QueryResults, String> {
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
) -> Result<QueryResults, String> {
    let metadata = load_metadata(connection, database, table)?;
    let (results, _) = read_table_page(
        connection,
        &metadata,
        TablePageQuery {
            database,
            table,
            filter_expression,
            sort_column,
            sort_descending,
            page_size,
            offset,
            equality_filters,
            cursor: None,
        },
    )?;
    Ok(results)
}

#[derive(Deserialize, Serialize)]
pub struct PageCursor {
    order: Vec<(String, bool)>,
    values: Vec<SqlValue>,
}

pub struct TablePageQuery<'a> {
    pub database: &'a str,
    pub table: &'a str,
    pub filter_expression: Option<&'a str>,
    pub sort_column: Option<&'a str>,
    pub sort_descending: bool,
    pub page_size: usize,
    pub offset: u64,
    pub equality_filters: &'a [EqualityFilter],
    pub cursor: Option<&'a PageCursor>,
}

struct PageRows<'a> {
    metadata: &'a TableMetadata,
    limit: usize,
    cursor_order: &'a [OrderColumn<'a>],
}

pub fn read_table_page(
    connection: &mut Conn,
    metadata: &TableMetadata,
    page: TablePageQuery<'_>,
) -> Result<(QueryResults, Option<PageCursor>), String> {
    if !(1..=MAX_RESULT_ROWS).contains(&page.page_size) {
        return Err("Page size must be between 1 and 500".into());
    }
    let order = metadata.order_columns(page.sort_column, page.sort_descending)?;
    let cursor_order = if metadata.supports_cursor(&order) {
        order.as_slice()
    } else {
        &[]
    };
    let (mut conditions, mut parameters) =
        table_conditions(metadata, page.filter_expression, page.equality_filters)?;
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
    let mut result = connection
        .exec_iter(&sql, mysql::Params::Positional(parameters))
        .map_err(|error| error.to_string())?;
    let (results, boundary) = collect_result_set(
        result.iter().ok_or("Query returned no results")?,
        Some(PageRows {
            metadata,
            limit: page.page_size,
            cursor_order,
        }),
        &mut None,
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
    database: &str,
    table: &str,
    filter_expression: Option<&str>,
    sort_column: Option<&str>,
    sort_descending: bool,
    equality_filters: &[EqualityFilter],
) -> Result<(String, Vec<Value>), String> {
    let (conditions, parameters) = table_conditions(metadata, filter_expression, equality_filters)?;
    let order = metadata.order_columns(sort_column, sort_descending)?;
    Ok((
        select_table_sql(database, table, &conditions, &order),
        parameters,
    ))
}

fn table_conditions(
    metadata: &TableMetadata,
    filter_expression: Option<&str>,
    equality_filters: &[EqualityFilter],
) -> Result<(Vec<String>, Vec<Value>), String> {
    let filter_expression = filter_expression.unwrap_or_default().trim();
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
    for filter in equality_filters {
        if !metadata.columns.iter().any(|c| c.name == filter.column) {
            return Err("Related column no longer exists".into());
        }
        conditions.push(format!("{} <=> ?", quote_identifier(&filter.column)));
        parameters.push(filter.value.to_mysql()?);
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

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryBatch {
    pub results: Vec<QueryResults>,
    pub error: Option<String>,
    pub omitted_results: usize,
    #[serde(skip)]
    pub exports: Vec<Option<tempfile::NamedTempFile>>,
}

pub fn run_query_batch(connection: &mut Conn, sql: &str) -> QueryBatch {
    let mut batch = QueryBatch {
        results: Vec::new(),
        error: None,
        omitted_results: 0,
        exports: Vec::new(),
    };
    let mut query_result = match connection.query_iter(sql) {
        Ok(result) => result,
        Err(error) => {
            batch.error = Some(error.to_string());
            return batch;
        }
    };
    let mut remaining_export_bytes = MAX_QUERY_EXPORT_BYTES;
    while let Some(result_set) = query_result.iter() {
        let mut writer = if batch.results.len() < 20 && !result_set.columns().as_ref().is_empty() {
            tempfile::NamedTempFile::new().ok().map(|file| {
                csv::Writer::from_writer(LimitedExport {
                    file,
                    written: 0,
                    limit: remaining_export_bytes,
                })
            })
        } else {
            None
        };
        match collect_result_set(result_set, None, &mut writer) {
            Ok((result, _)) if batch.results.len() < 20 => {
                let export = writer.and_then(|writer| writer.into_inner().ok());
                if let Some(export) = &export {
                    remaining_export_bytes = remaining_export_bytes.saturating_sub(export.written);
                }
                batch.exports.push(export.map(|export| export.file));
                batch.results.push(result);
            }
            Ok(_) => batch.omitted_results += 1,
            Err(error) => {
                batch.error = Some(error);
                break;
            }
        }
    }
    batch
}

#[cfg(test)]
pub fn run_query(connection: &mut Conn, sql: &str) -> Result<QueryResults, String> {
    let mut batch = run_query_batch(connection, sql);
    match batch.error {
        Some(error) => Err(error),
        None => batch
            .results
            .drain(..)
            .next()
            .ok_or_else(|| "Query returned no results".into()),
    }
}

fn collect_result_set<T: Protocol>(
    mut query_result: ResultSet<'_, '_, '_, '_, T>,
    page: Option<PageRows<'_>>,
    export: &mut Option<csv::Writer<LimitedExport>>,
) -> Result<(QueryResults, Option<Vec<SqlValue>>), String> {
    let (columns, binary_columns, mut json_columns, mut primary_key_indices) = {
        let metadata = query_result.columns();
        let columns = metadata
            .as_ref()
            .iter()
            .map(|column| column.name_str().into_owned())
            .collect::<Vec<_>>();
        let binary_columns = metadata
            .as_ref()
            .iter()
            .map(|column| is_binary_column(column.column_type(), column.character_set()))
            .collect::<Vec<_>>();
        let json_columns = metadata
            .as_ref()
            .iter()
            .map(|column| column.column_type() == ColumnType::MYSQL_TYPE_JSON)
            .collect::<Vec<_>>();
        let primary_key_indices = metadata
            .as_ref()
            .iter()
            .enumerate()
            .filter_map(|(index, column)| {
                column
                    .flags()
                    .contains(ColumnFlags::PRI_KEY_FLAG)
                    .then_some(index)
            })
            .collect::<Vec<_>>();
        (columns, binary_columns, json_columns, primary_key_indices)
    };
    let mut reference_indices = Vec::new();
    let mut cursor_indices = Vec::new();
    if let Some(page) = &page {
        let visible_columns = page.metadata.columns.iter().filter(|column| {
            !column
                .extra
                .split_whitespace()
                .any(|flag| flag.eq_ignore_ascii_case("invisible"))
        });
        let schema_changed =
            "The table structure changed. Refresh the table to reload its columns and keys.";
        if !visible_columns.map(|column| &column.name).eq(&columns) {
            return Err(schema_changed.into());
        }
        let key = page.metadata.primary_key();
        if key.is_empty() {
            // Result metadata for a view can expose keys from its base tables.
            primary_key_indices.clear();
        } else {
            let ordered = key
                .iter()
                .filter_map(|name| columns.iter().position(|column| column == name))
                .collect::<Vec<_>>();
            if ordered.len() != primary_key_indices.len()
                || !ordered
                    .iter()
                    .all(|index| primary_key_indices.contains(index))
            {
                return Err(schema_changed.into());
            }
            // Editing requires every component of the key, including invisible columns.
            primary_key_indices = if ordered.len() == key.len() {
                ordered
            } else {
                Vec::new()
            };
        }
        let reference_columns = page
            .metadata
            .foreign_keys
            .iter()
            .flat_map(|key| key.columns.iter())
            .collect::<HashSet<_>>();
        let declared_json = page
            .metadata
            .columns
            .iter()
            .filter(|column| column.column_type == "json")
            .map(|column| &column.name)
            .collect::<HashSet<_>>();
        for (index, name) in columns.iter().enumerate() {
            json_columns[index] |= declared_json.contains(name);
            if reference_columns.contains(name) {
                reference_indices.push(index);
            }
        }
        if let Some(indices) = page
            .cursor_order
            .iter()
            .map(|field| columns.iter().position(|name| name == field.name))
            .collect::<Option<Vec<_>>>()
        {
            cursor_indices = indices;
        }
    }
    let limit = page.map_or(MAX_RESULT_ROWS, |page| page.limit);
    if export
        .as_mut()
        .is_some_and(|writer| writer.write_record(&columns).is_err())
    {
        *export = None;
    }
    let primary_key_columns = primary_key_indices
        .iter()
        .map(|index| columns[*index].clone())
        .collect::<Vec<_>>();
    let affected_rows = query_result.affected_rows();

    let mut rows = Vec::new();
    let mut foreign_key_values = Vec::new();
    let mut null_cells = Vec::new();
    let mut truncated_cells = Vec::new();
    let mut row_keys = Vec::new();
    let mut row_versions = Vec::new();
    let mut truncated = false;
    let mut boundary = None;
    for row in query_result.by_ref() {
        let row = row.map_err(|error| error.to_string())?;
        if let Some(writer) = export.as_mut() {
            let values = binary_columns
                .iter()
                .enumerate()
                .map(|(index, binary)| {
                    crate::transfer::csv_value(
                        row.as_ref(index).ok_or("Missing cell")?,
                        *binary,
                        row.columns_ref()[index].column_type(),
                    )
                })
                .collect::<Result<Vec<_>, String>>();
            if values
                .and_then(|values| {
                    writer
                        .write_record(values)
                        .map_err(|error| error.to_string())
                })
                .is_err()
            {
                *export = None;
            }
        }
        if rows.len() == limit {
            truncated = true;
            continue;
        }
        if rows.len() + 1 == limit && !cursor_indices.is_empty() {
            boundary = cursor_indices
                .iter()
                .map(|index| {
                    row.as_ref(*index)
                        .filter(|value| {
                            matches!(value, Value::Int(_) | Value::UInt(_) | Value::Bytes(_))
                        })
                        .map(SqlValue::from_mysql)
                })
                .collect::<Option<Vec<_>>>();
        }

        let values = (0..columns.len())
            .map(|index| {
                row.as_ref(index)
                    .map(|value| {
                        display_value(value, binary_columns.get(index).copied().unwrap_or(false))
                    })
                    .unwrap_or_else(|| "<missing>".to_owned())
            })
            .collect();
        let null_values = (0..columns.len())
            .map(|index| matches!(row.as_ref(index), Some(Value::NULL)))
            .collect();
        let truncated_values = (0..columns.len())
            .map(|index| {
                row.as_ref(index).is_some_and(|value| {
                    is_display_truncated(value, binary_columns.get(index).copied().unwrap_or(false))
                })
            })
            .collect();
        let keys = primary_key_indices
            .iter()
            .filter_map(|index| row.as_ref(*index).map(SqlValue::from_mysql))
            .collect();
        foreign_key_values.push(
            reference_indices
                .iter()
                .filter_map(|&index| {
                    row.as_ref(index)
                        .map(|v| (columns[index].clone(), SqlValue::from_mysql(v)))
                })
                .collect(),
        );
        row_versions.push(hash_row(&row));
        rows.push(values);
        null_cells.push(null_values);
        truncated_cells.push(truncated_values);
        row_keys.push(keys);
    }

    Ok((
        QueryResults {
            foreign_key_values,
            columns,
            rows,
            null_cells,
            truncated_cells,
            binary_columns,
            json_columns,
            primary_key_columns,
            row_keys,
            row_versions,
            affected_rows,
            truncated,
        },
        boundary.filter(|_| truncated),
    ))
}

pub(crate) fn is_binary_column(column_type: ColumnType, character_set: u16) -> bool {
    use ColumnType::*;
    // MySQL also uses charset 63 for numbers and dates. Only string/blob
    // types use that charset to distinguish binary data from text.
    matches!(
        column_type,
        MYSQL_TYPE_BIT | MYSQL_TYPE_GEOMETRY | MYSQL_TYPE_VECTOR
    ) || (character_set == 63
        && matches!(
            column_type,
            MYSQL_TYPE_STRING
                | MYSQL_TYPE_VAR_STRING
                | MYSQL_TYPE_VARCHAR
                | MYSQL_TYPE_TINY_BLOB
                | MYSQL_TYPE_MEDIUM_BLOB
                | MYSQL_TYPE_LONG_BLOB
                | MYSQL_TYPE_BLOB
        ))
}

fn is_display_truncated(value: &Value, binary: bool) -> bool {
    match value {
        Value::Bytes(bytes) if binary => bytes.len() > MAX_BINARY_BYTES,
        Value::Bytes(bytes) => String::from_utf8_lossy(bytes).chars().count() > MAX_CELL_CHARS,
        _ => false,
    }
}

pub(crate) fn hash_row(row: &Row) -> String {
    let mut hasher = Sha256::new();
    hasher.update((row.len() as u64).to_le_bytes());
    for (index, column) in row.columns_ref().iter().enumerate() {
        hasher.update((column.name_ref().len() as u64).to_le_bytes());
        hasher.update(column.name_ref());
        hasher.update([column.column_type() as u8]);
        hasher.update(column.flags().bits().to_le_bytes());
        match row.as_ref(index) {
            None => hasher.update([0]),
            Some(Value::NULL) => hasher.update([1]),
            Some(Value::Bytes(value)) => {
                hasher.update([2]);
                hasher.update((value.len() as u64).to_le_bytes());
                hasher.update(value);
            }
            Some(Value::Int(value)) => {
                hasher.update([3]);
                hasher.update(value.to_le_bytes());
            }
            Some(Value::UInt(value)) => {
                hasher.update([4]);
                hasher.update(value.to_le_bytes());
            }
            Some(Value::Float(value)) => {
                hasher.update([5]);
                hasher.update(value.to_bits().to_le_bytes());
            }
            Some(Value::Double(value)) => {
                hasher.update([6]);
                hasher.update(value.to_bits().to_le_bytes());
            }
            Some(Value::Date(year, month, day, hour, minute, second, micros)) => {
                hasher.update([7]);
                hasher.update(year.to_le_bytes());
                hasher.update([*month, *day, *hour, *minute, *second]);
                hasher.update(micros.to_le_bytes());
            }
            Some(Value::Time(negative, days, hours, minutes, seconds, micros)) => {
                hasher.update([8, u8::from(*negative)]);
                hasher.update(days.to_le_bytes());
                hasher.update([*hours, *minutes, *seconds]);
                hasher.update(micros.to_le_bytes());
            }
        }
    }
    format!("{:x}", hasher.finalize())
}

pub fn preview_table_changes(
    connection: &mut Conn,
    request: &TableChangeRequest,
) -> Result<Vec<ChangePreview>, String> {
    ensure_transactional_table(connection, &request.database, &request.table)?;
    build_table_changes(connection, request)
        .map(|changes| changes.into_iter().map(|change| change.preview).collect())
}

pub fn apply_table_changes_isolated(
    options: mysql::Opts,
    request: &TableChangeRequest,
) -> Result<usize, String> {
    // A console may own an open transaction. START TRANSACTION on that session
    // would implicitly commit it, including when a grid change later fails.
    let mut connection = Conn::new(options).map_err(|error| error.to_string())?;
    apply_table_changes(&mut connection, request)
}

pub fn apply_table_changes(
    connection: &mut Conn,
    request: &TableChangeRequest,
) -> Result<usize, String> {
    ensure_transactional_table(connection, &request.database, &request.table)?;
    let changes = build_table_changes(connection, request)?;
    let mut transaction = connection
        .start_transaction(TxOpts::default())
        .map_err(|error| error.to_string())?;
    transaction
        .query_drop(format!(
            "SELECT 1 FROM {}.{} LIMIT 0",
            quote_identifier(&request.database),
            quote_identifier(&request.table)
        ))
        .map_err(|e| e.to_string())?;
    let engine: Option<String> = transaction
        .exec_first(
            "SELECT ENGINE FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
            (&request.database, &request.table),
        )
        .map_err(|error| error.to_string())?;
    if !engine
        .as_deref()
        .is_some_and(|engine| engine.eq_ignore_ascii_case("InnoDB"))
    {
        return Err("The table is no longer an InnoDB table; edits were rolled back".to_owned());
    }

    let actual_primary_keys: Vec<String> = transaction
        .exec(
            "SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND CONSTRAINT_NAME = 'PRIMARY' \
             ORDER BY ORDINAL_POSITION",
            (&request.database, &request.table),
        )
        .map_err(|error| error.to_string())?;
    if actual_primary_keys != request.primary_key_columns {
        return Err("The table primary key changed; refresh it before applying edits".to_owned());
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
                .exec_first::<Row, _, _>(&select_sql, change.key_parameters.clone())
                .map_err(|error| error.to_string())?
                .ok_or_else(|| {
                    "A row changed or disappeared before the edit; all edits were rolled back"
                        .to_owned()
                })?;
            if hash_row(&current_row) != change.expected_version {
                return Err(
                    "A row changed after it was loaded; refresh it and reapply the edit".to_owned(),
                );
            }
        }

        let result = transaction
            .exec_iter(&change.preview.sql, change.parameters.clone())
            .map_err(|error| error.to_string())?;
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
                "A primary-key change matched more than one row; all edits were rolled back"
                    .to_owned(),
            );
        }
        if change.preview.operation == "delete" && affected_rows == 0 {
            return Err(
                "A row changed or disappeared before deletion; all edits were rolled back"
                    .to_owned(),
            );
        }
    }

    transaction.commit().map_err(|error| error.to_string())?;
    Ok(changes.len())
}

pub(crate) fn ensure_transactional_table(
    connection: &mut Conn,
    database: &str,
    table: &str,
) -> Result<(), String> {
    let engine: Option<String> = connection
        .exec_first(
            "SELECT ENGINE FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?",
            (database, table),
        )
        .map_err(|error| error.to_string())?;
    match engine {
        Some(engine) if engine.eq_ignore_ascii_case("InnoDB") => Ok(()),
        Some(engine) => Err(format!(
            "Staged edits require a transactional InnoDB table; this table uses {engine}"
        )),
        None => Err("Table metadata was not found".to_owned()),
    }
}

fn build_table_changes(
    connection: &mut Conn,
    request: &TableChangeRequest,
) -> Result<Vec<PreparedChange>, String> {
    if request.changes.is_empty() && request.inserts.is_empty() {
        return Err("There are no pending table changes".to_owned());
    }

    let actual_primary_keys: Vec<String> = connection
        .exec(
            "SELECT COLUMN_NAME FROM information_schema.KEY_COLUMN_USAGE \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND CONSTRAINT_NAME = 'PRIMARY' \
             ORDER BY ORDINAL_POSITION",
            (&request.database, &request.table),
        )
        .map_err(|error| error.to_string())?;
    if actual_primary_keys.is_empty()
        && (!request.changes.is_empty() || request.inserts.iter().any(|row| row.source.is_some()))
    {
        return Err("Editing requires a table with a primary key".to_owned());
    }
    if actual_primary_keys != request.primary_key_columns {
        return Err(
            "The table primary key changed; refresh the table before applying edits".to_owned(),
        );
    }

    let metadata = load_metadata(connection, &request.database, &request.table)?;
    let mut prepared = Vec::with_capacity(request.changes.len());

    for change in &request.changes {
        if change.keys.len() != actual_primary_keys.len()
            || change.keys.iter().any(|key| matches!(key, SqlValue::Null))
        {
            return Err("A pending change has an invalid primary key".to_owned());
        }
        if change.version.is_empty() {
            return Err("A pending change is missing its row version".to_owned());
        }
        if !change.delete && change.updates.is_empty() {
            return Err("An update has no changed columns".to_owned());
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
                    return Err(format!(
                        "Column {} cannot be edited in the data grid",
                        update.column
                    ));
                }
                if !seen_columns.insert(&update.column) {
                    return Err(format!(
                        "Column {} was edited more than once",
                        update.column
                    ));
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
                    return Err(format!("{} is generated by the database", column.name));
                }
                parameters.push(crate::table::row_ops::input_value(
                    column,
                    update.value.as_deref(),
                )?);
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
        )?;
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

pub(crate) fn display_value(value: &Value, binary: bool) -> String {
    match value {
        Value::NULL => "NULL".to_owned(),
        Value::Bytes(bytes) if binary => format_binary(bytes),
        Value::Bytes(bytes) => {
            let text = String::from_utf8_lossy(bytes);
            truncate_chars(&text, MAX_CELL_CHARS)
        }
        Value::Int(number) => number.to_string(),
        Value::UInt(number) => number.to_string(),
        Value::Float(number) => number.to_string(),
        Value::Double(number) => number.to_string(),
        Value::Date(year, month, day, 0, 0, 0, 0) => {
            format!("{year:04}-{month:02}-{day:02}")
        }
        Value::Date(year, month, day, hour, minute, second, micros) if *micros == 0 => {
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
        }
        Value::Date(year, month, day, hour, minute, second, micros) => {
            format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{micros:06}")
        }
        Value::Time(negative, days, hours, minutes, seconds, micros) => {
            let sign = if *negative { "-" } else { "" };
            let total_hours = u64::from(*days) * 24 + u64::from(*hours);
            if *micros == 0 {
                format!("{sign}{total_hours:02}:{minutes:02}:{seconds:02}")
            } else {
                format!("{sign}{total_hours:02}:{minutes:02}:{seconds:02}.{micros:06}")
            }
        }
    }
}

fn format_binary(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let preview = &bytes[..bytes.len().min(MAX_BINARY_BYTES)];
    let mut value = String::with_capacity(2 + preview.len() * 2 + 3);
    value.push_str("0x");
    for byte in preview {
        write!(&mut value, "{byte:02x}").expect("writing to a String cannot fail");
    }
    if bytes.len() > MAX_BINARY_BYTES {
        value.push_str("...");
    }
    value
}

fn truncate_chars(value: &str, max_chars: usize) -> String {
    let mut characters = value.chars();
    let mut result = characters.by_ref().take(max_chars).collect::<String>();
    if characters.next().is_some() {
        result = value.chars().take(max_chars.saturating_sub(3)).collect();
        result.push_str("...");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use mysql::OptsBuilder;
    use std::time::Duration;

    #[test]
    fn query_export_storage_limit_rejects_excess_without_writing_it() {
        use std::io::Write;
        let mut export = LimitedExport {
            file: tempfile::NamedTempFile::new().unwrap(),
            written: 0,
            limit: 4,
        };
        export.write_all(b"1234").unwrap();
        assert!(export.write_all(b"5").is_err());
        assert_eq!(std::fs::read(export.file.path()).unwrap(), b"1234");
    }

    #[test]
    fn query_results_retain_full_csv_values() {
        use crate::test_support::{Server, query, select};
        let value = "7".repeat(200);
        let sent = value.clone();
        let server = Server::start(move |stream| {
            assert_eq!(query(stream), "SELECT long_value");
            select(stream, 1, &sent, false);
        });
        let mut connection = server.connect();
        let batch = run_query_batch(&mut connection, "SELECT long_value");
        assert!(batch.error.is_none());
        let data = std::fs::read_to_string(batch.exports[0].as_ref().unwrap().path()).unwrap();
        assert_eq!(data, format!("value\n{value}\n"));
        drop(connection);
        server.finish();
    }

    #[test]
    fn query_export_keeps_rows_beyond_the_preview() {
        use crate::test_support::{Server, query, send};
        let server = Server::start(|stream| {
            assert_eq!(query(stream), "SELECT many");
            send(stream, 1, &[1]);
            let mut column = Vec::new();
            for part in ["def", "", "", "", "value", ""] {
                column.push(part.len() as u8);
                column.extend(part.as_bytes());
            }
            column.push(12);
            column.extend(63_u16.to_le_bytes());
            column.extend(20_u32.to_le_bytes());
            column.push(3);
            column.extend([0; 5]);
            send(stream, 2, &column);
            send(stream, 3, &[254, 0, 0, 2, 0]);
            for index in 0..501 {
                send(stream, (4 + index) as u8, &[1, b'1']);
            }
            send(stream, (4_u16 + 501) as u8, &[254, 0, 0, 2, 0]);
        });
        let mut connection = server.connect();
        let batch = run_query_batch(&mut connection, "SELECT many");
        assert!(batch.error.is_none(), "{:?}", batch.error);
        assert_eq!(batch.results[0].rows.len(), 500);
        assert!(batch.results[0].truncated);
        let data = std::fs::read_to_string(batch.exports[0].as_ref().unwrap().path()).unwrap();
        assert_eq!(data.lines().count(), 502);
        drop(connection);
        server.finish();
    }

    #[test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL or MariaDB database"]
    fn batch_preserves_results_and_session_database_after_a_later_error() {
        let options = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let mut connection = Conn::new(options).unwrap();
        let batch = run_query_batch(
            &mut connection,
            "SELECT 1 AS first_result; USE information_schema; SELECT 2 AS second_result; SELECT * FROM harbor_missing_table",
        );
        assert!(batch.error.is_some());
        assert_eq!(batch.results.len(), 3, "{:?}", batch.error);
        assert_eq!(batch.results[0].rows[0][0], "1");
        assert_eq!(batch.results[2].rows[0][0], "2");
        let database: String = connection
            .query_first("SELECT DATABASE()")
            .unwrap()
            .unwrap();
        assert_eq!(database, "information_schema");
    }

    #[test]
    fn batch_errors_after_the_first_result_are_propagated() {
        use crate::test_support::{Server, error, query, select};
        let server = Server::start(|stream| {
            assert_eq!(query(stream), "SELECT 1; SELECT * FROM missing");
            let sequence = select(stream, 1, "1", true);
            error(stream, sequence);
        });
        let mut connection = server.connect();
        let result = run_query(&mut connection, "SELECT 1; SELECT * FROM missing");
        assert!(
            result.is_err(),
            "a later statement error must fail the batch"
        );
        server.finish();
    }

    #[test]
    fn batches_check_errors_after_empty_results_and_leave_the_session_usable() {
        use crate::test_support::{Server, error, ok, query, select};
        let server = Server::start(|stream| {
            assert_eq!(query(stream), "SET @x = 1; SELECT * FROM missing");
            ok(stream, 1, true);
            error(stream, 2);
            assert_eq!(query(stream), "SELECT 2; SELECT 3");
            let sequence = select(stream, 1, "2", true);
            select(stream, sequence, "3", false);
            assert_eq!(query(stream), "SELECT 4");
            select(stream, 1, "4", false);
        });
        let mut connection = server.connect();
        assert!(run_query(&mut connection, "SET @x = 1; SELECT * FROM missing").is_err());
        assert_eq!(
            run_query(&mut connection, "SELECT 2; SELECT 3")
                .unwrap()
                .rows,
            vec![vec!["2"]]
        );
        assert_eq!(
            run_query(&mut connection, "SELECT 4").unwrap().rows,
            vec![vec!["4"]]
        );
        server.finish();
    }

    #[test]
    fn silent_servers_are_bounded_by_the_read_timeout() {
        use crate::test_support::{Server, query};
        let (release, waiting) = std::sync::mpsc::channel();
        let server = Server::start(move |stream| {
            assert_eq!(query(stream), "SELECT 1");
            waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        });
        let options = OptsBuilder::from_opts(server.options.clone())
            .read_timeout(Some(Duration::from_millis(50)));
        let mut connection = Conn::new(options).unwrap();
        let result = run_query(&mut connection, "SELECT 1");
        release.send(()).unwrap();
        assert!(
            result.is_err(),
            "the client must not wait for the server forever"
        );
        server.finish();
    }

    #[test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
    fn isolated_grid_edits_do_not_commit_an_open_console_transaction() {
        let options = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let mut console = Conn::new(options.clone()).unwrap();
        let mut observer = Conn::new(options.clone()).unwrap();
        let database: String = console.query_first("SELECT DATABASE()").unwrap().unwrap();
        let table = format!("isolated_edits_{}", uuid::Uuid::new_v4().simple());
        let qualified = format!(
            "{}.{}",
            quote_identifier(&database),
            quote_identifier(&table)
        );
        console
            .query_drop(format!(
                "CREATE TABLE {qualified} (id INT PRIMARY KEY, value INT) ENGINE=InnoDB"
            ))
            .unwrap();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            console
                .query_drop(format!("INSERT INTO {qualified} VALUES (1, 10)"))
                .unwrap();
            let page = filter_table(&mut observer, &database, &table, None, None, false).unwrap();
            console.query_drop("BEGIN").unwrap();
            console
                .query_drop(format!("INSERT INTO {qualified} VALUES (2, 20)"))
                .unwrap();
            let request = TableChangeRequest {
                database: database.clone(),
                table: table.clone(),
                primary_key_columns: page.primary_key_columns.clone(),
                inserts: vec![],
                changes: vec![RowChange {
                    keys: page.row_keys[0].clone(),
                    version: page.row_versions[0].clone(),
                    delete: false,
                    updates: vec![CellUpdate {
                        column: "value".into(),
                        value: Some("11".into()),
                    }],
                }],
            };
            assert_eq!(apply_table_changes_isolated(options, &request).unwrap(), 1);
            let rows: Vec<(i32, i32)> = observer
                .query(format!("SELECT * FROM {qualified} ORDER BY id"))
                .unwrap();
            assert_eq!(
                rows,
                [(1, 11)],
                "the pending console insert must remain uncommitted"
            );
            console.query_drop("ROLLBACK").unwrap();
            let rows: Vec<(i32, i32)> = console
                .query(format!("SELECT * FROM {qualified} ORDER BY id"))
                .unwrap();
            assert_eq!(rows, [(1, 11)]);
        }));
        let _ = console.query_drop("ROLLBACK");
        observer
            .query_drop(format!("DROP TABLE {qualified}"))
            .unwrap();
        if let Err(error) = outcome {
            std::panic::resume_unwind(error);
        }
    }

    #[test]
    fn binary_metadata_does_not_make_numbers_or_dates_read_only() {
        use ColumnType::*;
        for kind in [
            MYSQL_TYPE_LONG,
            MYSQL_TYPE_LONGLONG,
            MYSQL_TYPE_NEWDECIMAL,
            MYSQL_TYPE_DOUBLE,
            MYSQL_TYPE_DATETIME,
            MYSQL_TYPE_DATE,
            MYSQL_TYPE_TIME,
            MYSQL_TYPE_JSON,
        ] {
            assert!(!is_binary_column(kind, 63), "{kind:?} must not be binary");
        }
        assert!(!is_binary_column(MYSQL_TYPE_VAR_STRING, 45));
        assert!(!is_binary_column(MYSQL_TYPE_BLOB, 45));
        for kind in [
            MYSQL_TYPE_VAR_STRING,
            MYSQL_TYPE_STRING,
            MYSQL_TYPE_BLOB,
            MYSQL_TYPE_BIT,
            MYSQL_TYPE_GEOMETRY,
            MYSQL_TYPE_VECTOR,
        ] {
            assert!(is_binary_column(kind, 63), "{kind:?} must remain binary");
        }
    }

    #[test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
    fn indexed_cursor_preserves_composite_keys_filters_and_page_boundaries() {
        let options = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let mut conn = Conn::new(options).unwrap();
        let database: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
        let table = format!("cursor_{}", uuid::Uuid::new_v4().simple());
        let target = format!(
            "{}.{}",
            quote_identifier(&database),
            quote_identifier(&table)
        );
        conn.query_drop(format!("CREATE TABLE {target} (tenant BIGINT UNSIGNED NOT NULL, code VARCHAR(80) NOT NULL, label VARCHAR(20), PRIMARY KEY (tenant, code)) ENGINE=InnoDB")).unwrap();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let tenant = 18_446_744_073_709_551_600_u64;
            for code in ["a'", "Áb", "b", "c", "d"] {
                conn.exec_drop(
                    format!("INSERT INTO {target} VALUES (?, ?, 'same')"),
                    (tenant, code),
                )
                .unwrap();
            }
            let metadata = load_metadata(&mut conn, &database, &table).unwrap();
            let filter = [EqualityFilter {
                column: "tenant".into(),
                value: SqlValue::UInt(tenant.to_string()),
            }];
            let page = |offset, cursor| TablePageQuery {
                database: &database,
                table: &table,
                filter_expression: None,
                sort_column: None,
                sort_descending: false,
                page_size: 2,
                offset,
                equality_filters: &filter,
                cursor,
            };
            let (first, cursor) = read_table_page(&mut conn, &metadata, page(0, None)).unwrap();
            assert_eq!(
                first
                    .rows
                    .iter()
                    .map(|row| row[1].as_str())
                    .collect::<Vec<_>>(),
                ["a'", "Áb"]
            );
            let cursor = cursor.expect("indexed composite key should produce a cursor");
            let (second, cursor) =
                read_table_page(&mut conn, &metadata, page(999_999, Some(&cursor))).unwrap();
            assert_eq!(
                second
                    .rows
                    .iter()
                    .map(|row| row[1].as_str())
                    .collect::<Vec<_>>(),
                ["b", "c"]
            );
            let cursor = cursor.expect("second page should have a cursor");
            let (last, cursor) =
                read_table_page(&mut conn, &metadata, page(999_999, Some(&cursor))).unwrap();
            assert_eq!(last.rows[0][1], "d");
            assert!(!last.truncated && cursor.is_none());
            let mut unordered = page(0, None);
            unordered.sort_column = Some("label");
            assert!(
                read_table_page(&mut conn, &metadata, unordered)
                    .unwrap()
                    .1
                    .is_none()
            );
            conn.exec_batch(
                format!("INSERT INTO {target} VALUES (?, ?, 'same')"),
                (0..500).map(|index| (tenant, format!("z{index:03}"))),
            )
            .unwrap();
            let mut full_page = page(0, None);
            full_page.page_size = 500;
            let (first, cursor) = read_table_page(&mut conn, &metadata, full_page).unwrap();
            assert_eq!(first.rows.len(), 500);
            assert!(first.truncated && cursor.is_some());
            conn.query_drop(format!(
                "ALTER TABLE {target} DROP PRIMARY KEY, ADD UNIQUE KEY unique_key (tenant, code)"
            ))
            .unwrap();
            conn.query_drop(format!("ALTER TABLE {target} DROP INDEX unique_key"))
                .unwrap();
            assert!(read_table_page(&mut conn, &metadata, page(0, None)).is_err());
        }));
        conn.query_drop(format!("DROP TABLE {target}")).unwrap();
        outcome.unwrap();
    }

    #[test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
    fn paginated_tables_preserve_composite_foreign_key_values() {
        let url = std::env::var("MYSQL_TEST_URL").unwrap();
        let mut conn = Conn::new(mysql::Opts::from_url(&url).unwrap()).unwrap();
        let db: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let parent = format!("parent_{suffix}");
        let child = format!("child_{suffix}");
        let parent_sql = format!("{}.{}", quote_identifier(&db), quote_identifier(&parent));
        let child_sql = format!("{}.{}", quote_identifier(&db), quote_identifier(&child));
        conn.query_drop(format!("CREATE TABLE {parent_sql} (tenant BIGINT UNSIGNED, code VARCHAR(80), PRIMARY KEY (tenant, code)) ENGINE=InnoDB")).unwrap();
        conn.query_drop(format!("CREATE TABLE {child_sql} (id INT PRIMARY KEY, tenant BIGINT UNSIGNED, code VARCHAR(80), label VARCHAR(10), FOREIGN KEY (tenant, code) REFERENCES {parent_sql} (tenant, code)) ENGINE=InnoDB")).unwrap();
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let tenant = 18_446_744_073_709_551_600_u64;
            let code = "quoted ' value; --";
            conn.exec_drop(
                format!("INSERT INTO {parent_sql} VALUES (?, ?)"),
                (tenant, code),
            )
            .unwrap();
            for id in 1..=5 {
                conn.exec_drop(
                    format!("INSERT INTO {child_sql} VALUES (?, ?, ?, 'same')"),
                    (id, tenant, code),
                )
                .unwrap();
            }
            let meta = load_metadata(&mut conn, &db, &child).unwrap();
            assert_eq!(meta.foreign_keys[0].columns, ["tenant", "code"]);
            assert_eq!(meta.foreign_keys[0].referenced_columns, ["tenant", "code"]);
            let first = filter_table_page(
                &mut conn,
                &db,
                &child,
                None,
                Some("label"),
                false,
                2,
                0,
                &[],
            )
            .unwrap();
            let second = filter_table_page(
                &mut conn,
                &db,
                &child,
                None,
                Some("label"),
                false,
                2,
                2,
                &[],
            )
            .unwrap();
            let last = filter_table_page(
                &mut conn,
                &db,
                &child,
                None,
                Some("label"),
                false,
                2,
                4,
                &[],
            )
            .unwrap();
            assert_eq!(
                first.rows.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(),
                ["1", "2"]
            );
            assert_eq!(
                second
                    .rows
                    .iter()
                    .map(|r| r[0].as_str())
                    .collect::<Vec<_>>(),
                ["3", "4"]
            );
            assert_eq!(last.rows.len(), 1);
            assert!(first.truncated && second.truncated && !last.truncated);
            let filters = meta.foreign_keys[0]
                .columns
                .iter()
                .zip(&meta.foreign_keys[0].referenced_columns)
                .map(|(source, target)| EqualityFilter {
                    column: target.clone(),
                    value: first.foreign_key_values[0][source].clone(),
                })
                .collect::<Vec<_>>();
            let related =
                filter_table_page(&mut conn, &db, &parent, None, None, false, 100, 0, &filters)
                    .unwrap();
            assert_eq!(related.rows.len(), 1);
            assert_eq!(related.rows[0][0], tenant.to_string());
            assert_eq!(related.rows[0][1], code);
            assert!(
                !first.binary_columns[1],
                "numeric foreign keys must be editable"
            );
            let request = TableChangeRequest {
                inserts: Vec::new(),
                database: db.clone(),
                table: child.clone(),
                primary_key_columns: first.primary_key_columns.clone(),
                changes: vec![RowChange {
                    keys: first.row_keys[0].clone(),
                    version: first.row_versions[0].clone(),
                    delete: false,
                    updates: vec![CellUpdate {
                        column: "tenant".into(),
                        value: None,
                    }],
                }],
            };
            assert_eq!(apply_table_changes(&mut conn, &request).unwrap(), 1);
            let updated = filter_table_page(
                &mut conn,
                &db,
                &child,
                Some("id = 1"),
                None,
                false,
                100,
                0,
                &[],
            )
            .unwrap();
            assert!(updated.null_cells[0][1]);
            assert!(
                filter_table_page(&mut conn, &db, &child, None, None, false, 0, 0, &[]).is_err()
            );
            assert!(
                filter_table_page(&mut conn, &db, &child, None, None, false, 501, 0, &[]).is_err()
            );
        }));
        conn.query_drop(format!("DROP TABLE {child_sql}")).unwrap();
        conn.query_drop(format!("DROP TABLE {parent_sql}")).unwrap();
        outcome.unwrap();
    }

    #[test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
    fn table_edits_preserve_row_versions_and_detect_conflicts() {
        let url = std::env::var("MYSQL_TEST_URL").expect("set MYSQL_TEST_URL to a test database");
        let mut connection = Conn::new(mysql::Opts::from_url(&url).unwrap()).unwrap();
        let database: String = connection
            .query_first("SELECT DATABASE()")
            .unwrap()
            .unwrap();
        let table = format!("harbor_regression_{}", uuid::Uuid::new_v4().simple());
        let qualified = format!(
            "{}.{}",
            quote_identifier(&database),
            quote_identifier(&table)
        );
        connection
            .query_drop(format!(
                "CREATE TABLE {qualified} (id INT PRIMARY KEY, name VARCHAR(100), \
             created_at DATETIME(3), score DOUBLE) ENGINE=InnoDB"
            ))
            .unwrap();

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            connection
                .query_drop(format!(
                    "INSERT INTO {qualified} VALUES \
                 (1, 'first', '2026-01-02 03:04:05.123456', 1.25), \
                 (2, 'second', '2026-01-03 04:05:06.654321', 2.5)"
                ))
                .unwrap();
            let loaded =
                filter_table(&mut connection, &database, &table, None, Some("id"), false).unwrap();
            let mut request = TableChangeRequest {
                inserts: Vec::new(),
                database: database.clone(),
                table: table.clone(),
                primary_key_columns: loaded.primary_key_columns.clone(),
                changes: vec![RowChange {
                    keys: loaded.row_keys[0].clone(),
                    version: loaded.row_versions[0].clone(),
                    delete: false,
                    updates: vec![CellUpdate {
                        column: "name".to_owned(),
                        value: Some("updated".to_owned()),
                    }],
                }],
            };
            request.changes[0].updates[0] = CellUpdate {
                column: "score".into(),
                value: Some("not a number".into()),
            };
            assert!(preview_table_changes(&mut connection, &request).is_err());
            assert!(apply_table_changes(&mut connection, &request).is_err());
            request.changes[0].updates[0] = CellUpdate {
                column: "created_at".into(),
                value: Some("2026-01-02 03:04:05.123001".into()),
            };
            assert!(preview_table_changes(&mut connection, &request).is_err());
            request.changes[0].updates[0].value = Some("2026-01-02 03:04:05.123000".into());
            assert!(preview_table_changes(&mut connection, &request).is_ok());
            request.changes[0].updates[0] = CellUpdate {
                column: "name".into(),
                value: Some("updated".into()),
            };
            assert_eq!(
                preview_table_changes(&mut connection, &request)
                    .unwrap()
                    .len(),
                1
            );
            assert_eq!(apply_table_changes(&mut connection, &request).unwrap(), 1);
            let name: String = connection
                .query_first(format!("SELECT name FROM {qualified} WHERE id = 1"))
                .unwrap()
                .unwrap();
            assert_eq!(name, "updated");

            let refreshed =
                filter_table(&mut connection, &database, &table, None, Some("id"), false).unwrap();
            request.changes[0].version = refreshed.row_versions[0].clone();
            request.changes[0].updates[0].value = Some("must roll back".to_owned());
            request.changes.push(RowChange {
                keys: refreshed.row_keys[1].clone(),
                version: refreshed.row_versions[1].clone(),
                delete: true,
                updates: vec![],
            });
            connection
                .query_drop(format!(
                    "UPDATE {qualified} SET name = 'external' WHERE id = 2"
                ))
                .unwrap();
            let error = apply_table_changes(&mut connection, &request).unwrap_err();
            assert!(error.contains("row changed after it was loaded"), "{error}");
            let names: Vec<String> = connection
                .query(format!("SELECT name FROM {qualified} ORDER BY id"))
                .unwrap();
            assert_eq!(names, vec!["updated", "external"]);

            let refreshed =
                filter_table(&mut connection, &database, &table, None, Some("id"), false).unwrap();
            request.changes = vec![RowChange {
                keys: refreshed.row_keys[1].clone(),
                version: refreshed.row_versions[1].clone(),
                delete: true,
                updates: vec![],
            }];
            assert_eq!(apply_table_changes(&mut connection, &request).unwrap(), 1);
            let count: u64 = connection
                .query_first(format!("SELECT COUNT(*) FROM {qualified}"))
                .unwrap()
                .unwrap();
            assert_eq!(count, 1);
        }));
        connection
            .query_drop(format!("DROP TABLE {qualified}"))
            .unwrap();
        if let Err(error) = outcome {
            std::panic::resume_unwind(error);
        }
    }

    #[test]
    fn quotes_mysql_identifiers() {
        assert_eq!(quote_identifier("order"), "`order`");
        assert_eq!(quote_identifier("a`b"), "`a``b`");
    }

    #[test]
    fn show_create_table_quotes_both_identifiers() {
        assert_eq!(
            show_create_table_statement("my`db", "order`items"),
            "SHOW CREATE TABLE `my``db`.`order``items`"
        );
    }

    #[test]
    fn filter_expression_allows_quoted_delimiters_but_rejects_comments_and_statements() {
        assert!(!contains_unsafe_filter_syntax("name = 'a;-- /* # b'"));
        assert!(!contains_unsafe_filter_syntax("name = `part;name`"));
        assert!(contains_unsafe_filter_syntax("id = 1; DROP TABLE users"));
        assert!(contains_unsafe_filter_syntax("id = 1 -- comment"));
        assert!(contains_unsafe_filter_syntax("id = 1 /* comment */"));
        assert!(contains_unsafe_filter_syntax(
            "name = 'x\\') ; DELETE FROM users; SELECT ('"
        ));
        assert!(contains_unsafe_filter_syntax("name = 'x\\' # comment"));
        for control in ['\u{0001}', '\u{001a}', '\u{007f}'] {
            assert!(contains_unsafe_filter_syntax(&format!(
                "id = 1 --{control} comment"
            )));
        }
    }

    #[test]
    fn displays_null_and_binary_values() {
        assert_eq!(display_value(&Value::NULL, false), "NULL");
        assert_eq!(display_value(&Value::Bytes(vec![0, 255]), true), "0x00ff");
    }

    #[test]
    fn truncates_long_cells_without_splitting_utf8() {
        let text = "é".repeat(MAX_CELL_CHARS + 4);
        let display = truncate_chars(&text, MAX_CELL_CHARS);
        assert_eq!(display.chars().count(), MAX_CELL_CHARS);
        assert!(display.ends_with("..."));
    }
}
