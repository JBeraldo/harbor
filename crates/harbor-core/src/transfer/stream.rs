use super::export::{csv_value, spreadsheet_cell};
use crate::{connection::DatabaseEngine, database::is_binary_column, error::DatabaseError};
use mysql::{Binary, QueryResult, Value};
use std::{
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

pub(crate) enum Field {
    Null,
    Text(String),
    Binary(String),
    Number(String),
}
impl Field {
    pub fn text(value: Option<&str>) -> Self {
        value.map_or(Self::Null, |v| Self::Text(v.into()))
    }
    fn value(&self) -> Option<&str> {
        match self {
            Self::Null => None,
            Self::Text(s) | Self::Binary(s) | Self::Number(s) => Some(s),
        }
    }
    pub(crate) fn sql(&self, engine: DatabaseEngine) -> String {
        match self {
            Self::Null => "NULL".into(),
            Self::Binary(hex) => format!("X'{}'", &hex[2..]),
            Self::Number(n) => n.clone(),
            Self::Text(s) if engine.is_mysql_family() => literal(s),
            Self::Text(s) if engine == DatabaseEngine::Postgres => {
                format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
            }
            Self::Text(s) if s.contains('\0') => format!(
                "CAST(X'{}' AS TEXT)",
                s.bytes().map(|b| format!("{b:02X}")).collect::<String>()
            ),
            Self::Text(s) => format!("'{}'", s.replace('\'', "''")),
        }
    }
}

enum Format<'a> {
    Csv(Box<csv::Writer<&'a mut File>>, bool),
    Json(BufWriter<&'a mut File>),
    Sql(BufWriter<&'a mut File>, String, DatabaseEngine),
}

pub(crate) struct Output<'a> {
    format: Format<'a>,
    names: Vec<String>,
    count: u64,
}

impl<'a> Output<'a> {
    pub fn new(
        path: &Path,
        out: &'a mut File,
        safe: bool,
        engine: DatabaseEngine,
        target: &str,
        names: Vec<String>,
    ) -> Result<Self, DatabaseError> {
        if names.is_empty() {
            return Err("Choose a query with result columns.".into());
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let format = if ext == "csv" {
            let mut csv = csv::Writer::from_writer(out);
            csv.write_record(
                names
                    .iter()
                    .map(|s| if safe { spreadsheet_cell(s) } else { s.clone() }),
            )
            .map_err(|e| e.to_string())?;
            Format::Csv(Box::new(csv), safe)
        } else {
            if names
                .iter()
                .map(|s| s.to_lowercase())
                .collect::<std::collections::HashSet<_>>()
                .len()
                != names.len()
            {
                return Err("Give duplicate columns unique aliases before exporting.".into());
            }
            let mut writer = BufWriter::new(out);
            match ext.as_str() {
                "json" => {
                    write!(writer, "[")?;
                    Format::Json(writer)
                }
                "sql" => {
                    let columns = names
                        .iter()
                        .map(|s| engine.quote_identifier(s))
                        .collect::<Vec<_>>()
                        .join(", ");
                    // Preserve explicit IDs, including GENERATED ALWAYS identities.
                    let overriding = if engine == DatabaseEngine::Postgres {
                        " OVERRIDING SYSTEM VALUE"
                    } else {
                        ""
                    };
                    Format::Sql(
                        writer,
                        format!("INSERT INTO {target} ({columns}){overriding} VALUES ("),
                        engine,
                    )
                }
                _ => return Err("Choose a .csv, .json or .sql file.".into()),
            }
        };
        Ok(Self {
            format,
            names,
            count: 0,
        })
    }

    pub fn write(&mut self, fields: Vec<Field>) -> Result<(), DatabaseError> {
        if fields.len() != self.names.len() {
            return Err("Result columns changed during export.".into());
        }
        match &mut self.format {
            Format::Csv(csv, safe) => {
                csv.write_record(fields.iter().map(|v| {
                    let text = match v.value() {
                        None => r"\N".to_owned(),
                        Some(s) if s.starts_with('\\') => format!("\\{s}"),
                        Some(s) => s.to_owned(),
                    };
                    if *safe { spreadsheet_cell(&text) } else { text }
                }))
                .map_err(|e| e.to_string())?;
            }
            Format::Json(out) => {
                write!(out, "{}\n{{", if self.count == 0 { "" } else { "," })?;
                for (i, (name, v)) in self.names.iter().zip(&fields).enumerate() {
                    if i != 0 {
                        write!(out, ",")?;
                    }
                    write!(
                        out,
                        "{}:{}",
                        serde_json::Value::String(name.clone()),
                        v.value()
                            .map_or(serde_json::Value::Null, |s| serde_json::Value::String(
                                s.into()
                            ))
                    )?;
                }
                write!(out, "}}")?;
            }
            Format::Sql(out, prefix, engine) => {
                let values = fields
                    .iter()
                    .map(|f| f.sql(*engine))
                    .collect::<Vec<_>>()
                    .join(", ");
                writeln!(out, "{prefix}{values});")?;
            }
        }
        self.count += 1;
        Ok(())
    }
    pub fn finish(mut self) -> Result<u64, DatabaseError> {
        match &mut self.format {
            Format::Csv(csv, _) => csv.flush()?,
            Format::Json(out) => {
                writeln!(out, "\n]")?;
                out.flush()?;
            }
            Format::Sql(out, ..) => out.flush()?,
        }
        Ok(self.count)
    }
}

pub(crate) fn write_rows(
    query: QueryResult<'_, '_, '_, Binary>,
    path: &Path,
    table: &str,
    out: &mut File,
    safe: bool,
    mut checkpoint: impl FnMut(u64) -> Result<(), String>,
) -> Result<u64, String> {
    let columns = query.columns().as_ref().to_vec();
    let names = columns.iter().map(|c| c.name_str().into_owned()).collect();
    let mut writer = Output::new(
        path,
        out,
        safe,
        DatabaseEngine::MySql,
        &crate::sql::quote_identifier(table),
        names,
    )
    .map_err(|e| e.to_string())?;
    for row in query {
        checkpoint(writer.count)?;
        let row = row.map_err(|e| e.to_string())?;
        let mut fields = Vec::with_capacity(columns.len());
        for (i, col) in columns.iter().enumerate() {
            let v = row.as_ref(i).ok_or("Missing cell")?;
            let binary = is_binary_column(col.column_type(), col.character_set());
            let text = csv_value(v, binary, col.column_type())?;
            fields.push(match v {
                Value::NULL => Field::Null,
                Value::Bytes(_) if binary => Field::Binary(text),
                _ => Field::Text(if text.starts_with("\\\\") {
                    text[1..].to_owned()
                } else {
                    text
                }),
            });
        }
        writer.write(fields).map_err(|e| e.to_string())?;
    }
    writer.finish().map_err(|e| e.to_string())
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
