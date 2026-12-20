#[cfg(not(all(debug_assertions, target_os = "macos")))]
use keyring::{Entry, Error as KeyringError};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[cfg(not(all(debug_assertions, target_os = "macos")))]
const KEYRING_SERVICE: &str = "io.jberaldo.harbor";
#[cfg(not(all(debug_assertions, target_os = "macos")))]
const LEGACY_KEYRING_SERVICE: &str = "com.example.harbor";

/// The protocol selected before login. MySQL and MariaDB share a backend.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseBackend {
    #[default]
    MySql,
    Postgres,
    Sqlite,
}

impl DatabaseBackend {
    pub fn uses_password(self) -> bool {
        self != Self::Sqlite
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum TlsMode {
    #[default]
    Required,
    DisabledLocal,
}

pub fn default_connect_timeout() -> u64 {
    8
}

pub fn default_query_timeout() -> u64 {
    30
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub backend: DatabaseBackend,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sqlite_path: String,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub database: String,
    #[serde(default)]
    pub tls_mode: TlsMode,
    #[serde(default)]
    pub tls_ca_path: String,
    #[serde(default = "default_query_timeout")]
    pub query_timeout_seconds: u64,
    #[serde(default = "default_connect_timeout")]
    pub connect_timeout_seconds: u64,
    #[serde(default)]
    pub write_timeout_seconds: Option<u64>,
    #[serde(default)]
    pub socket_path: String,
    #[serde(default)]
    pub tls_client_cert_path: String,
    #[serde(default)]
    pub tls_client_key_path: String,
    #[serde(default)]
    pub production: bool,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub compression: bool,
    #[serde(default)]
    pub tcp_keepalive_seconds: Option<u32>,
    #[serde(default)]
    pub init_sql: String,
    #[serde(default = "default_password_valid", rename = "credentialValid")]
    pub password_valid: bool,
}

fn default_password_valid() -> bool {
    true
}

impl ConnectionProfile {
    pub fn sqlite(id: String, name: String, sqlite_path: String) -> Self {
        Self {
            id,
            name,
            backend: DatabaseBackend::Sqlite,
            sqlite_path,
            host: String::new(),
            port: 0,
            username: String::new(),
            database: String::new(),
            tls_mode: TlsMode::default(),
            tls_ca_path: String::new(),
            query_timeout_seconds: default_query_timeout(),
            connect_timeout_seconds: default_connect_timeout(),
            write_timeout_seconds: None,
            socket_path: String::new(),
            tls_client_cert_path: String::new(),
            tls_client_key_path: String::new(),
            production: false,
            read_only: false,
            compression: false,
            tcp_keepalive_seconds: None,
            init_sql: String::new(),
            password_valid: false,
        }
    }

    pub fn same_endpoint(&self, other: &Self) -> bool {
        if self.backend == DatabaseBackend::Sqlite {
            return self.backend == other.backend && self.sqlite_path == other.sqlite_path;
        }
        self.backend == other.backend
            && self.host == other.host
            && self.port == other.port
            && self.username == other.username
            && self.socket_path == other.socket_path
    }

    pub fn validate_connection_settings(&self) -> Result<(), String> {
        if self.backend == DatabaseBackend::Postgres {
            if self.compression || self.write_timeout_seconds.is_some() {
                return Err(
                    "PostgreSQL does not support protocol compression or a separate write timeout."
                        .into(),
                );
            }
            if self.host.starts_with('/')
                || (!self.socket_path.is_empty() && !self.socket_path.starts_with('/'))
            {
                return Err(
                    "Use an absolute directory in the Unix socket field and a host name in Host."
                        .into(),
                );
            }
        }
        if (self.read_only || self.production) && !self.init_sql.trim().is_empty() {
            return Err("Remove startup SQL before enabling read-only or production mode.".into());
        }
        if !(1..=3600).contains(&self.query_timeout_seconds) {
            return Err("Query timeout must be between 1 and 3600 seconds".into());
        }
        if self.backend == DatabaseBackend::Sqlite {
            if self.sqlite_path != ":memory:"
                && (!std::path::Path::new(&self.sqlite_path).is_absolute()
                    || self.sqlite_path.contains('\0'))
            {
                return Err("Enter an absolute SQLite file path or :memory:".into());
            }
            return Ok(());
        }
        if self.host.trim().is_empty() || self.username.trim().is_empty() {
            return Err("Host and username are required".into());
        }
        if self.port == 0 {
            return Err("Port must be from 1 to 65535".into());
        }
        if !(1..=3600).contains(&self.connect_timeout_seconds) {
            return Err("Connection timeout must be between 1 and 3600 seconds".into());
        }
        if self
            .write_timeout_seconds
            .is_some_and(|timeout| !(1..=3600).contains(&timeout))
        {
            return Err("Write timeout must be between 1 and 3600 seconds".into());
        }
        if self
            .tcp_keepalive_seconds
            .is_some_and(|seconds| !(1..=3600).contains(&seconds))
        {
            return Err("TCP keepalive must be between 1 and 3600 seconds".into());
        }
        if self.tls_client_cert_path.is_empty() != self.tls_client_key_path.is_empty() {
            return Err("Client certificate and private key must both be provided".into());
        }
        if (!self.tls_client_cert_path.is_empty() || !self.tls_client_key_path.is_empty())
            && (self.tls_mode != TlsMode::Required || !self.socket_path.is_empty())
        {
            return Err("Client certificates require verified TLS over TCP".into());
        }
        #[cfg(not(unix))]
        if !self.socket_path.is_empty() {
            return Err("Unix sockets are not supported on this platform".into());
        }
        let loopback = self.host.eq_ignore_ascii_case("localhost")
            || self
                .host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        if !self.socket_path.is_empty() && !loopback {
            return Err("Unix sockets require a localhost or loopback host".into());
        }
        if self.tls_mode == TlsMode::DisabledLocal && !loopback {
            return Err(
                "Unencrypted connections are only allowed to localhost or a loopback IP".into(),
            );
        }
        if self.tls_mode == TlsMode::DisabledLocal && !self.tls_ca_path.is_empty() {
            return Err("A CA certificate requires verified TLS".into());
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct ProfileStore {
    path: PathBuf,
    legacy_path: Option<PathBuf>,
}

impl ProfileStore {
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

    pub fn list(&self) -> Result<Vec<ConnectionProfile>, String> {
        self.with_lock(|| self.read_or_migrate_unlocked())
    }

    pub fn profile(&self, id: &str) -> Result<ConnectionProfile, String> {
        self.list()?
            .into_iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| "Connection profile not found".to_owned())
    }

    pub fn save_profile(
        &self,
        mut profile: ConnectionProfile,
        password: Option<String>,
        save_password: bool,
    ) -> Result<Vec<ConnectionProfile>, String> {
        profile.name = profile.name.trim().to_owned();
        profile.host = profile.host.trim().to_owned();
        profile.username = profile.username.trim().to_owned();
        profile.database = profile.database.trim().to_owned();
        profile.tls_ca_path = profile.tls_ca_path.trim().to_owned();
        profile.socket_path = profile.socket_path.trim().to_owned();
        profile.tls_client_cert_path = profile.tls_client_cert_path.trim().to_owned();
        profile.tls_client_key_path = profile.tls_client_key_path.trim().to_owned();
        profile.init_sql = profile.init_sql.trim().to_owned();
        profile.validate_connection_settings()?;

        if profile.id.trim().is_empty() {
            return Err("Connection profile ID is missing".to_owned());
        }
        if profile.name.is_empty() {
            return Err("Connection name is required".to_owned());
        }

        let profile_id = profile.id.clone();
        let password_to_save = if save_password && profile.backend.uses_password() {
            password.filter(|password| !password.is_empty())
        } else {
            None
        };

        self.with_lock(|| {
            let mut profiles = self.read_or_migrate_unlocked()?;
            if profiles.iter().any(|existing| {
                existing.id != profile.id && existing.name.eq_ignore_ascii_case(&profile.name)
            }) {
                return Err("A connection with this name already exists".to_owned());
            }

            if let Some(existing) = profiles.iter().find(|existing| existing.id == profile.id) {
                profile.password_valid = password_to_save.is_some()
                    || (profile.backend.uses_password()
                        && existing.same_endpoint(&profile)
                        && existing.password_valid);
            } else {
                profile.password_valid = password_to_save.is_some();
            }

            let previous_password = match password_to_save.as_ref() {
                Some(_) => self.read_password(&profile_id)?,
                None => None,
            };
            if let Some(password) = password_to_save.as_deref() {
                self.write_password(&profile_id, password)?;
            }

            if let Some(existing) = profiles
                .iter_mut()
                .find(|existing| existing.id == profile_id)
            {
                *existing = profile;
            } else {
                profiles.push(profile);
            }
            profiles.sort_by(|left, right| {
                left.name
                    .to_ascii_lowercase()
                    .cmp(&right.name.to_ascii_lowercase())
            });

            if let Err(write_error) = self.write_unlocked(&profiles) {
                if password_to_save.is_some()
                    && let Err(rollback_error) =
                        self.restore_password(&profile_id, previous_password.as_deref())
                {
                    return Err(format!(
                        "{write_error}; keyring rollback also failed: {rollback_error}"
                    ));
                }
                return Err(write_error);
            }

            Ok(profiles)
        })
    }

    pub fn delete_profile(&self, id: &str) -> Result<Vec<ConnectionProfile>, String> {
        self.with_lock(|| {
            let profiles = self.read_or_migrate_unlocked()?;
            let profile = profiles.iter().find(|profile| profile.id == id)
                .ok_or("Connection profile not found")?;
            let previous_password = if profile.backend.uses_password() {
                self.read_password(id)?
            } else {
                None
            };
            let updated = profiles
                .iter()
                .filter(|profile| profile.id != id)
                .cloned()
                .collect::<Vec<_>>();
            self.write_unlocked(&updated)?;

            if profile.backend.uses_password() && let Err(delete_error) = self.delete_password(id) {
                if let Err(rollback_error) = self.write_unlocked(&profiles) {
                    return Err(format!(
                        "{delete_error}; restoring the connection profile also failed: {rollback_error}"
                    ));
                }
                if let Some(password) = previous_password.as_deref()
                    && let Err(rollback_error) = self.write_password(id, password)
                {
                    return Err(format!("{delete_error}; restoring the saved password also failed: {rollback_error}"));
                }
                return Err(delete_error);
            }

            Ok(updated)
        })
    }

    pub fn get_password(&self, id: &str) -> Result<Option<String>, String> {
        self.with_lock(|| {
            let profile = self
                .read_or_migrate_unlocked()?
                .into_iter()
                .find(|profile| profile.id == id)
                .ok_or_else(|| "Connection profile not found".to_owned())?;
            if profile.backend.uses_password() && profile.password_valid {
                self.read_password(id)
            } else {
                Ok(None)
            }
        })
    }

    pub fn has_password(&self, id: &str) -> Result<bool, String> {
        self.get_password(id).map(|password| password.is_some())
    }

    pub fn forget_password(&self, id: &str) -> Result<(), String> {
        self.with_lock(|| self.delete_password(id))
    }

    fn with_lock<T>(&self, operation: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| "Connection profile path has no parent directory".to_owned())?;
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;

        let _lock = crate::storage::lock_exclusive(&self.path)?;
        operation()
    }

    fn read_or_migrate_unlocked(&self) -> Result<Vec<ConnectionProfile>, String> {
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

    fn read_unlocked(&self) -> Result<Vec<ConnectionProfile>, String> {
        let contents = match fs::read(&self.path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(format!("Could not read saved connections: {error}")),
        };

        serde_json::from_slice(&contents)
            .map_err(|error| format!("Saved connections file is invalid: {error}"))
    }

    fn write_unlocked(&self, profiles: &[ConnectionProfile]) -> Result<(), String> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| "Connection profile path has no parent directory".to_owned())?;
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;

        let contents = serde_json::to_vec_pretty(profiles)
            .map_err(|error| format!("Could not encode saved connections: {error}"))?;
        crate::storage::write_atomic(parent, &self.path, &contents)
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    fn dev_password_path(&self) -> PathBuf {
        self.path.with_file_name("development-passwords.json")
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    fn dev_passwords(&self) -> Result<std::collections::BTreeMap<String, String>, String> {
        match fs::read(self.dev_password_path()) {
            Ok(contents) => serde_json::from_slice(&contents)
                .map_err(|error| format!("Development password file is invalid: {error}")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Default::default()),
            Err(error) => Err(format!("Could not read development passwords: {error}")),
        }
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    fn write_dev_passwords(
        &self,
        passwords: &std::collections::BTreeMap<String, String>,
    ) -> Result<(), String> {
        let path = self.dev_password_path();
        let parent = path
            .parent()
            .ok_or_else(|| "Development password path has no parent directory".to_owned())?;
        let contents = serde_json::to_vec(passwords).map_err(|error| error.to_string())?;
        crate::storage::write_atomic(parent, &path, &contents)
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    fn read_password(&self, id: &str) -> Result<Option<String>, String> {
        Ok(self.dev_passwords()?.remove(id))
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    fn write_password(&self, id: &str, password: &str) -> Result<(), String> {
        let mut passwords = self.dev_passwords()?;
        passwords.insert(id.to_owned(), password.to_owned());
        self.write_dev_passwords(&passwords)
    }

    #[cfg(all(debug_assertions, target_os = "macos"))]
    fn delete_password(&self, id: &str) -> Result<(), String> {
        let mut passwords = self.dev_passwords()?;
        if passwords.remove(id).is_some() {
            self.write_dev_passwords(&passwords)?;
        }
        Ok(())
    }

    #[cfg(not(all(debug_assertions, target_os = "macos")))]
    fn read_password(&self, id: &str) -> Result<Option<String>, String> {
        let entry = Entry::new(KEYRING_SERVICE, id).map_err(|error| error.to_string())?;
        match entry.get_password() {
            Ok(password) => Ok(Some(password)),
            Err(KeyringError::NoEntry) => {
                let legacy =
                    Entry::new(LEGACY_KEYRING_SERVICE, id).map_err(|error| error.to_string())?;
                match legacy.get_password() {
                    Ok(password) => Ok(Some(password)),
                    Err(KeyringError::NoEntry) => Ok(None),
                    Err(error) => Err(format!(
                        "Could not read the previous system keyring: {error}"
                    )),
                }
            }
            Err(error) => Err(format!("Could not read the system keyring: {error}")),
        }
    }

    #[cfg(not(all(debug_assertions, target_os = "macos")))]
    fn write_password(&self, id: &str, password: &str) -> Result<(), String> {
        Entry::new(KEYRING_SERVICE, id)
            .and_then(|entry| entry.set_password(password))
            .map_err(|error| {
                format!("Could not save the password to the system keyring: {error}")
            })?;
        Self::delete_legacy_password(id)
    }

    #[cfg(not(all(debug_assertions, target_os = "macos")))]
    fn delete_password(&self, id: &str) -> Result<(), String> {
        let entry = Entry::new(KEYRING_SERVICE, id).map_err(|error| error.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Self::delete_legacy_password(id),
            Err(error) => Err(format!(
                "Could not remove the password from the system keyring: {error}"
            )),
        }
    }

    #[cfg(not(all(debug_assertions, target_os = "macos")))]
    fn delete_legacy_password(id: &str) -> Result<(), String> {
        let entry = Entry::new(LEGACY_KEYRING_SERVICE, id).map_err(|error| error.to_string())?;
        match entry.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(error) => Err(format!(
                "Could not remove the previous keyring password: {error}"
            )),
        }
    }

    fn restore_password(&self, id: &str, password: Option<&str>) -> Result<(), String> {
        match password {
            Some(password) => self.write_password(id, password),
            None => self.delete_password(id),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[cfg(all(debug_assertions, target_os = "macos"))]
    #[test]
    fn development_passwords_are_isolated_private_and_removable() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(directory.path().join("connections.json"));
        let profile: ConnectionProfile = serde_json::from_str(
            r#"{"id":"p","name":"Local","host":"localhost","port":3306,"username":"root"}"#,
        )
        .unwrap();
        store
            .save_profile(profile, Some("test-secret".into()), true)
            .unwrap();
        assert_eq!(
            store.get_password("p").unwrap().as_deref(),
            Some("test-secret")
        );
        let path = store.dev_password_path();
        assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o077, 0);
        assert!(
            !fs::read_to_string(&store.path)
                .unwrap()
                .contains("test-secret")
        );
        store.forget_password("p").unwrap();
        assert_eq!(store.get_password("p").unwrap(), None);
    }

    #[test]
    fn concurrent_profile_saves_preserve_each_entry() {
        let directory = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(directory.path().join("connections.json"));
        std::thread::scope(|scope| {
            for index in 0..12 {
                let store = store.clone();
                scope.spawn(move || {
                    let mut profile: ConnectionProfile = serde_json::from_str(
                        r#"{"id":"p","name":"Local","host":"localhost","port":3306,"username":"root"}"#,
                    ).unwrap();
                    profile.id = format!("profile-{index}");
                    profile.name = format!("Connection {index}");
                    store.save_profile(profile, None, false).unwrap();
                });
            }
        });
        let profiles = store.list().unwrap();
        assert_eq!(profiles.len(), 12);
        for index in 0..12 {
            assert!(
                profiles
                    .iter()
                    .any(|profile| profile.id == format!("profile-{index}"))
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn writing_profiles_restricts_file_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("connections.json");
        fs::write(&path, b"[]").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        ProfileStore::new(path.clone()).write_unlocked(&[]).unwrap();
        assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
    }

    #[test]
    fn first_save_preserves_legacy_profiles_and_credentials() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("old.json");
        let legacy =
            r#"[{"id":"old","name":"Old","host":"localhost","port":3306,"username":"root"}]"#;
        fs::write(&old, legacy).unwrap();
        let store = ProfileStore::with_legacy(directory.path().join("new.json"), old);
        let profile: ConnectionProfile = serde_json::from_str(
            r#"{"id":"new","name":"New","host":"localhost","port":3306,"username":"root"}"#,
        )
        .unwrap();

        let saved = store.save_profile(profile, None, false).unwrap();
        assert_eq!(saved.len(), 2);
        assert!(
            saved
                .iter()
                .any(|profile| profile.id == "old" && profile.password_valid)
        );
        assert_eq!(store.list().unwrap(), saved);
    }

    #[test]
    fn first_save_rejects_invalid_legacy_profiles_without_overwriting_them() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("old.json");
        fs::write(&old, b"invalid").unwrap();
        let new = directory.path().join("new.json");
        let store = ProfileStore::with_legacy(new.clone(), old.clone());
        let profile: ConnectionProfile = serde_json::from_str(
            r#"{"id":"new","name":"New","host":"localhost","port":3306,"username":"root"}"#,
        )
        .unwrap();

        assert!(store.save_profile(profile, None, false).is_err());
        assert!(!new.exists());
        assert_eq!(fs::read(old).unwrap(), b"invalid");
    }

    #[test]
    fn first_save_checks_legacy_names_and_preserves_existing_credential_state() {
        let directory = tempfile::tempdir().unwrap();
        let old = directory.path().join("old.json");
        fs::write(
            &old,
            br#"[{"id":"old","name":"Local","host":"localhost","port":3306,"username":"root"}]"#,
        )
        .unwrap();
        let store = ProfileStore::with_legacy(directory.path().join("new.json"), old);
        let mut profile: ConnectionProfile = serde_json::from_str(
            r#"{"id":"new","name":"local","host":"localhost","port":3306,"username":"root"}"#,
        )
        .unwrap();

        assert!(store.save_profile(profile.clone(), None, false).is_err());
        profile.id = "old".into();
        let updated = store.save_profile(profile, None, false).unwrap();
        assert_eq!(updated.len(), 1);
        assert!(updated[0].password_valid);
    }

    #[test]
    fn connection_profiles_never_serialize_passwords() {
        let profile = ConnectionProfile {
            backend: DatabaseBackend::MySql,
            sqlite_path: String::new(),
            id: "profile-id".to_owned(),
            name: "Local".to_owned(),
            host: "127.0.0.1".to_owned(),
            port: 3306,
            username: "root".to_owned(),
            database: String::new(),
            tls_mode: TlsMode::Required,
            tls_ca_path: String::new(),
            query_timeout_seconds: default_query_timeout(),
            connect_timeout_seconds: default_connect_timeout(),
            write_timeout_seconds: None,
            socket_path: String::new(),
            tls_client_cert_path: String::new(),
            tls_client_key_path: String::new(),
            production: false,
            read_only: false,
            compression: false,
            tcp_keepalive_seconds: None,
            init_sql: String::new(),
            password_valid: true,
        };
        let encoded = serde_json::to_string(&profile).unwrap();
        assert!(!encoded.contains("password"));
        assert!(encoded.contains("127.0.0.1"));
    }

    #[test]
    fn profile_file_writer_uses_a_temporary_file() {
        let directory = std::env::temp_dir().join(format!("harbor-{}", Uuid::new_v4()));
        fs::create_dir_all(&directory).unwrap();
        let store = ProfileStore::new(directory.join("connections.json"));
        let profile = ConnectionProfile {
            backend: DatabaseBackend::MySql,
            sqlite_path: String::new(),
            id: "test-id".to_owned(),
            name: "Local".to_owned(),
            host: "localhost".to_owned(),
            port: 3306,
            username: "root".to_owned(),
            database: String::new(),
            tls_mode: TlsMode::Required,
            tls_ca_path: String::new(),
            query_timeout_seconds: default_query_timeout(),
            connect_timeout_seconds: default_connect_timeout(),
            write_timeout_seconds: None,
            socket_path: String::new(),
            tls_client_cert_path: String::new(),
            tls_client_key_path: String::new(),
            production: false,
            read_only: false,
            compression: false,
            tcp_keepalive_seconds: None,
            init_sql: String::new(),
            password_valid: true,
        };

        let written = store.write_unlocked(std::slice::from_ref(&profile));
        let loaded = store.read_unlocked();

        assert!(written.is_ok());
        assert_eq!(loaded.unwrap(), vec![profile]);

        let _ = fs::remove_file(&store.path);
        let _ = fs::remove_file(store.path.with_extension("lock"));
        let _ = fs::remove_dir(directory);
    }

    #[test]
    fn saves_and_updates_profiles_without_touching_the_keyring() {
        let directory = std::env::temp_dir().join(format!("harbor-{}", Uuid::new_v4()));
        fs::create_dir_all(&directory).unwrap();
        let store = ProfileStore::new(directory.join("connections.json"));
        let profile = ConnectionProfile {
            backend: DatabaseBackend::MySql,
            sqlite_path: String::new(),
            id: "profile-id".to_owned(),
            name: "Local".to_owned(),
            host: "127.0.0.1".to_owned(),
            port: 3306,
            username: "root".to_owned(),
            database: String::new(),
            tls_mode: TlsMode::Required,
            tls_ca_path: String::new(),
            query_timeout_seconds: default_query_timeout(),
            connect_timeout_seconds: default_connect_timeout(),
            write_timeout_seconds: None,
            socket_path: String::new(),
            tls_client_cert_path: String::new(),
            tls_client_key_path: String::new(),
            production: false,
            read_only: false,
            compression: false,
            tcp_keepalive_seconds: None,
            init_sql: String::new(),
            password_valid: false,
        };

        assert_eq!(
            store.save_profile(profile.clone(), None, false).unwrap(),
            vec![profile.clone()]
        );
        assert_eq!(store.list().unwrap(), vec![profile.clone()]);

        let mut renamed = profile.clone();
        renamed.name = "Development".to_owned();
        assert_eq!(
            store.save_profile(renamed.clone(), None, false).unwrap(),
            vec![renamed.clone()]
        );
        assert_eq!(store.list().unwrap(), vec![renamed]);

        let _ = fs::remove_file(&store.path);
        let _ = fs::remove_file(store.path.with_extension("lock"));
        let _ = fs::remove_dir(directory);
    }

    #[test]
    fn changing_only_the_backend_invalidates_legacy_credentials() {
        let directory = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(directory.path().join("connections.json"));
        fs::write(
            &store.path,
            r#"[{"id":"p","name":"Local","host":"localhost","port":5432,"username":"user"}]"#,
        )
        .unwrap();
        let mut profile = store.profile("p").unwrap();
        assert_eq!(profile.backend, DatabaseBackend::MySql);
        assert!(profile.password_valid);
        profile.backend = DatabaseBackend::Postgres;
        store.save_profile(profile, None, false).unwrap();
        let saved = store.profile("p").unwrap();
        assert_eq!(saved.backend, DatabaseBackend::Postgres);
        assert!(!saved.password_valid);
    }

    #[test]
    fn changing_endpoint_invalidates_saved_password_without_keyring_access() {
        let directory = tempfile::tempdir().unwrap();
        let store = ProfileStore::new(directory.path().join("connections.json"));
        let mut profile: ConnectionProfile = serde_json::from_str(
            r#"{"id":"p","name":"Local","host":"127.0.0.1","port":3306,"username":"root"}"#,
        )
        .unwrap();
        store.write_unlocked(&[profile.clone()]).unwrap();
        profile.host = "localhost".into();
        let saved = store.save_profile(profile, None, false).unwrap();
        assert!(!saved[0].password_valid);
        assert_eq!(store.get_password("p").unwrap(), None);
        let mut renamed = saved[0].clone();
        renamed.name = "Renamed".into();
        assert!(!store.save_profile(renamed, None, false).unwrap()[0].password_valid);
    }
}
