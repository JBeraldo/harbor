use std::fs;
use std::path::PathBuf;

const MAX_QUERIES: usize = 40;
const MAX_QUERY_BYTES: usize = 128 * 1024;
const MAX_HISTORY_FILE_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone)]
pub struct QueryHistoryStore {
    path: PathBuf,
    legacy_path: Option<PathBuf>,
}

impl QueryHistoryStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            legacy_path: None,
        }
    }

    pub fn with_legacy(path: PathBuf, legacy_path: PathBuf) -> Self {
        Self {
            path,
            legacy_path: Some(legacy_path),
        }
    }

    pub fn list(&self) -> Result<Vec<String>, String> {
        self.with_lock(|| self.read_or_migrate_unlocked())
    }

    pub fn record(&self, query: String) -> Result<Vec<String>, String> {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return Err("Query history entries cannot be empty".to_owned());
        }
        if query.len() > MAX_QUERY_BYTES {
            return Err("Query is too large to save in history".to_owned());
        }

        self.with_lock(|| {
            let mut history = self.read_or_migrate_unlocked()?;
            history.retain(|previous| previous != &query);
            history.insert(0, query);
            history.truncate(MAX_QUERIES);
            self.write_unlocked(&history)?;
            Ok(history)
        })
    }

    pub fn clear(&self) -> Result<(), String> {
        self.with_lock(|| self.write_unlocked(&[]))
    }

    fn read_or_migrate_unlocked(&self) -> Result<Vec<String>, String> {
        if !self.path.exists()
            && let Some(path) = &self.legacy_path
            && path.exists()
        {
            let previous = Self::new(path.clone()).list()?;
            self.write_unlocked(&previous)?;
            return Ok(previous);
        }
        self.read_unlocked()
    }

    fn with_lock<T>(&self, operation: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| "Query history path has no parent directory".to_owned())?;
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;

        let _lock = crate::storage::lock_exclusive(&self.path)?;
        operation()
    }

    fn read_unlocked(&self) -> Result<Vec<String>, String> {
        let metadata = match fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Vec::new());
            }
            Err(error) => {
                return Err(format!("Could not inspect saved query history: {error}"));
            }
        };
        if metadata.len() > MAX_HISTORY_FILE_BYTES {
            return Err("Saved query history file is too large".to_owned());
        }

        let contents = match fs::read(&self.path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Vec::new());
            }
            Err(error) => {
                return Err(format!("Could not read saved query history: {error}"));
            }
        };
        let history: Vec<String> = serde_json::from_slice(&contents)
            .map_err(|error| format!("Saved query history is invalid: {error}"))?;

        let mut unique = Vec::new();
        for query in history {
            let query = query.trim().to_owned();
            if query.is_empty() || unique.contains(&query) {
                continue;
            }
            if query.len() > MAX_QUERY_BYTES {
                return Err("Saved query history contains an oversized query".to_owned());
            }
            unique.push(query);
            if unique.len() == MAX_QUERIES {
                break;
            }
        }
        Ok(unique)
    }

    fn write_unlocked(&self, history: &[String]) -> Result<(), String> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| "Query history path has no parent directory".to_owned())?;
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;

        let contents = serde_json::to_vec_pretty(history)
            .map_err(|error| format!("Could not encode query history: {error}"))?;
        if contents.len() as u64 > MAX_HISTORY_FILE_BYTES {
            return Err("Query history is too large to save".to_owned());
        }

        crate::storage::write_atomic(parent, &self.path, &contents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[cfg(unix)]
    #[test]
    fn writing_history_restricts_file_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("history.json");
        fs::write(&path, b"[]").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        QueryHistoryStore::new(path.clone())
            .record("SELECT 1".into())
            .unwrap();
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
    }

    #[test]
    fn imports_old_history_once_without_overwriting_new_history() {
        let directory = std::env::temp_dir().join(format!("harbor-migration-{}", Uuid::new_v4()));
        fs::create_dir_all(&directory).unwrap();
        let old = directory.join("old.json");
        fs::write(&old, br#"["SELECT 1"]"#).unwrap();
        let store = QueryHistoryStore::with_legacy(directory.join("new.json"), old.clone());
        assert_eq!(store.list().unwrap(), vec!["SELECT 1"]);
        store.clear().unwrap();
        assert!(store.list().unwrap().is_empty());
        assert!(old.exists());
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn first_record_preserves_legacy_history() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("old.json");
        fs::write(&old, br#"["SELECT 1"]"#).unwrap();
        let store = QueryHistoryStore::with_legacy(directory.path().join("new.json"), old);

        assert_eq!(
            store.record("SELECT 2".to_owned()).unwrap(),
            vec!["SELECT 2", "SELECT 1"]
        );
        assert_eq!(store.list().unwrap(), vec!["SELECT 2", "SELECT 1"]);
    }

    #[test]
    fn first_record_does_not_replace_invalid_legacy_history() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("old.json");
        fs::write(&old, b"invalid").unwrap();
        let new = directory.path().join("new.json");
        let store = QueryHistoryStore::with_legacy(new.clone(), old.clone());

        assert!(store.record("SELECT 2".to_owned()).is_err());
        assert!(!new.exists());
        assert_eq!(fs::read(old).unwrap(), b"invalid");
    }

    fn temporary_store() -> (PathBuf, QueryHistoryStore) {
        let directory = std::env::temp_dir().join(format!("harbor-{}", Uuid::new_v4()));
        fs::create_dir_all(&directory).unwrap();
        let store = QueryHistoryStore::new(directory.join("query-history.json"));
        (directory, store)
    }

    #[test]
    fn history_is_deduplicated_newest_first_and_persistent() {
        let (directory, store) = temporary_store();

        store.record("SELECT 1".to_owned()).unwrap();
        store.record("SELECT 2".to_owned()).unwrap();
        assert_eq!(
            store.record("SELECT 1".to_owned()).unwrap(),
            vec!["SELECT 1", "SELECT 2"]
        );

        let reopened = QueryHistoryStore::new(store.path.clone());
        assert_eq!(reopened.list().unwrap(), vec!["SELECT 1", "SELECT 2"]);

        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn history_keeps_only_the_most_recent_forty_queries() {
        let (directory, store) = temporary_store();

        for number in 0..45 {
            store.record(format!("SELECT {number}")).unwrap();
        }

        let history = store.list().unwrap();
        assert_eq!(history.len(), MAX_QUERIES);
        assert_eq!(history.first().unwrap(), "SELECT 44");
        assert_eq!(history.last().unwrap(), "SELECT 5");

        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn clear_recovers_from_an_invalid_history_file() {
        let (directory, store) = temporary_store();
        fs::write(&store.path, b"not-json").unwrap();

        store.clear().unwrap();

        assert!(store.list().unwrap().is_empty());
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn oversized_query_does_not_change_saved_history() {
        let (directory, store) = temporary_store();
        store.record("SELECT 1".to_owned()).unwrap();

        let result = store.record("x".repeat(MAX_QUERY_BYTES + 1));

        assert!(result.is_err());
        assert_eq!(store.list().unwrap(), vec!["SELECT 1"]);
        let _ = fs::remove_dir_all(directory);
    }

    #[test]
    fn concurrent_records_do_not_overwrite_each_other() {
        let (directory, store) = temporary_store();
        let first = store.clone();
        let second = store.clone();

        std::thread::scope(|scope| {
            scope.spawn(move || first.record("SELECT 1".to_owned()).unwrap());
            scope.spawn(move || second.record("SELECT 2".to_owned()).unwrap());
        });

        let history = store.list().unwrap();
        assert_eq!(history.len(), 2);
        assert!(history.contains(&"SELECT 1".to_owned()));
        assert!(history.contains(&"SELECT 2".to_owned()));
        let _ = fs::remove_dir_all(directory);
    }
}
