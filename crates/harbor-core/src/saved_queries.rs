use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedQuery {
    pub id: String,
    pub name: String,
    pub query: String,
    pub profile_id: String,
    pub connection_name: String,
    pub database: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Operation {
    List,
    Save { entry: SavedQuery },
    Delete { id: String },
}

pub fn update(
    path: &Path,
    legacy: Vec<SavedQuery>,
    operation: Operation,
) -> Result<Vec<SavedQuery>, String> {
    let parent = path.parent().ok_or("Saved queries path has no parent")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let _lock = crate::storage::lock_exclusive(path)?;
    let mut queries: Vec<SavedQuery> = match fs::read(path) {
        Ok(data) => {
            let queries =
                serde_json::from_slice(&data).map_err(|e| format!("Invalid saved queries: {e}"))?;
            if matches!(&operation, Operation::List) {
                return Ok(queries);
            }
            queries
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => legacy,
        Err(e) => return Err(e.to_string()),
    };
    match operation {
        Operation::List => {}
        Operation::Save { entry } => {
            queries.retain(|query| query.id != entry.id);
            queries.insert(0, entry);
        }
        Operation::Delete { id } => queries.retain(|query| query.id != id),
    }
    let data = serde_json::to_vec(&queries).map_err(|e| e.to_string())?;
    crate::storage::write_atomic(parent, path, &data)?;
    Ok(queries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn listing_existing_queries_does_not_replace_the_file() {
        use std::os::unix::fs::MetadataExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("queries.json");
        fs::write(&path, b"[]").unwrap();
        let inode = fs::metadata(&path).unwrap().ino();
        assert!(update(&path, vec![], Operation::List).unwrap().is_empty());
        assert_eq!(fs::metadata(&path).unwrap().ino(), inode);
    }

    #[test]
    fn listing_migrates_legacy_queries_once() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("queries.json");
        let legacy = SavedQuery {
            id: "old".into(),
            name: "Old".into(),
            query: "SELECT 1".into(),
            profile_id: "p".into(),
            connection_name: "c".into(),
            database: None,
        };
        assert_eq!(
            update(&path, vec![legacy], Operation::List).unwrap()[0].id,
            "old"
        );
        assert_eq!(update(&path, vec![], Operation::List).unwrap()[0].id, "old");
    }
    #[test]
    fn concurrent_saves_and_deletes_preserve_other_entries() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("queries.json");
        let workers: Vec<_> = (0..16)
            .map(|i| {
                let path = path.clone();
                std::thread::spawn(move || {
                    update(
                        &path,
                        vec![],
                        Operation::Save {
                            entry: SavedQuery {
                                id: i.to_string(),
                                name: i.to_string(),
                                query: "select 1".into(),
                                profile_id: "p".into(),
                                connection_name: "c".into(),
                                database: None,
                            },
                        },
                    )
                    .unwrap()
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        let queries = update(&path, vec![], Operation::Delete { id: "0".into() }).unwrap();
        assert_eq!(queries.len(), 15);
        assert!(!queries.iter().any(|query| query.id == "0"));
    }
}
