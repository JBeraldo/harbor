use crate::TableSpec;
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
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
pub(super) struct SavedSource {
    pub profile_id: String,
    pub profile_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_target: Option<String>,
    pub active: String,
    pub documents: Vec<Document>,
    pub tables: Vec<(String, TableSpec)>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(super) struct Session {
    // Unversioned single- and multi-connection snapshots deserialize as version 0.
    pub version: u32,
    // Keep the active source at the root for existing single-connection files.
    #[serde(flatten)]
    pub current: SavedSource,
    pub tab_order: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub other_sources: Vec<SavedSource>,
    pub recover: bool,
    pub recover_rows: bool,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub staged: std::collections::BTreeMap<String, crate::tables::RowDraft>,
    pub layout: Layout,
}

impl SavedSource {
    pub fn matches_connection(&self, connection: &crate::Connection) -> bool {
        // Snapshots without a target predate SQLite and PostgreSQL table tabs.
        self.profile_id == connection.profile_id
            && match &self.table_target {
                Some(target) => *target == connection.session.recovery_target(),
                None => connection.info.engine.is_mysql_family(),
            }
    }
}

impl Session {
    pub const VERSION: u32 = 1;

    // Select the destination before constructing any tabs. Even the initial
    // empty console can schedule a save, and quit can flush it immediately.
    pub fn open(path: PathBuf) -> (PathBuf, Option<Self>, String) {
        let error = match Self::load(&path) {
            Ok(state) => return (path, Some(state), "Ready".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return (path, None, "Ready".into()),
            Err(e) => e,
        };

        // Prefer newer work from a previous recovery run over the original.
        let mut damaged = path.clone();
        let mut recovery = path.with_extension("recovery.json");
        let mut number = 1;
        let restored = loop {
            match Self::load(&recovery) {
                Ok(state) => break Some(state),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    break Self::without_layout(&damaged);
                }
                Err(_) if recovery.try_exists().unwrap_or(false) => {
                    // A damaged recovery file also needs a stable successor on restart.
                    damaged = recovery;
                    number += 1;
                    recovery = path.with_extension(format!("recovery-{number}.json"));
                }
                Err(_) => {
                    // Cannot inspect this directory. Avoid targeting any existing snapshot.
                    recovery =
                        path.with_extension(format!("recovery-{}.json", uuid::Uuid::new_v4()));
                    break None;
                }
            }
        };
        let status = format!(
            "Could not fully restore {} ({error}). Original preserved. Saving to {}",
            path.display(),
            recovery.display()
        );
        (recovery, restored, status)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let state: Self = serde_json::from_slice(&fs::read(path)?)?;
        state.validate()
    }

    fn without_layout(path: &Path) -> Option<Self> {
        let mut value: serde_json::Value = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
        value.as_object_mut()?.remove("layout")?;
        serde_json::from_value::<Self>(value).ok()?.validate().ok()
    }

    fn validate(mut self) -> io::Result<Self> {
        if self.version > Self::VERSION {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Newer workspace format",
            ));
        }
        self.layout.width = self.layout.width.clamp(240., 480.);
        self.layout.height = self.layout.height.max(160.);
        if !self.recover_rows {
            self.staged.clear();
        }
        for source in std::iter::once(&mut self.current).chain(&mut self.other_sources) {
            source
                .tables
                .retain(|(_, t)| matches!(t.page_size, 50 | 100 | 250 | 500));
            if !self.recover {
                for doc in &mut source.documents {
                    doc.draft = None;
                    doc.path = None;
                }
            }
        }
        Ok(self)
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
    fn missing_and_legacy_workspaces_use_the_normal_save_path() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let (target, state, _) = Session::open(path.clone());
        assert_eq!(target, path);
        assert!(state.is_none());
        fs::write(&path, r#"{"profileId":"original"}"#).unwrap();
        let (target, state, _) = Session::open(path.clone());
        assert_eq!(target, path);
        assert_eq!(state.unwrap().current.profile_id, "original");
    }

    #[test]
    fn newer_workspace_and_damaged_recovery_survive_repeated_launches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        let future = r#"{"version":999,"profileId":"future","layout":{}}"#;
        fs::write(&path, future).unwrap();
        let (first, state, _) = Session::open(path.clone());
        assert_ne!(first, path);
        assert!(state.is_none());
        fs::write(&first, b"{").unwrap();
        let (next, state, _) = Session::open(path.clone());
        assert_ne!(next, first);
        assert_ne!(next, path);
        assert!(state.is_none());
        fs::write(
            &next,
            r#"{"recover":true,"documents":[{"draft":"SELECT 2"}]}"#,
        )
        .unwrap();
        let (target, state, _) = Session::open(path.clone());
        assert_eq!(next, target);
        assert_eq!(
            state.unwrap().current.documents[0].draft.as_deref(),
            Some("SELECT 2")
        );
        assert_eq!(fs::read_to_string(path).unwrap(), future);
        assert_eq!(fs::read(first).unwrap(), b"{");
    }

    #[test]
    fn layout_recovery_still_respects_draft_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.json");
        fs::write(&path, r#"{"layout":false,"recover":false,"documents":[{"draft":"private","path":"file.sql"}]}"#).unwrap();
        let (_, state, _) = Session::open(path);
        let state = state.unwrap();
        assert!(state.current.documents[0].draft.is_none());
        assert!(state.current.documents[0].path.is_none());
    }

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
                current: SavedSource {
                    documents: vec![doc.snapshot("select 2", recover)],
                    ..Default::default()
                },
                ..Default::default()
            };
            state.write(&path).unwrap();
            let restored = Session::load(&path).unwrap();
            assert_eq!(
                restored.current.documents[0].draft.as_deref(),
                recover.then_some("select 2")
            );
            assert_eq!(restored.current.documents[0].path.is_some(), recover);
            assert_eq!(restored.current.documents[0].saved, "select 1");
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
        assert_eq!(restored.current.tables.len(), 1);
        assert_eq!(restored.current.tables[0].1.filter, "id > 3");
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
        let mut snapshot = SavedSource {
            profile_id: first.profile_id.clone(),
            ..Default::default()
        };
        assert!(!snapshot.matches_connection(&first));
        snapshot.table_target = Some(first.session.recovery_target());
        assert!(snapshot.matches_connection(&connect("a.db")));
        assert!(!snapshot.matches_connection(&connect("b.db")));
    }
}
