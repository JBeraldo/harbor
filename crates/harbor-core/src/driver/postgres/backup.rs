use super::*;
use crate::profiles::TlsMode;
use std::{
    io::Write,
    process::{Command, Stdio},
};

fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace(':', "\\:")
}

impl PostgresDriver {
    pub(super) fn run_tool(
        &self,
        db: &str,
        path: &Path,
        restore: bool,
        options: &BackupOptions,
    ) -> Result<(), DatabaseError> {
        let profile = &self.0;
        if db != profile.database || db.is_empty() {
            return Err("Choose the connected PostgreSQL database.".into());
        }
        let socket = !profile.socket_path.is_empty();
        let host = if socket {
            &profile.socket_path
        } else {
            &profile.host
        };
        if host.contains(',')
            || [db, host, &profile.username, &self.1]
                .iter()
                .any(|s| s.contains(['\r', '\n']))
        {
            return Err(
                "The PostgreSQL client cannot safely represent these connection settings.".into(),
            );
        }
        let tool = DatabaseEngine::Postgres.client_tool(restore);
        let mut pass = tempfile::NamedTempFile::new()?;
        writeln!(
            pass,
            "{}:{}:{}:{}:{}",
            escape(host),
            profile.port,
            escape(db),
            escape(&profile.username),
            escape(&self.1)
        )?;
        pass.flush()?;
        let mut cmd = Command::new(tool);
        for (k, _) in std::env::vars_os() {
            if k.to_string_lossy().to_ascii_uppercase().starts_with("PG") {
                cmd.env_remove(k);
            }
        }
        // Environment values are literal. A --dbname argument could instead
        // be interpreted by libpq as a URI or a connection string.
        cmd.env("PGHOST", host)
            .env("PGPORT", profile.port.to_string())
            .env("PGUSER", &profile.username)
            .env("PGDATABASE", db)
            .env("PGPASSFILE", pass.path())
            .env(
                "PGCONNECT_TIMEOUT",
                profile.connect_timeout_seconds.to_string(),
            )
            .env("PGGSSENCMODE", "disable")
            .arg("--no-password");
        if !socket && profile.tls_mode == TlsMode::Required {
            cmd.env("PGSSLMODE", "verify-full").env(
                "PGSSLROOTCERT",
                if profile.tls_ca_path.is_empty() {
                    "system"
                } else {
                    &profile.tls_ca_path
                },
            );
            if !profile.tls_client_cert_path.is_empty() {
                cmd.env("PGSSLCERT", &profile.tls_client_cert_path)
                    .env("PGSSLKEY", &profile.tls_client_key_path);
            }
        } else {
            cmd.env("PGSSLMODE", "disable");
        }
        let mut output = None;
        if restore {
            cmd.args([
                "--no-psqlrc",
                "--set=ON_ERROR_STOP=1",
                "--single-transaction",
                "--file=-",
            ])
            .stdin(File::open(path)?)
            .stdout(Stdio::null());
        } else {
            let file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Choose a file.")?)?;
            cmd.args(["--format=plain", "--no-owner", "--no-privileges"]);
            if !options.structure {
                cmd.arg("--data-only");
            }
            if !options.data {
                cmd.arg("--schema-only");
            }
            if options.structure && options.drop_tables {
                cmd.args(["--clean", "--if-exists"]);
            }
            if let Some(tables) = &options.tables {
                let schema = options
                    .schema
                    .as_deref()
                    .ok_or("Choose a PostgreSQL schema for selected tables.")?;
                cmd.arg("--strict-names");
                for table in tables {
                    cmd.arg("--table")
                        .arg(DatabaseEngine::Postgres.qualified_name(schema, table));
                }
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
                detail: if e.kind() == std::io::ErrorKind::NotFound {
                    format!(
                        "Install the PostgreSQL client tools and make {tool} available on PATH."
                    )
                } else {
                    e.to_string()
                },
            })?;
        if !result.status.success() {
            let mut detail = String::from_utf8_lossy(&result.stderr).into_owned();
            if !self.1.is_empty() {
                detail = detail.replace(&self.1, "[redacted]");
            }
            return Err(DatabaseError::ExternalTool {
                tool,
                detail: detail.chars().take(1500).collect(),
            });
        }
        if let Some(file) = output {
            file.as_file().sync_all()?;
            file.persist(path).map_err(|e| e.error)?;
        }
        Ok(())
    }
}
