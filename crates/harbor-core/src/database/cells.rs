use super::{QueryResults, SqlValue};
use crate::{
    connection::DatabaseEngine,
    table::{
        metadata::TableMetadata,
        row_ops::{automatic, generated},
    },
    transfer::stream::Field,
};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
pub enum FilterOp {
    Equal,
    NotEqual,
    Contains,
    IsNull,
    IsNotNull,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CellFilter {
    pub column: String,
    pub op: FilterOp,
    pub value: SqlValue,
}

impl CellFilter {
    pub(crate) fn condition<'a>(
        &'a self,
        metadata: &TableMetadata,
        engine: DatabaseEngine,
        bind: impl FnOnce(&'a SqlValue) -> Result<String, String>,
    ) -> Result<String, String> {
        let column = metadata
            .columns
            .iter()
            .find(|c| c.name == self.column)
            .ok_or("Filtered column no longer exists")?;
        let mut name = engine.quote_identifier(&self.column);
        // PostgreSQL json and xml have no equality operator. Match the text shown in the grid.
        if engine == DatabaseEngine::Postgres
            && matches!(self.op, FilterOp::Equal | FilterOp::NotEqual)
            && matches!(column.column_type.as_str(), "json" | "xml")
        {
            name.push_str("::pg_catalog.text");
        }
        Ok(match self.op {
            FilterOp::IsNull => format!("{name} IS NULL"),
            FilterOp::IsNotNull => format!("{name} IS NOT NULL"),
            FilterOp::Equal => format!("{name} = {}", bind(&self.value)?),
            FilterOp::NotEqual => format!("{name} <> {}", bind(&self.value)?),
            FilterOp::Contains => {
                let arg = bind(&self.value)?;
                match engine {
                    DatabaseEngine::Postgres => {
                        format!("pg_catalog.strpos({name}::pg_catalog.text, {arg}) > 0")
                    }
                    _ => format!("INSTR({name}, {arg}) > 0"),
                }
            }
        })
    }
}

// SQLite types may vary by row. PostgreSQL's text protocol returns input-ready text.
#[derive(Clone, Copy, Debug, Default)]
pub enum CellKind {
    #[default]
    Text,
    Integer,
    Real,
    Number,
    Binary,
    Unavailable,
}

impl QueryResults {
    fn kind(&self, row: usize, col: usize) -> CellKind {
        self.cell_kinds
            .get(row)
            .and_then(|r| r.get(col))
            .copied()
            .unwrap_or_default()
    }

    pub fn cell_filter(&self, row: usize, col: usize, op: FilterOp) -> Option<CellFilter> {
        let column = self.columns.get(col)?.clone();
        let text = self.rows.get(row)?.get(col)?;
        let value = if matches!(op, FilterOp::IsNull | FilterOp::IsNotNull) {
            SqlValue::Null
        } else {
            if self.truncated_cells[row][col]
                || self.null_cells[row][col]
                || (self.cell_kinds.is_empty() && self.binary_columns[col])
            {
                return None;
            }
            match (self.kind(row, col), op) {
                (CellKind::Unavailable | CellKind::Binary, _) => return None,
                (CellKind::Text, _) => SqlValue::Text(text.clone()),
                (_, FilterOp::Contains) => return None,
                (CellKind::Integer, _) => SqlValue::Int(text.clone()),
                (CellKind::Real, _) => SqlValue::Double(text.clone()),
                (CellKind::Number, _) if text.parse::<i64>().is_ok() => SqlValue::Int(text.clone()),
                (CellKind::Number, _) if text.parse::<u64>().is_ok() => {
                    SqlValue::UInt(text.clone())
                }
                (CellKind::Number, _) => SqlValue::Text(text.clone()),
            }
        };
        Some(CellFilter { column, op, value })
    }

    fn literal(&self, engine: DatabaseEngine, row: usize, col: usize) -> Result<String, String> {
        let text = self
            .rows
            .get(row)
            .and_then(|r| r.get(col))
            .ok_or("Select a loaded cell")?;
        if self.truncated_cells[row][col] {
            return Err(format!(
                "Cannot copy truncated values in {} as SQL",
                self.columns[col]
            ));
        }
        if self.null_cells[row][col] {
            return Ok("NULL".into());
        }
        let field = match self.kind(row, col) {
            CellKind::Text => Field::Text(text.clone()),
            CellKind::Binary
                if text
                    .strip_prefix("0x")
                    .is_some_and(|s| s.bytes().all(|b| b.is_ascii_hexdigit())) =>
            {
                Field::Binary(text.clone())
            }
            CellKind::Integer | CellKind::Number | CellKind::Real
                if text.parse::<f64>().is_ok_and(f64::is_finite) =>
            {
                // A whole-valued SQLite REAL must still be a floating-point literal.
                if matches!(self.kind(row, col), CellKind::Real) && !text.contains(['.', 'E', 'e'])
                {
                    Field::Number(format!("{text}.0"))
                } else {
                    Field::Number(text.clone())
                }
            }
            _ => {
                return Err(
                    "The selection includes a value that cannot be copied losslessly".into(),
                );
            }
        };
        Ok(field.sql(engine))
    }

    pub fn sql_values(
        &self,
        engine: DatabaseEngine,
        rows: &[usize],
        col: usize,
    ) -> Result<String, String> {
        Ok(rows
            .iter()
            .map(|&r| self.literal(engine, r, col))
            .collect::<Result<Vec<_>, _>>()?
            .join(", "))
    }

    pub fn sql_inserts(
        &self,
        engine: DatabaseEngine,
        table: &str,
        metadata: &TableMetadata,
        rows: &[usize],
        skip_ids: bool,
    ) -> Result<String, String> {
        let mut columns = Vec::new();
        let mut override_id = false;
        for (index, name) in self.columns.iter().enumerate() {
            let col = metadata
                .columns
                .iter()
                .find(|c| c.name == *name)
                .ok_or("Column metadata changed. Refresh the table.")?;
            if skip_ids && automatic(col) {
                continue;
            }
            if generated(col) {
                if engine != DatabaseEngine::Postgres || !col.extra.ends_with("AS IDENTITY") {
                    continue;
                }
                override_id = true;
            }
            columns.push((index, engine.quote_identifier(name)));
        }
        if columns.is_empty() {
            return Err("No insertable columns remain".into());
        }
        let names = columns
            .iter()
            .map(|(_, n)| n.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let overriding = if override_id {
            " OVERRIDING SYSTEM VALUE"
        } else {
            ""
        };
        let prefix = format!(
            "INSERT INTO {} ({names}){overriding} VALUES (",
            engine.quote_identifier(table)
        );
        let mut sql = String::new();
        for &r in rows {
            if !sql.is_empty() {
                sql.push('\n');
            }
            sql.push_str(&prefix);
            for (i, (c, _)) in columns.iter().enumerate() {
                if i > 0 {
                    sql.push_str(", ");
                }
                sql.push_str(&self.literal(engine, r, *c)?);
            }
            sql.push_str(");");
        }
        Ok(sql)
    }
}
