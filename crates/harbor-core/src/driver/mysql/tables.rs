use super::*;
use crate::table::{metadata, row_ops};

impl Tables for Live {
    fn read_page(
        &mut self,
        page: TablePageQuery<'_>,
        refresh: bool,
    ) -> Result<TablePage, DatabaseError> {
        let db = catalog::database(page.namespace())?;
        let metadata = self
            .table_metadata
            .get(&mut self.conn, db, page.table, refresh)?;
        match database::read_table_page(&mut self.conn, metadata, page) {
            Ok((results, cursor)) => Ok(TablePage {
                metadata: metadata.clone(),
                results,
                cursor,
            }),
            Err(error) => {
                self.table_metadata.clear();
                Err(error)
            }
        }
    }

    fn structure(
        &mut self,
        ns: Namespace<'_>,
        table: &str,
    ) -> Result<TableStructure, DatabaseError> {
        let db = catalog::database(ns)?;
        let metadata = self
            .table_metadata
            .get(&mut self.conn, db, table, true)?
            .clone();
        let details = metadata::load_table_details(&mut self.conn, db, table);
        Ok(TableStructure { metadata, details })
    }

    fn ddl(&mut self, ns: Namespace<'_>, table: &str) -> Result<String, DatabaseError> {
        database::get_table_ddl(&mut self.conn, catalog::database(ns)?, table)
    }

    fn full_cell(&mut self, request: &CellRequest) -> Result<FullCell, DatabaseError> {
        row_ops::full_cell(&mut self.conn, request)
    }

    fn preview_changes(
        &mut self,
        request: &TableChangeRequest,
    ) -> Result<Vec<ChangePreview>, DatabaseError> {
        database::preview_table_changes(&mut self.conn, request)
    }
}
