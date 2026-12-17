use super::{DatabaseError, MySqlDriver};
use crate::{connection::DatabaseEngine, profiles::TlsMode};
use std::{
    fs::File,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn tool_candidates(tool: &str) -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut candidates = vec![PathBuf::from(tool)];
        for prefix in ["/opt/homebrew", "/usr/local"] {
            for directory in [
                "bin",
                "opt/mysql-client/bin",
                "opt/mysql/bin",
                "opt/mariadb/bin",
            ] {
                candidates.push(Path::new(prefix).join(directory).join(tool));
            }
        }
        candidates
    }
    #[cfg(not(target_os = "macos"))]
    {
        vec![PathBuf::from(tool)]
    }
}

fn find_tool(
    tool: &'static str,
    candidates: &[PathBuf],
) -> Result<(PathBuf, std::process::Output), DatabaseError> {
    for candidate in candidates {
        match Command::new(candidate)
            .args(["--no-defaults", "--version"])
            .output()
        {
            Ok(output) => return Ok((candidate.clone(), output)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(DatabaseError::ExternalTool {
                    tool,
                    detail: error.to_string(),
                });
            }
        }
    }
    let install = if tool.starts_with("mariadb") {
        "mariadb"
    } else {
        "mysql-client"
    };
    Err(DatabaseError::ExternalTool {
        tool,
        detail: format!(
            "Client not found. Install the matching {install} client and make {tool} available on PATH. On macOS with Homebrew, run: brew install {install}"
        ),
    })
}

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

impl MySqlDriver {
    pub(super) fn run_tool(
        &self,
        db: &str,
        path: &Path,
        restore: bool,
        options: &crate::session::BackupOptions,
    ) -> Result<(), DatabaseError> {
        let (profile, engine) = self
            .profile
            .as_ref()
            .ok_or("Connect using a saved profile first.")?;
        if db.is_empty() || db.starts_with('-') {
            return Err("Select a database whose name does not begin with a dash.".into());
        }
        let maria = *engine == DatabaseEngine::MariaDb;
        let tool = engine.client_tool(restore);
        let (tool_path, version) = find_tool(tool, &tool_candidates(tool))?;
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
        let mut cmd = Command::new(tool_path);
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
            cmd.args(dump_arguments(options));
            if !maria {
                cmd.args(["--no-tablespaces", "--set-gtid-purged=OFF"]);
            }
            cmd.arg("--").arg(db);
            if let Some(tables) = &options.tables {
                cmd.args(tables);
            }
            cmd.stdin(Stdio::null()).stdout(file.as_file().try_clone()?);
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

fn dump_arguments(options: &crate::session::BackupOptions) -> Vec<&'static str> {
    let mut args = vec!["--quick", "--hex-blob"];
    if options.single_transaction {
        args.push("--single-transaction");
    }
    if !options.structure {
        args.push("--no-create-info");
    }
    if !options.data {
        args.push("--no-data");
    }
    if options.routines {
        args.push("--routines");
    }
    if options.events {
        args.push("--events");
    }
    args.push(if options.triggers {
        "--triggers"
    } else {
        "--skip-triggers"
    });
    args.push(if options.drop_tables {
        "--add-drop-table"
    } else {
        "--skip-add-drop-table"
    });
    args.push(if options.extended_insert {
        "--extended-insert"
    } else {
        "--skip-extended-insert"
    });
    args
}

#[test]
fn quotes_option_file_values() {
    assert_eq!(option("a\"\n[b]\\#"), "\"a\\\"\\n[b]\\\\#\"");
}
#[cfg(test)]
mod tests {
    use super::super::connect;
    use super::{dump_arguments, find_tool};
    use crate::{connection, profiles::ConnectionProfile};
    use mysql::{Conn, Opts, prelude::Queryable};

    #[test]
    fn dump_flags_reflect_selected_options() {
        let options = crate::session::BackupOptions {
            data: false,
            triggers: false,
            drop_tables: false,
            extended_insert: false,
            single_transaction: false,
            ..Default::default()
        };
        let args = dump_arguments(&options);
        for flag in [
            "--no-data",
            "--skip-triggers",
            "--skip-add-drop-table",
            "--skip-extended-insert",
            "--routines",
            "--events",
        ] {
            assert!(args.contains(&flag), "missing {flag}");
        }
        assert!(!args.contains(&"--single-transaction"));
        assert!(!args.contains(&"--no-create-info"));
        let data_only = crate::session::BackupOptions {
            structure: false,
            ..Default::default()
        };
        assert!(dump_arguments(&data_only).contains(&"--no-create-info"));
    }

    #[cfg(unix)]
    #[test]
    fn finds_client_outside_path_after_missing_candidate() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let client = dir.path().join("mysqldump");
        std::fs::write(&client, "#!/bin/sh\nprintf 'mysqldump test version\\n'\n").unwrap();
        std::fs::set_permissions(&client, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (found, output) =
            find_tool("mysqldump", &[dir.path().join("missing"), client.clone()]).unwrap();
        assert_eq!(found, client);
        assert!(output.status.success());
    }

    #[test]
    fn missing_client_error_gives_matching_install_command() {
        let error = find_tool("mariadb-dump", &[]).unwrap_err().to_string();
        assert!(error.contains("brew install mariadb"));
    }
    #[test]
    #[ignore = "requires a disposable MYSQL_TEST_URL"]
    fn protected_session_and_optional_vendor_round_trip() {
        let opts = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
        let mut profile:ConnectionProfile=serde_json::from_value(serde_json::json!({
            "id":"test","name":"Test","host":opts.get_ip_or_hostname(),"port":opts.get_tcp_port(),
            "username":opts.get_user().unwrap(),"database":opts.get_db_name().unwrap(),"tlsMode":"disabledLocal","readOnly":true
        })).unwrap();
        let password = opts.get_pass().unwrap_or_default();
        let (session, _) = connect(profile.clone(), password).unwrap();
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
                .database_file(&profile.database, &path, true)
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
        session.database_file(&db, &path, false).unwrap();
        admin
            .query_drop(format!("DROP TABLE {db}.example"))
            .unwrap();
        profile.read_only = false;
        profile.init_sql.clear();
        let (writable, _) = connect(profile, password).unwrap();
        writable.database_file(&db, &path, true).unwrap();
        assert_eq!(
            admin
                .query_first::<i32, _>(format!("SELECT v FROM {db}.example"))
                .unwrap(),
            Some(42)
        );
        admin.query_drop(format!("DROP DATABASE {db}")).unwrap();
    }
}
