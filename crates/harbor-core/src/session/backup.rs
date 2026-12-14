use super::{DatabaseError, DatabaseSession, Decision};
use crate::{connection::DatabaseEngine, profiles::TlsMode};
use std::{
    fs::File,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn option(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t")
    )
}

impl DatabaseSession {
    pub fn database_file(
        &self,
        engine: &DatabaseEngine,
        db: &str,
        path: &Path,
        restore: bool,
    ) -> Result<(), DatabaseError> {
        self.ensure_connected()?;
        let profile = self
            .profile
            .as_ref()
            .ok_or("Connect using a saved profile first.")?;
        if db.is_empty() || db.starts_with('-') {
            return Err("Select a database whose name does not begin with a dash.".into());
        }
        if restore && self.policy().restore == Decision::Block {
            return Err(DatabaseError::Transaction(
                "Restore requires a writable connection without an open transaction.",
            ));
        }
        let maria = *engine == DatabaseEngine::MariaDb;
        let tool = engine.client_tool(restore);
        let version = Command::new(tool)
            .args(["--no-defaults", "--version"])
            .output()
            .map_err(|e| DatabaseError::ExternalTool {
                tool,
                detail: format!("Install {tool} on PATH. {e}"),
            })?;
        if !version.status.success()
            || String::from_utf8_lossy(&version.stdout)
                .to_lowercase()
                .contains("mariadb")
                != maria
        {
            return Err(DatabaseError::ExternalTool {
                tool,
                detail: "Check that the client matches the server family.".into(),
            });
        }
        let mut defaults = tempfile::NamedTempFile::new()?;
        writeln!(
            defaults,
            "[client]\npassword={}",
            option(self.options.get_pass().unwrap_or_default())
        )?;
        defaults.flush()?;
        let mut cmd = Command::new(tool);
        cmd.arg(format!(
            "--defaults-file={}",
            defaults
                .path()
                .to_str()
                .ok_or("Invalid temporary directory")?
        ))
        .env_remove("MYSQL_PWD")
        .env(
            "MYSQL_TEST_LOGIN_FILE",
            defaults.path().with_extension("unused-login"),
        )
        .arg(format!("--user={}", profile.username))
        .arg("--default-character-set=utf8mb4");
        if profile.socket_path.is_empty() {
            cmd.args([
                "--protocol=TCP",
                &format!("--host={}", profile.host),
                &format!("--port={}", profile.port),
            ]);
            match (maria, profile.tls_mode) {
                (true, TlsMode::Required) => {
                    cmd.args(["--ssl", "--ssl-verify-server-cert"]);
                }
                (false, TlsMode::Required) => {
                    cmd.arg("--ssl-mode=VERIFY_IDENTITY");
                }
                (true, _) => {
                    cmd.arg("--skip-ssl");
                }
                (false, _) => {
                    cmd.arg("--ssl-mode=DISABLED");
                }
            }
            for (name, value) in [
                ("ca", &profile.tls_ca_path),
                ("cert", &profile.tls_client_cert_path),
                ("key", &profile.tls_client_key_path),
            ] {
                if !value.is_empty() {
                    cmd.arg(format!("--ssl-{name}={value}"));
                }
            }
        } else {
            cmd.arg("--protocol=SOCKET")
                .arg(format!("--socket={}", profile.socket_path));
        }
        let mut output = None;
        if restore {
            cmd.args(["--binary-mode", "--local-infile=0"])
                .arg(format!("--database={db}"))
                .stdin(File::open(path)?)
                .stdout(Stdio::null());
        } else {
            let file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Choose a file")?)?;
            cmd.args([
                "--single-transaction",
                "--quick",
                "--hex-blob",
                "--routines",
                "--events",
                "--triggers",
            ]);
            if !maria {
                cmd.args(["--no-tablespaces", "--set-gtid-purged=OFF"]);
            }
            cmd.arg(db)
                .stdin(Stdio::null())
                .stdout(file.as_file().try_clone()?);
            output = Some(file);
        }
        let result = cmd
            .stderr(Stdio::piped())
            .spawn()
            .and_then(|child| child.wait_with_output())
            .map_err(|e| DatabaseError::ExternalTool {
                tool,
                detail: e.to_string(),
            })?;
        if restore {
            self.catalog.invalidate();
            self.lock()?.table_metadata.clear();
        }
        if !result.status.success() {
            let error = String::from_utf8_lossy(&result.stderr);
            return Err(DatabaseError::ExternalTool {
                tool,
                detail: error.chars().take(1500).collect(),
            });
        }
        if let Some(file) = output {
            file.as_file().sync_all()?;
            file.persist(path).map_err(|e| e.error)?;
        }
        Ok(())
    }
}

#[test]
fn quotes_option_file_values() {
    assert_eq!(option("a\"\n[b]\\#"), "\"a\\\"\\n[b]\\\\#\"");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{connection, profiles::ConnectionProfile};
    use mysql::{Conn, Opts, prelude::Queryable};
    #[test]
    #[ignore = "requires a disposable MYSQL_TEST_URL"]
    fn protected_session_and_optional_vendor_round_trip() {
        let opts = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let mut profile:ConnectionProfile=serde_json::from_value(serde_json::json!({
            "id":"test","name":"Test","host":opts.get_ip_or_hostname(),"port":opts.get_tcp_port(),
            "username":opts.get_user().unwrap(),"database":opts.get_db_name().unwrap(),"tlsMode":"disabledLocal","readOnly":true
        })).unwrap();
        let password = opts.get_pass().unwrap_or_default();
        let options = connection::connection_options(&profile, password).unwrap();
        let (conn, info) = connection::open_connection(&profile, options.clone()).unwrap();
        let mut session = DatabaseSession::new(conn, options);
        session.profile = Some(profile.clone());
        let session = std::sync::Arc::new(session);
        assert!(
            session
                .begin_query("deny".into())
                .unwrap()
                .execute("SELECT 1; DROP TABLE t")
                .is_err()
        );
        assert!(
            session
                .begin_query("ok".into())
                .unwrap()
                .execute("SELECT 1")
                .unwrap()
                .batch
                .error
                .is_none()
        );
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backup.sql");
        assert!(
            session
                .database_file(&info.engine, &profile.database, &path, true)
                .is_err()
        );
        profile.init_sql = "SET @test=1".into();
        assert!(connection::connection_options(&profile, password).is_err());
        if std::env::var_os("HARBOR_TEST_DUMP").is_none() {
            return;
        }
        let db = format!("harbor_dump_{}", uuid::Uuid::new_v4().simple());
        let mut admin = Conn::new(opts.clone()).unwrap();
        admin.query_drop(format!("CREATE DATABASE {db}")).unwrap();
        admin
            .query_drop(format!("CREATE TABLE {db}.example (v INT)"))
            .unwrap();
        admin
            .query_drop(format!("INSERT INTO {db}.example VALUES(42)"))
            .unwrap();
        session
            .database_file(&info.engine, &db, &path, false)
            .unwrap();
        admin
            .query_drop(format!("DROP TABLE {db}.example"))
            .unwrap();
        profile.read_only = false;
        profile.init_sql.clear();
        let mut writable = DatabaseSession::from_options(opts).unwrap();
        writable.profile = Some(profile);
        writable
            .database_file(&info.engine, &db, &path, true)
            .unwrap();
        assert_eq!(
            admin
                .query_first::<i32, _>(format!("SELECT v FROM {db}.example"))
                .unwrap(),
            Some(42)
        );
        admin.query_drop(format!("DROP DATABASE {db}")).unwrap();
    }
}
