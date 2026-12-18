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

    pub fn table_structure<'a>(
        &self,
        ns: impl Into<Namespace<'a>>,
        table: &str,
    ) -> Result<TableStructure, DatabaseError> {
        self.interactive_read(|live| live.tables()?.structure(ns.into(), table))
    }

    pub fn table_ddl<'a>(
        &self,
        ns: impl Into<Namespace<'a>>,
        table: &str,
    ) -> Result<String, DatabaseError> {
        self.interactive_read(|live| live.tables()?.ddl(ns.into(), table))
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
        self.with_writer(|writer| writer.apply_changes(request))
    }

    pub(super) fn with_writer<T>(
        &self,
        f: impl FnOnce(&mut dyn driver::Writer) -> Result<T, DatabaseError>,
    ) -> Result<T, DatabaseError> {
        if let Some(mut writer) = self.driver.open_writer()? {
            return f(writer.as_mut());
        }
        let mut live = self.lock()?;
        let result = f(live.writer()?);
        self.observe_error(result.as_ref().err());
        self.refresh_state(live.as_mut());
        result
    }
}
