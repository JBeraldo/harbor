use crate::TableSpec;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Layout {
    pub right: bool,
    pub width: f32,
    pub explorer: bool,
    pub output: bool,
    pub height: f32,
}

impl Default for Layout {
    fn default() -> Self {
        Self {
            right: false,
            width: 280.,
            explorer: true,
            output: false,
            height: 292.,
        }
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Document {
    pub id: String,
    pub name: String,
    pub saved: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub draft: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathBuf>,
}

impl Document {
    pub fn snapshot(&self, text: &str, recover: bool) -> Self {
        let mut doc = self.clone();
        doc.draft = (recover && text != self.saved).then(|| text.to_owned());
        if doc.draft.is_none() {
            doc.path = None;
        }
        doc
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Session {
    pub profile_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_target: Option<String>,
    pub active: String,
    pub documents: Vec<Document>,
    pub tab_order: Vec<String>,
    pub tables: Vec<(String, TableSpec)>,
    pub recover: bool,
    pub recover_rows: bool,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub staged: std::collections::BTreeMap<String, crate::tables::RowDraft>,
    pub layout: Layout,
}

impl Session {
    pub fn matches_connection(&self, connection: &crate::Connection) -> bool {
        // Older snapshots predate SQLite. A profile ID alone cannot distinguish
        // files that expose the same main.table names.
        self.profile_id == connection.profile_id
            && match &self.table_target {
                Some(target) => *target == connection.session.recovery_target(),
                None => connection.info.engine != harbor_core::connection::DatabaseEngine::Sqlite,
            }
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let data = fs::read(path).map_err(|e| e.to_string())?;
        let mut state: Self = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
        state.layout.width = state.layout.width.clamp(240., 480.);
        state.layout.height = state.layout.height.max(160.);
        state
            .tables
            .retain(|(_, t)| matches!(t.page_size, 50 | 100 | 250 | 500));
        if !state.recover_rows {
            state.staged.clear();
        }
        if !state.recover {
            for doc in &mut state.documents {
                doc.draft = None;
                doc.path = None;
            }
        }
        Ok(state)
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        let directory = path.parent().ok_or("Invalid workspace location")?;
        fs::create_dir_all(directory).map_err(|e| e.to_string())?;
        let data = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        harbor_core::storage::write_atomic(directory, path, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn snapshots_keep_dirty_sql_only_during_opt_in_recovery() {
        let doc = Document {
            id: "one".into(),
            name: "app.sql".into(),
            saved: "select 1".into(),
            path: Some("app.sql".into()),
            draft: None,
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        for recover in [true, false] {
            let state = Session {
                recover,
                documents: vec![doc.snapshot("select 2", recover)],
                ..Default::default()
            };
            state.write(&path).unwrap();
            let restored = Session::load(&path).unwrap();
            assert_eq!(
                restored.documents[0].draft.as_deref(),
                recover.then_some("select 2")
            );
            assert_eq!(restored.documents[0].path.is_some(), recover);
            assert_eq!(restored.documents[0].saved, "select 1");
        }
    }
    #[test]
    fn restored_layout_and_table_sizes_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        fs::write(&path,r#"{"layout":{"width":50,"height":2},"tables":[["a",{"pageSize":42}],["b",{"pageSize":250,"appliedFilter":"id > 3"}]]}"#).unwrap();
        let restored = Session::load(&path).unwrap();
        assert_eq!(restored.layout.width, 240.);
        assert_eq!(restored.layout.height, 160.);
        assert_eq!(restored.tables.len(), 1);
        assert_eq!(restored.tables[0].1.filter, "id > 3");
    }

    #[test]
    fn sqlite_table_tabs_are_scoped_to_the_original_file() {
        use harbor_core::{
            profiles::{ConnectionProfile, ProfileStore},
            session::DatabaseSession,
        };
        let dir = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(dir.path().join("profiles.json"));
        let connect = |file: &str| {
            let path = dir.path().join(file);
            let profile = ConnectionProfile::sqlite(
                "id".into(),
                "Test".into(),
                path.to_str().unwrap().into(),
            );
            store.save_profile(profile, None, false).unwrap();
            let (session, info) = DatabaseSession::connect(&store, "id", None).unwrap();
            crate::Connection {
                profile_id: "id".into(),
                database: info.selected_database.clone(),
                session: session.into(),
                info: info.into(),
            }
        };
        let first = connect("a.db");
        let mut snapshot = Session {
            profile_id: first.profile_id.clone(),
            ..Default::default()
        };
        assert!(!snapshot.matches_connection(&first));
        snapshot.table_target = Some(first.session.recovery_target());
        assert!(snapshot.matches_connection(&connect("a.db")));
        assert!(!snapshot.matches_connection(&connect("b.db")));
    }
}
