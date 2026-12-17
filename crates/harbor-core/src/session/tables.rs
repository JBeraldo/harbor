use super::*;

impl DatabaseSession {
    pub fn select_database(&self, database: &str) -> Result<Vec<String>, DatabaseError> {
        self.interactive_read(|live| live.select_database(database))
    }

    // Table filters may refer to console variables or uncommitted rows.
    pub fn read_page(
        &self,
        page: TablePageQuery<'_>,
        refresh: bool,
    ) -> Result<TablePage, DatabaseError> {
        self.interactive_read(|live| live.tables()?.read_page(page, refresh))
    }

    pub fn table_structure(&self, db: &str, table: &str) -> Result<TableStructure, DatabaseError> {
        self.interactive_read(|live| live.tables()?.structure(db, table))
    }

    pub fn table_ddl(&self, db: &str, table: &str) -> Result<String, DatabaseError> {
        self.interactive_read(|live| live.tables()?.ddl(db, table))
    }

    pub fn full_cell(&self, request: &CellRequest) -> Result<FullCell, DatabaseError> {
        self.interactive_read(|live| live.tables()?.full_cell(request))
    }

    pub fn preview_changes(
        &self,
        request: &TableChangeRequest,
    ) -> Result<Vec<ChangePreview>, DatabaseError> {
        self.interactive_read(|live| live.tables()?.preview_changes(request))
    }

    pub fn apply_changes(&self, request: &TableChangeRequest) -> Result<usize, DatabaseError> {
        self.require_write()?;
        self.driver.apply_changes(request)
    }
}
