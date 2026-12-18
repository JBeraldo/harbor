use super::*;
use crate::profiles::TlsMode;
use rustls::{
    ClientConfig, RootCertStore,
    pki_types::{CertificateDer, PrivateKeyDer, pem::PemObject},
};
use tokio_postgres::{Config, config::SslMode};

fn tls_connector(profile: &ConnectionProfile) -> Result<MakeRustlsConnect, DatabaseError> {
    let mut roots = RootCertStore::empty();
    if profile.tls_ca_path.is_empty() || !profile.socket_path.is_empty() {
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    } else {
        let certs = certificates(&profile.tls_ca_path)?;
        for cert in certs {
            roots
                .add(cert)
                .map_err(|e| DatabaseError::Validation(e.to_string()))?;
        }
    }
    // Keep the configured ring provider shared with the MySQL transport.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let builder = ClientConfig::builder_with_provider(provider.into())
        .with_safe_default_protocol_versions()
        .map_err(|e| DatabaseError::Validation(e.to_string()))?
        .with_root_certificates(roots);
    let config = if profile.tls_client_cert_path.is_empty() {
        builder.with_no_client_auth()
    } else {
        let key = PrivateKeyDer::from_pem_file(&profile.tls_client_key_path)
            .map_err(|e| DatabaseError::Validation(format!("Could not load client key: {e}")))?;
        builder
            .with_client_auth_cert(certificates(&profile.tls_client_cert_path)?, key)
            .map_err(|e| DatabaseError::Validation(e.to_string()))?
    };
    Ok(MakeRustlsConnect::new(config))
}

fn certificates(path: &str) -> Result<Vec<CertificateDer<'static>>, DatabaseError> {
    let invalid = |e| DatabaseError::Validation(format!("Could not load certificate: {e}"));
    let certs = CertificateDer::pem_file_iter(path)
        .map_err(invalid)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid)?;
    if certs.is_empty() {
        return Err(DatabaseError::Validation(
            "No PEM certificates found.".into(),
        ));
    }
    Ok(certs)
}

pub(super) fn open(profile: &ConnectionProfile, password: &str) -> Result<Live, DatabaseError> {
    check_copy(&profile.init_sql)?;
    let timeout = Duration::from_secs(profile.connect_timeout_seconds);
    let tls = tls_connector(profile)?;
    let mut config = Config::new();
    let socket = !profile.socket_path.is_empty();
    let secure = !socket && profile.tls_mode == TlsMode::Required;
    config
        .host(if socket {
            &profile.socket_path
        } else {
            &profile.host
        })
        .port(profile.port)
        .user(&profile.username)
        .password(password)
        .application_name("Harbor")
        .ssl_mode(if secure {
            SslMode::Require
        } else {
            SslMode::Disable
        })
        .connect_timeout(timeout);
    if !profile.database.is_empty() {
        config.dbname(&profile.database);
    }
    if let Some(seconds) = profile.tcp_keepalive_seconds {
        config.keepalives_idle(Duration::from_secs(seconds.into()));
    }
    if profile.read_only {
        config.options("-c default_transaction_read_only=on");
    }

    // The network worker keeps making progress while a synchronous caller owns
    // the session mutex, including while a different thread sends cancellation.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .thread_name("harbor-postgres")
        .build()?;
    let (client, connection) = runtime
        .block_on(async { tokio::time::timeout(timeout, config.connect(tls.clone())).await })
        .map_err(|_| DatabaseError::Operation("PostgreSQL connection timed out.".into()))??;
    let worker = runtime.spawn(connection);
    let deadline = Duration::from_secs(profile.query_timeout_seconds);
    let database = runtime
        .block_on(async {
            tokio::time::timeout(deadline, async {
                if !profile.init_sql.trim().is_empty() {
                    client.batch_execute(&profile.init_sql).await?;
                }
                client
                    .query_one("SELECT pg_catalog.current_database()", &[])
                    .await?
                    .try_get(0)
            })
            .await
        })
        .map_err(|_| DatabaseError::Timeout)??;
    Ok(Live {
        client,
        runtime,
        worker,
        deadline,
        tls,
        database,
        protected: profile.read_only || profile.production,
    })
}
