use mysql::{Row, Value, consts::ColumnType};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) const MAX_CELL_CHARS: usize = 500;
pub(crate) const MAX_BINARY_BYTES: usize = 248;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(tag = "type", content = "value")]
pub enum SqlValue {
    #[serde(rename = "null")]
    Null,
    #[serde(rename = "text")]
    Text(String),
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

impl SqlValue {
    pub(super) fn from_mysql(value: &Value) -> Self {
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
            Self::Text(text) => Ok(Value::Bytes(text.as_bytes().to_vec())),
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
            Self::Text(text) => format!("{text:?}"),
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

pub(super) fn is_display_truncated(value: &Value, binary: bool) -> bool {
    match value {
        Value::Bytes(bytes) if binary => bytes.len() > MAX_BINARY_BYTES,
        Value::Bytes(bytes) => {
            bytes.len() > MAX_CELL_CHARS * 4
                || String::from_utf8_lossy(bytes)
                    .chars()
                    .nth(MAX_CELL_CHARS)
                    .is_some()
        }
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
    crate::digest_hex(&hasher.finalize())
}

pub(crate) fn display_value(value: &Value, binary: bool) -> String {
    match value {
        Value::NULL => "NULL".to_owned(),
        Value::Bytes(bytes) if binary => format_binary(bytes),
        Value::Bytes(bytes) => {
            // One extra scalar ensures the ellipsis decision is correct at a split boundary.
            let text = String::from_utf8_lossy(&bytes[..bytes.len().min((MAX_CELL_CHARS + 1) * 4)]);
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

pub(crate) fn format_binary(bytes: &[u8]) -> String {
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

pub(crate) fn truncate_chars(value: &str, max_chars: usize) -> String {
    let mut characters = value.chars();
    let mut result = characters.by_ref().take(max_chars).collect::<String>();
    if characters.next().is_some() {
        result = value.chars().take(max_chars.saturating_sub(3)).collect();
        result.push_str("...");
    }
    result
}
