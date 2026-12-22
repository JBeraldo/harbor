//! Shared keyset paging for SQLite and PostgreSQL. MySQL uses binary protocol
//! keys and its own index eligibility checks.
use super::{FilterOp, PageCursor, QueryResults, SqlValue, TablePageQuery};
use crate::{
    error::DatabaseError,
    sql::quote_standard_identifier as quote,
    table::metadata::{ColumnInfo, OrderColumn, TableMetadata},
};

pub(crate) struct Selection<P> {
    pub metadata: TableMetadata,
    pub sql: String,
    pub args: Vec<P>,
    pub keyset: Keyset,
}

pub(crate) struct Keyset(Vec<(String, bool)>);

impl Keyset {
    pub fn new(
        metadata: &TableMetadata,
        order: &[OrderColumn<'_>],
        supported: impl Fn(&ColumnInfo) -> bool,
    ) -> Self {
        // order_columns appends the primary key to break ties. NULL needs
        // engine-specific comparisons, so leave those orders on OFFSET.
        if metadata.primary_key().is_empty()
            || !order.iter().all(|field| {
                metadata.columns.iter().any(|column| {
                    column.name == field.name && !column.nullable && supported(column)
                })
            })
        {
            return Self(vec![]);
        }
        Self(
            order
                .iter()
                .map(|field| (field.name.to_owned(), field.descending))
                .collect(),
        )
    }

    pub fn next(self, results: &QueryResults) -> Option<PageCursor> {
        if !results.truncated || self.0.is_empty() {
            return None;
        }
        let last = results.rows.len().checked_sub(1)?;
        let values = self
            .0
            .iter()
            .map(|(name, _)| {
                let col = results.columns.iter().position(|column| column == name)?;
                // Only round-trip complete values of a known storage class.
                Some(results.cell_filter(last, col, FilterOp::Equal)?.value)
            })
            .collect::<Option<Vec<_>>>()?;
        Some(PageCursor {
            order: self.0,
            values,
        })
    }

    pub fn seek<'a>(
        &self,
        page: &TablePageQuery<'a>,
        mut bind: impl FnMut(&'a SqlValue) -> Result<String, DatabaseError>,
    ) -> Result<Option<String>, DatabaseError> {
        let Some(cursor) = page.cursor.filter(|cursor| {
            page.offset > 0
                && !self.0.is_empty()
                && cursor.order == self.0
                && cursor.values.len() == self.0.len()
                && !cursor.values.iter().any(|v| matches!(v, SqlValue::Null))
        }) else {
            return Ok(None);
        };
        let args = cursor
            .values
            .iter()
            .map(&mut bind)
            .collect::<Result<Vec<_>, _>>()?;
        let columns = self
            .0
            .iter()
            .map(|(name, _)| quote(name))
            .collect::<Vec<_>>();
        let op = if self.0[0].1 { "<" } else { ">" };
        // Only the user-selected leading column can be descending.
        let condition = if columns.len() == 1 {
            format!("{} {op} {}", columns[0], args[0])
        } else if self.0[0].1 {
            format!(
                "({0} < {1} OR ({0} = {1} AND ({2}) > ({3})))",
                columns[0],
                args[0],
                columns[1..].join(", "),
                args[1..].join(", ")
            )
        } else {
            format!("({}) > ({})", columns.join(", "), args.join(", "))
        };
        Ok(Some(condition))
    }
}
