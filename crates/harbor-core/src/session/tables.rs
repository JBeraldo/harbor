use super::*;

impl DatabaseSession {
    pub fn select_database(&self, database: &str) -> Result<Vec<String>, DatabaseError> {
        self.interactive_read(|live| database::select_database(&mut live.conn, database))
    }

    // Table filters may refer to console variables or uncommitted rows.
    pub fn read_page(
        &self,
        page: TablePageQuery<'_>,
        refresh: bool,
    ) -> Result<TablePage, DatabaseError> {
        self.interactive_read(|live| {
            let Interactive {
                conn,
                table_metadata,
            } = live;
            let metadata = table_metadata.get(conn, page.database, page.table, refresh)?;
            let result = database::read_table_page(conn, metadata, page);

            match result {
                Ok((results, cursor)) => Ok(TablePage {
                    metadata: metadata.clone(),
                    results,
                    cursor,
                }),
                Err(error) => {
                    table_metadata.clear();
                    Err(error)
                }
            }
        })
    }

    pub fn table_structure(&self, db: &str, table: &str) -> Result<TableStructure, DatabaseError> {
        self.interactive_read(|live| {
            let Interactive {
                conn,
                table_metadata,
            } = live;
            let metadata = table_metadata.get(conn, db, table, true)?.clone();
            let details = metadata::load_table_details(conn, db, table);
            Ok(TableStructure { metadata, details })
        })
    }

    pub fn table_ddl(&self, db: &str, table: &str) -> Result<String, DatabaseError> {
        self.interactive_read(|live| database::get_table_ddl(&mut live.conn, db, table))
    }

    pub fn full_cell(&self, request: &CellRequest) -> Result<FullCell, DatabaseError> {
        self.interactive_read(|live| row_ops::full_cell(&mut live.conn, request))
    }

    pub fn preview_changes(
        &self,
        request: &TableChangeRequest,
    ) -> Result<Vec<ChangePreview>, DatabaseError> {
        self.interactive_read(|live| database::preview_table_changes(&mut live.conn, request))
    }

    pub fn apply_changes(&self, request: &TableChangeRequest) -> Result<usize, DatabaseError> {
        self.require_write()?;
        database::apply_table_changes_isolated(self.options.clone(), request)
    }
}
