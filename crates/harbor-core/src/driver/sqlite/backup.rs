use super::*;
use rusqlite::backup::{Backup, StepResult};

fn copy(source: &Sqlite, destination: &mut Sqlite) -> Result<(), DatabaseError> {
    // One step keeps the snapshot consistent and respects busy_timeout
    // instead of retrying a locked database forever.
    let backup = Backup::new(source, destination)?;
    if !matches!(backup.step(-1)?, StepResult::Done) {
        return Err("SQLite database is busy. Finish other writes and try again.".into());
    }
    Ok(())
}

impl Live {
    pub(super) fn check_destination(&self, path: &Path) -> Result<(), DatabaseError> {
        let parent = path.parent().ok_or("Choose a file.")?;
        let dest = if path.exists() {
            path.canonicalize()?
        } else {
            (if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            })
            .canonicalize()?
            .join(path.file_name().ok_or("Choose a file.")?)
        };
        let mut files = self.conn.prepare("PRAGMA database_list")?;
        for file in files.query_map([], |row| row.get::<_, String>(2))? {
            let file = file?;
            if file.is_empty() {
                continue;
            }
            let db = Path::new(&file).canonicalize()?;
            if ["", "-wal", "-shm", "-journal"]
                .iter()
                .any(|suffix| dest.as_os_str() == format!("{}{suffix}", db.display()).as_str())
            {
                return Err("Choose a file separate from the open SQLite database.".into());
            }
            #[cfg(unix)]
            if path.exists() {
                use std::os::unix::fs::MetadataExt;
                let (a, b) = (db.metadata()?, dest.metadata()?);
                if (a.dev(), a.ino()) == (b.dev(), b.ino()) {
                    return Err("Choose a different SQLite file.".into());
                }
            }
        }
        Ok(())
    }

    pub(super) fn backup_file(
        &mut self,
        db: &str,
        path: &Path,
        restore: bool,
        options: &BackupOptions,
    ) -> Result<(), DatabaseError> {
        catalog::require_main(db.into())?;
        self.check_destination(path)?;
        if !self.conn.is_autocommit() {
            return Err(DatabaseError::Transaction(
                "Finish the SQLite transaction first.",
            ));
        }
        if !options.data || !options.structure || options.tables.is_some() {
            return Err("SQLite backups contain the whole database.".into());
        }
        if restore {
            if path.metadata()?.len() < 100 {
                return Err("Select a complete SQLite backup file.".into());
            }
            let mut source = Sqlite::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let snapshot = source.transaction()?;
            let check: String =
                snapshot.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
            if check != "ok" {
                return Err(format!("SQLite integrity check failed: {check}").into());
            }
            copy(&snapshot, &mut self.conn)?;
        } else if path.exists() {
            // Never rename over an existing database. Respect its SQLite
            // locks, rollback journal and WAL, even if another app has it open.
            let mut destination = Sqlite::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
            destination.query_row("SELECT count(*) FROM sqlite_schema", [], |_| Ok(()))?;
            copy(&self.conn, &mut destination)?;
        } else {
            let file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Choose a file.")?)?;
            {
                let mut destination =
                    Sqlite::open_with_flags(file.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
                copy(&self.conn, &mut destination)?;
            }
            file.as_file().sync_all()?;
            file.persist_noclobber(path).map_err(|e| e.error)?;
        }
        Ok(())
    }
}
