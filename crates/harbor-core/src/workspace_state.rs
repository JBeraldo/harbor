use crate::connection::{self, ConnectionInfo};
use crate::database;
use crate::profiles::ProfileStore;
use crate::query::history::QueryHistoryStore;
use crate::table::metadata::TableMetadataCache;
use crate::{query::control, transfer};
use mysql::Conn;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

pub struct SessionConnection {
    pub conn: Conn,
    pub table_metadata: TableMetadataCache,
}

pub struct DatabaseSession {
    pub connection: Mutex<SessionConnection>,
    pub options: mysql::Opts,
}

impl SessionConnection {
    pub fn execute(
        &mut self,
        job: control::Job,
        sql: &str,
    ) -> Result<database::QueryBatch, String> {
        job.attach(self.conn.connection_id())?;
        self.table_metadata.clear();
        let mut batch = database::run_query_batch(&mut self.conn, sql);
        if let Err(error) = job.finish() {
            batch.error = Some(error);
        }
        Ok(batch)
    }
}

impl DatabaseSession {
    pub fn connect(
        profiles: &ProfileStore,
        profile_id: &str,
        password: Option<String>,
    ) -> Result<(Self, ConnectionInfo), String> {
        let profile = profiles.profile(profile_id)?;
        let password = match password {
            Some(password) => password,
            None => profiles.get_password(&profile.id)?.ok_or_else(|| {
                "No password is saved for this connection. Enter it in Connection Manager."
                    .to_owned()
            })?,
        };
        let options = connection::connection_options(&profile, &password)?;
        let (connection, info) = connection::open_connection(&profile, options.clone())?;
        let session = Self {
            connection: Mutex::new(SessionConnection {
                conn: connection,
                table_metadata: TableMetadataCache::default(),
            }),
            options,
        };
        Ok((session, info))
    }

    pub fn lock_connection(&self) -> Result<MutexGuard<'_, SessionConnection>, String> {
        self.connection
            .lock()
            .map_err(|_| "Database connection lock is unavailable".to_owned())
    }
}

pub struct BackendState {
    pub profiles: ProfileStore,
    pub query_history: QueryHistoryStore,
    workspaces: Mutex<HashMap<String, Arc<WorkspaceState>>>,
}

#[derive(Default)]
pub struct WorkspaceState {
    pub active_session: Arc<Mutex<Option<Arc<DatabaseSession>>>>,
    pub transfers: Arc<transfer::Tasks>,
    pub queries: Arc<control::Queries>,
    pub query_exports: Arc<Mutex<HashMap<String, Vec<Option<tempfile::NamedTempFile>>>>>,
}

impl WorkspaceState {
    pub fn session(&self) -> Result<Arc<DatabaseSession>, String> {
        self.active_session
            .lock()
            .map_err(|_| "Database connection lock is unavailable".to_owned())?
            .clone()
            .ok_or_else(|| "Connect to a database server first".to_owned())
    }
}

impl BackendState {
    pub fn new(profiles: ProfileStore, query_history: QueryHistoryStore) -> Self {
        Self {
            profiles,
            query_history,
            workspaces: Mutex::new(HashMap::new()),
        }
    }

    pub fn remove_workspace(&self, label: &str) {
        if let Ok(mut workspaces) = self.workspaces.lock() {
            workspaces.remove(label);
        }
    }

    pub fn workspace(&self, label: &str) -> Result<Arc<WorkspaceState>, String> {
        let mut workspaces = self
            .workspaces
            .lock()
            .map_err(|_| "Workspace lock is unavailable")?;
        Ok(Arc::clone(workspaces.entry(label.to_owned()).or_default()))
    }
}

#[cfg(test)]
mod workspace_tests {
    use super::*;
    use crate::test_support::{Server, query, select};
    use mysql::prelude::Queryable;

    #[test]
    fn connection_workspaces_keep_sessions_and_tasks_independent() {
        let first_server = Server::start(|stream| {
            assert_eq!(query(stream), "SELECT identity");
            select(stream, 1, "1", false);
        });
        let second_server = Server::start(|stream| {
            assert_eq!(query(stream), "SELECT identity");
            select(stream, 1, "2", false);
        });
        let directory = tempfile::tempdir().unwrap();
        let state = BackendState {
            profiles: ProfileStore::new(directory.path().join("profiles.json")),
            query_history: QueryHistoryStore::new(directory.path().join("history.json")),
            workspaces: Mutex::default(),
        };
        let first = state.workspace("main").unwrap();
        let second = state.workspace("workspace-second").unwrap();
        for (workspace, server) in [(&first, &first_server), (&second, &second_server)] {
            let session = DatabaseSession {
                connection: Mutex::new(SessionConnection {
                    conn: server.connect(),
                    table_metadata: TableMetadataCache::default(),
                }),
                options: server.options.clone(),
            };
            *workspace.active_session.lock().unwrap() = Some(Arc::new(session));
        }
        assert!(!Arc::ptr_eq(&first.queries, &second.queries));
        assert!(!Arc::ptr_eq(&first.transfers, &second.transfers));
        let first_query = first
            .queries
            .begin("first".into(), first_server.options.clone())
            .unwrap();
        let second_query = second
            .queries
            .begin("second".into(), second_server.options.clone())
            .unwrap();
        first_query.finish().unwrap();
        second_query.finish().unwrap();
        let first_transfer = first
            .transfers
            .begin("first".into(), first_server.options.clone())
            .unwrap();
        let second_transfer = second
            .transfers
            .begin("second".into(), second_server.options.clone())
            .unwrap();
        drop((first_transfer, second_transfer));
        assert_eq!(
            first
                .session()
                .unwrap()
                .lock_connection()
                .unwrap()
                .conn
                .query_first::<u8, _>("SELECT identity")
                .unwrap(),
            Some(1)
        );
        assert_eq!(
            second
                .session()
                .unwrap()
                .lock_connection()
                .unwrap()
                .conn
                .query_first::<u8, _>("SELECT identity")
                .unwrap(),
            Some(2)
        );
        state.remove_workspace("main");
        assert!(state.workspace("main").unwrap().session().is_err());
        assert!(Arc::ptr_eq(
            &second,
            &state.workspace("workspace-second").unwrap()
        ));
        first.active_session.lock().unwrap().take();
        assert!(first.session().is_err());
        assert!(second.session().is_ok());
        second.active_session.lock().unwrap().take();
        first_server.finish();
        second_server.finish();
    }
}
