use super::{DatabaseError, DatabaseSession, Decision};
use std::path::Path;

#[derive(Clone, Debug)]
pub struct BackupOptions {
    pub schema: Option<String>,
    /// None selects every table and view; Some selects exactly these objects.
    pub tables: Option<Vec<String>>,
    pub structure: bool,
    pub data: bool,
    pub routines: bool,
    pub events: bool,
    pub triggers: bool,
    pub drop_tables: bool,
    pub extended_insert: bool,
    pub single_transaction: bool,
}

impl Default for BackupOptions {
    fn default() -> Self {
        Self {
            schema: None,
            tables: None,
            structure: true,
            data: true,
            routines: true,
            events: true,
            triggers: true,
            drop_tables: true,
            extended_insert: true,
            single_transaction: true,
        }
    }
}

impl DatabaseSession {
    pub fn database_file(&self, db: &str, path: &Path, restore: bool) -> Result<(), DatabaseError> {
        let mut live = self.lock()?;
        if restore && self.policy().restore == Decision::Block {
            return Err(DatabaseError::Transaction(
                "Restore requires a writable connection without an open transaction.",
            ));
        }
        let result =
            self.driver
                .database_file(live.as_mut(), db, path, restore, &BackupOptions::default());
        // Even a failed restore can have applied some of the dump.
        if restore {
            self.catalog.invalidate();
            live.invalidate_metadata();
        }
        result
    }

    pub fn backup_database(
        &self,
        db: &str,
        path: &Path,
        options: &BackupOptions,
    ) -> Result<(), DatabaseError> {
        self.ensure_connected()?;
        if !options.structure && !options.data {
            return Err(DatabaseError::Validation(
                "Select structure, data, or both.".into(),
            ));
        }
        if options
            .tables
            .as_ref()
            .is_some_and(|tables| tables.is_empty())
        {
            return Err(DatabaseError::Validation(
                "Select at least one table or view.".into(),
            ));
        }
        self.driver
            .database_file(self.lock()?.as_mut(), db, path, false, options)
    }
}
