use super::export::{csv_value, spreadsheet_cell};
use crate::{database::is_binary_column, sql::quote_identifier};
use mysql::{Binary, QueryResult, Value};
use std::{io::Write, path::Path};

pub(crate) fn write_rows(
    query: QueryResult<'_, '_, '_, Binary>,
    path: &Path,
    table: &str,
    out: &mut std::fs::File,
    safe: bool,
    mut checkpoint: impl FnMut(u64) -> Result<(), String>,
) -> Result<u64, String> {
    let columns = query.columns().as_ref().to_vec();
    let names = columns
        .iter()
        .map(|c| c.name_str().into_owned())
        .collect::<Vec<_>>();
    if names.is_empty() {
        return Err("Choose a query with result columns.".into());
    }
    let ext = path
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let protect = |s: &String| if safe { spreadsheet_cell(s) } else { s.clone() };
    if ext == "csv" {
        let mut csv = csv::Writer::from_writer(out);
        csv.write_record(names.iter().map(protect))
            .map_err(|e| e.to_string())?;
        let mut count = 0;
        for row in query {
            checkpoint(count)?;
            let row = row.map_err(|e| e.to_string())?;
            for (i, col) in columns.iter().enumerate() {
                let text = csv_value(
                    row.as_ref(i).ok_or("Missing cell")?,
                    is_binary_column(col.column_type(), col.character_set()),
                    col.column_type(),
                )?;
                csv.write_field(if safe { spreadsheet_cell(&text) } else { text })
                    .map_err(|e| e.to_string())?;
            }
            csv.write_record(std::iter::empty::<&str>())
                .map_err(|e| e.to_string())?;
            count += 1;
        }
        csv.flush().map_err(|e| e.to_string())?;
        return Ok(count);
    }
    if !matches!(ext.as_str(), "sql" | "json") {
        return Err("Choose a .csv, .json or .sql file.".into());
    }
    let mut writer = std::io::BufWriter::new(out);
    let unique = names
        .iter()
        .map(|s| s.to_lowercase())
        .collect::<std::collections::HashSet<_>>();
    if unique.len() != names.len() {
        return Err("Give duplicate columns unique aliases before exporting.".into());
    }
    if ext == "json" {
        write!(writer, "[").map_err(|e| e.to_string())?;
    }
    let prefix = format!(
        "INSERT INTO {} ({}) VALUES (",
        quote_identifier(table),
        names
            .iter()
            .map(|s| quote_identifier(s))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let mut count = 0;
    for row in query {
        checkpoint(count)?;
        let row = row.map_err(|e| e.to_string())?;
        let mut values = Vec::with_capacity(columns.len());
        for (i, col) in columns.iter().enumerate() {
            let v = row.as_ref(i).ok_or("Missing cell")?;
            let binary = is_binary_column(col.column_type(), col.character_set());
            let mut text = csv_value(v, binary, col.column_type())?;

            if text.starts_with("\\\\") {
                text.remove(0);
            }
            let null = matches!(v, Value::NULL);
            if ext == "json" {
                values.push(format!(
                    "{}:{}",
                    serde_json::Value::String(names[i].clone()),
                    if null {
                        serde_json::Value::Null
                    } else {
                        serde_json::Value::String(text)
                    }
                ));
            } else {
                values.push(if null {
                    "NULL".into()
                } else if binary && matches!(v, Value::Bytes(_)) {
                    format!("X'{}'", &text[2..])
                } else {
                    literal(&text)
                });
            }
        }
        match ext.as_str() {
            "json" => write!(
                writer,
                "{}\n{{{}}}",
                if count == 0 { "" } else { "," },
                values.join(",")
            )
            .map_err(|e| e.to_string())?,
            _ => writeln!(writer, "{prefix}{});", values.join(", ")).map_err(|e| e.to_string())?,
        }
        count += 1;
    }
    if ext == "json" {
        writeln!(writer, "\n]").map_err(|e| e.to_string())?;
    }
    writer.flush().map_err(|e| e.to_string())?;
    Ok(count)
}

fn literal(value: &str) -> String {
    if value.contains(['\\', '\0', '\n', '\r', '\u{1a}']) {
        let hex = value
            .bytes()
            .map(|b| format!("{b:02X}"))
            .collect::<String>();
        format!("CONVERT(X'{hex}' USING utf8mb4)")
    } else {
        format!("'{}'", value.replace('\'', "''"))
    }
}

#[test]
fn literals_are_independent_of_backslash_mode() {
    assert_eq!(literal("O'Brien"), "'O''Brien'");
    assert_eq!(literal("\\N"), "CONVERT(X'5C4E' USING utf8mb4)");
}
