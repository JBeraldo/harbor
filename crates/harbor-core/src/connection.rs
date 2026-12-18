use crate::profiles::ConnectionProfile;
use mysql::prelude::Queryable;
use mysql::{Conn, OptsBuilder};
use serde::Serialize;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DatabaseEngine {
    MySql,
    MariaDb,
    Postgres,
    Sqlite,
}

impl DatabaseEngine {
    pub fn is_mysql_family(self) -> bool {
        matches!(self, Self::MySql | Self::MariaDb)
    }

    pub fn quote_identifier(self, name: &str) -> String {
        if self.is_mysql_family() {
            crate::sql::quote_identifier(name)
        } else {
            crate::sql::quote_standard_identifier(name)
        }
    }

    pub fn qualified_name(self, qualifier: &str, name: &str) -> String {
        format!(
            "{}.{}",
            self.quote_identifier(qualifier),
            self.quote_identifier(name)
        )
    }

    pub fn drop_check_keyword(self) -> &'static str {
        match self {
            Self::MariaDb | Self::Postgres | Self::Sqlite => "CONSTRAINT",
            Self::MySql => "CHECK",
        }
    }

    pub fn uses_ignored_indexes(self) -> bool {
        matches!(self, Self::MariaDb)
    }

    pub(crate) fn client_tool(self, restore: bool) -> &'static str {
        match (self, restore) {
            (Self::MariaDb, true) => "mariadb",
            (Self::MariaDb, false) => "mariadb-dump",
            (Self::MySql, true) => "mysql",
            (Self::MySql, false) => "mysqldump",
            (Self::Postgres, true) => "psql",
            (Self::Postgres, false) => "pg_dump",
            (Self::Sqlite, _) => "sqlite3",
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionInfo {
    pub profile_name: String,
    pub host: String,
    pub port: u16,
    pub engine: DatabaseEngine,
    pub databases: Vec<String>,
    pub selected_database: Option<String>,
}

pub(crate) fn connection_options(
    profile: &ConnectionProfile,
    password: &str,
) -> Result<mysql::Opts, String> {
    profile.validate_connection_settings()?;
    let tls = (profile.tls_mode == crate::profiles::TlsMode::Required
        && profile.socket_path.is_empty())
    .then(|| {
        let identity = (!profile.tls_client_cert_path.is_empty()).then(|| {
            mysql::ClientIdentity::new(
                std::path::PathBuf::from(&profile.tls_client_cert_path),
                std::path::PathBuf::from(&profile.tls_client_key_path),
            )
        });
        mysql::SslOpts::default()
            .with_root_cert_path(
                (!profile.tls_ca_path.is_empty())
                    .then(|| std::path::PathBuf::from(&profile.tls_ca_path)),
            )
            .with_client_identity(identity)
    });
    let options = OptsBuilder::default()
        .ip_or_hostname(Some(profile.host.as_str()))
        .tcp_port(profile.port)
        .user(Some(profile.username.as_str()))
        .pass(Some(password.to_owned()))
        .db_name((!profile.database.is_empty()).then_some(profile.database.as_str()))
        .prefer_socket(false)
        .socket((!profile.socket_path.is_empty()).then_some(profile.socket_path.as_str()))
        .compress(profile.compression.then(mysql::Compression::default))
        .tcp_keepalive_time_ms(profile.tcp_keepalive_seconds.map(|seconds| seconds * 1000))
        .init(
            if profile.read_only {
                Some("SET SESSION TRANSACTION READ ONLY".to_owned())
            } else {
                (!profile.init_sql.trim().is_empty()).then(|| profile.init_sql.clone())
            }
            .into_iter()
            .collect::<Vec<_>>(),
        )
        .ssl_opts(tls)
        .tcp_connect_timeout(Some(Duration::from_secs(profile.connect_timeout_seconds)))
        .read_timeout(Some(Duration::from_secs(profile.query_timeout_seconds)))
        .write_timeout(Some(Duration::from_secs(
            profile
                .write_timeout_seconds
                .unwrap_or(profile.query_timeout_seconds.min(10)),
        )));
    Ok(options.into())
}

pub(crate) fn open_connection(
    profile: &ConnectionProfile,
    options: mysql::Opts,
) -> Result<(Conn, ConnectionInfo), crate::error::DatabaseError> {
    let mut connection = Conn::new(options).map_err(crate::error::DatabaseError::Connection)?;
    let version: String = connection
        .query_first("SELECT VERSION()")?
        .ok_or("The server did not return its version")?;
    let engine = if version.contains("MariaDB") {
        DatabaseEngine::MariaDb
    } else {
        DatabaseEngine::MySql
    };
    let databases: Vec<String> = connection.query("SHOW DATABASES")?;
    let selected_database = connection
        .query_first::<Option<String>, _>("SELECT DATABASE()")?
        .ok_or("The server did not return the current database")?;

    Ok((
        connection,
        ConnectionInfo {
            profile_name: profile.name.clone(),
            host: profile.host.clone(),
            port: profile.port,
            engine,
            databases,
            selected_database,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL or MariaDB database"]
    fn connects_and_identifies_server_with_profile_settings() {
        let options = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let ca_path = std::env::var("MYSQL_TEST_CA").ok();
        let host = options.get_ip_or_hostname().into_owned();
        let loopback = host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback());
        let mut profile = ConnectionProfile {
            backend: crate::profiles::DatabaseBackend::MySql,
            sqlite_path: String::new(),
            id: "integration".into(),
            name: "Integration".into(),
            host,
            port: options.get_tcp_port(),
            username: options.get_user().unwrap_or_default().into(),
            database: options.get_db_name().unwrap_or_default().into(),
            tls_mode: if ca_path.is_some() || !loopback {
                crate::profiles::TlsMode::Required
            } else {
                crate::profiles::TlsMode::DisabledLocal
            },
            tls_ca_path: ca_path.clone().unwrap_or_default(),
            query_timeout_seconds: 30,
            connect_timeout_seconds: 8,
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
        let password = options.get_pass().unwrap_or_default();
        let options = connection_options(&profile, password).unwrap();
        let (mut connection, info) = open_connection(&profile, options).unwrap();
        let version: String = connection.query_first("SELECT VERSION()").unwrap().unwrap();
        let expected = if version.contains("MariaDB") {
            DatabaseEngine::MariaDb
        } else {
            DatabaseEngine::MySql
        };
        assert_eq!(info.engine, expected);
        assert!(info.databases.contains(&profile.database));
        assert_eq!(
            info.selected_database.as_deref(),
            Some(profile.database.as_str())
        );
        if ca_path.is_some() {
            let cipher: Option<(String, String)> = connection
                .query_first("SHOW SESSION STATUS LIKE 'Ssl_cipher'")
                .unwrap();
            assert!(!cipher.unwrap().1.is_empty());
        }
        profile.init_sql = "USE information_schema".into();
        let options = connection_options(&profile, password).unwrap();
        let (mut initialized, info) = open_connection(&profile, options).unwrap();
        let actual: Option<Option<String>> = initialized.query_first("SELECT DATABASE()").unwrap();
        assert_eq!(
            info.selected_database.as_deref(),
            Some("information_schema")
        );
        assert_eq!(actual.flatten(), info.selected_database);
    }

    #[test]
    fn legacy_profiles_require_tls_and_have_io_timeouts() {
        let profile: ConnectionProfile = serde_json::from_value(serde_json::json!({
            "id": "remote", "name": "Remote", "host": "db.example.com",
            "port": 3306, "username": "user", "database": ""
        }))
        .unwrap();
        let options = connection_options(&profile, "").unwrap();
        assert!(
            options.get_ssl_opts().is_some(),
            "TLS must be explicitly enabled"
        );
        assert!(options.get_read_timeout().is_some());
        assert_eq!(
            options.get_tcp_connect_timeout(),
            Some(Duration::from_secs(8))
        );
        assert_eq!(options.get_write_timeout(), Some(&Duration::from_secs(10)));
    }

    #[test]
    fn tls_keeps_certificate_verification_and_uses_the_selected_ca() {
        let profile: ConnectionProfile = serde_json::from_value(serde_json::json!({
            "id": "remote", "name": "Remote", "host": "db.example.com",
            "port": 3306, "username": "user", "tlsCaPath": "/certs/mysql.pem",
            "queryTimeoutSeconds": 90, "connectTimeoutSeconds": 20, "writeTimeoutSeconds": 45
        }))
        .unwrap();
        let options = connection_options(&profile, "").unwrap();
        let tls = options.get_ssl_opts().unwrap();
        assert!(!tls.accept_invalid_certs());
        assert!(!tls.skip_domain_validation());
        assert_eq!(
            tls.root_cert_path(),
            Some(std::path::Path::new("/certs/mysql.pem"))
        );
        assert_eq!(options.get_read_timeout(), Some(&Duration::from_secs(90)));
        assert_eq!(
            options.get_tcp_connect_timeout(),
            Some(Duration::from_secs(20))
        );
        assert_eq!(options.get_write_timeout(), Some(&Duration::from_secs(45)));
    }

    #[test]
    fn advanced_connection_options_reach_the_driver() {
        let mut profile: ConnectionProfile = serde_json::from_value(serde_json::json!({
            "id": "local", "name": "Local", "host": "localhost", "port": 3306,
            "username": "user", "tlsClientCertPath": "/cert.pem", "tlsClientKeyPath": "/key.pem",
            "compression": true, "tcpKeepaliveSeconds": 60, "initSql": "SET time_zone = '+00:00'"
        }))
        .unwrap();
        let options = connection_options(&profile, "").unwrap();
        let identity = options.get_ssl_opts().unwrap().client_identity().unwrap();
        assert_eq!(
            identity.cert_chain_path(),
            std::path::Path::new("/cert.pem")
        );
        assert_eq!(identity.priv_key_path(), std::path::Path::new("/key.pem"));
        assert!(options.get_compress().is_some());
        assert_eq!(options.get_tcp_keepalive_time_ms(), Some(60_000));
        assert_eq!(options.get_init(), vec!["SET time_zone = '+00:00'"]);
        profile.tls_client_key_path.clear();
        assert!(connection_options(&profile, "").is_err());
        profile.tls_client_cert_path.clear();
        profile.tcp_keepalive_seconds = Some(0);
        assert!(connection_options(&profile, "").is_err());
        profile.tcp_keepalive_seconds = None;
        #[cfg(unix)]
        {
            profile.socket_path = "/tmp/mysql.sock".into();
            let options = connection_options(&profile, "").unwrap();
            assert_eq!(options.get_socket(), Some("/tmp/mysql.sock"));
            assert!(options.get_ssl_opts().is_none());
            profile.host = "remote.example".into();
            assert!(connection_options(&profile, "").is_err());
        }
    }

    #[test]
    fn unencrypted_connections_require_an_explicit_local_setting() {
        let mut profile: ConnectionProfile = serde_json::from_value(serde_json::json!({
            "id": "local", "name": "Local", "host": "127.0.0.1",
            "port": 3306, "username": "user", "tlsMode": "disabledLocal"
        }))
        .unwrap();
        assert!(
            connection_options(&profile, "")
                .unwrap()
                .get_ssl_opts()
                .is_none()
        );
        profile.host = "db.example.com".into();
        assert!(connection_options(&profile, "").is_err());
        profile.host = "::1".into();
        profile.connect_timeout_seconds = 0;
        assert!(connection_options(&profile, "").is_err());
        profile.connect_timeout_seconds = 8;
        profile.write_timeout_seconds = Some(3601);
        assert!(connection_options(&profile, "").is_err());
        profile.write_timeout_seconds = None;
        profile.query_timeout_seconds = 0;
        assert!(connection_options(&profile, "").is_err());
    }
}
