//! Set POSTGRES_TEST_URL to a disposable loopback database to run these checks.
use super::*;
use crate::{profiles::TlsMode, session::QueryResponse};
use std::sync::Arc;
use tokio_postgres::config::Host;

fn profile() -> (ConnectionProfile, String) {
    let url = std::env::var("POSTGRES_TEST_URL").unwrap();
    let config = url.parse::<tokio_postgres::Config>().unwrap();
    let Host::Tcp(host) = &config.get_hosts()[0] else {
        panic!("Use a TCP test URL")
    };
    let ca = std::env::var("POSTGRES_TEST_CA").ok();
    let profile = ConnectionProfile {
        host: host.clone(),
        port: config.get_ports().first().copied().unwrap_or(5432),
        database: config.get_dbname().unwrap().into(),
        username: config.get_user().unwrap().into(),
        tls_mode: if ca.is_some() {
            TlsMode::Required
        } else {
            TlsMode::DisabledLocal
        },
        tls_ca_path: ca.unwrap_or_default(),
        read_only: false,
        production: false,
        ..super::tests::driver().0
    };
    (
        profile,
        String::from_utf8(config.get_password().unwrap_or_default().into()).unwrap(),
    )
}

fn session(profile: ConnectionProfile, password: String) -> Arc<DatabaseSession> {
    let dir = tempfile::tempdir().unwrap();
    let store = ProfileStore::new(dir.path().join("profiles.json"));
    let database = profile.database.clone();
    store.save_profile(profile, None, false).unwrap();
    let (session, info) = DatabaseSession::connect(&store, "pg", Some(password)).unwrap();
    assert_eq!(info.engine, DatabaseEngine::Postgres);
    assert_eq!(info.selected_database.as_ref(), Some(&database));
    assert_eq!(info.databases, [database]);
    Arc::new(session)
}

fn run(session: &Arc<DatabaseSession>, sql: &str) -> QueryResponse {
    session
        .begin_query("test".into())
        .unwrap()
        .execute(sql)
        .unwrap()
}

fn success(session: &Arc<DatabaseSession>, sql: &str) -> QueryBatch {
    let response = run(session, sql);
    assert!(
        response.batch.error.is_none(),
        "{sql}: {:?}",
        response.batch.error
    );
    assert!(response.database.is_ok());
    response.batch
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn transactions_catalog_and_statement_errors() {
    let (mut profile, password) = profile();
    profile.init_sql = "SET application_name = 'harbor-test'".into();
    let db = profile.database.clone();
    let session = session(profile, password);
    assert_eq!(
        success(&session, "SHOW application_name").results[0].rows[0][0],
        "harbor-test"
    );
    assert_eq!(session.transaction().active, Some(false));
    let transaction = |cmd| {
        session
            .begin_query("tx".into())
            .unwrap()
            .transaction(cmd)
            .unwrap()
    };
    transaction(TransactionCommand::Begin);
    assert_eq!(session.transaction().active, Some(true));
    success(
        &session,
        r#"CREATE SCHEMA "harbor.test"; SET LOCAL search_path TO "harbor.test";
        CREATE TABLE "odd""table" ("a'b" int); CREATE VIEW v AS SELECT 1 AS n"#,
    );
    let catalog = session.explorer_catalog(&db).unwrap();
    assert_eq!(catalog.schema.as_deref(), Some("harbor.test"));
    assert_eq!(catalog.tables, ["odd\"table"]);
    assert_eq!(catalog.views, ["v"]);
    assert_eq!(catalog.columns["odd\"table"][0].0, "a'b");
    let ns = Namespace {
        database: Some(&db),
        schema: Some("harbor.test"),
    };
    assert_eq!(session.completions(ns).unwrap()["odd\"table"], ["a'b"]);
    assert!(
        session
            .list_tables(Namespace {
                schema: Some("harbor.test' OR true --"),
                ..ns
            })
            .unwrap()
            .is_empty()
    );
    assert!(session.explorer_catalog("different").is_err());
    let response = run(&session, "SELECT 42; SELECT 1 / 0");
    assert_eq!(response.batch.results[0].rows[0], ["42"]);
    assert!(response.batch.error.unwrap().to_string().contains("22012"));
    assert_eq!(response.database.unwrap(), Some(db));
    assert_eq!(session.transaction().active, Some(true));
    transaction(TransactionCommand::Rollback);
    assert_eq!(session.transaction().active, Some(false));
    transaction(TransactionCommand::Begin);
    transaction(TransactionCommand::Commit);
    assert_eq!(session.transaction().active, Some(false));
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn text_results_are_bounded_and_spooled() {
    let (profile, password) = profile();
    let session = session(profile, password);
    let batch = success(&session, "CREATE TEMP TABLE items(n int); INSERT INTO items SELECT generate_series(1,501);
        SELECT n, NULL, 'NULL', repeat('é', 501) FROM items ORDER BY n; SELECT n FROM items WHERE false");
    assert_eq!(batch.results[1].affected_rows, 501);
    let result = &batch.results[2];
    assert!(result.truncated);
    assert_eq!(result.rows.len(), 500);
    assert_eq!(result.null_cells[0], [false, true, false, false]);
    assert!(result.truncated_cells[0][3]);
    assert_eq!(batch.results[3].columns, ["n"]);
    let file = batch.exports[2].as_ref().unwrap();
    let mut csv = csv::Reader::from_path(file.path()).unwrap();
    let last = csv.records().nth(500).unwrap().unwrap();
    assert_eq!(&last[1], r"\N");
    assert_eq!(&last[3], "é".repeat(501));
    let batch = success(&session, &"SELECT 1;".repeat(22));
    assert_eq!(batch.results.len(), 20);
    assert_eq!(batch.omitted_results, 2);
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn read_only_is_enforced_by_client_and_server() {
    let (mut profile, password) = profile();
    profile.read_only = true;
    let session = session(profile, password);
    assert_eq!(
        success(&session, "SHOW transaction_read_only").results[0].rows[0],
        ["on"]
    );
    success(&session, "SELECT count(*) FROM pg_catalog.pg_class");
    assert!(
        session
            .begin_query("write".into())
            .unwrap()
            .execute("SELECT 1; CREATE TABLE x(n int)")
            .is_err()
    );
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn cancellation_timeout_and_connection_loss() {
    let (mut profile, password) = profile();
    profile.query_timeout_seconds = 1;
    let observer = session(profile.clone(), password.clone());
    let session = session(profile, password);
    let pid = success(&session, "SELECT pg_backend_pid()").results[0].rows[0][0]
        .parse::<i32>()
        .unwrap();
    let job = session.begin_query("sleep".into()).unwrap();
    let task = std::thread::spawn(move || job.execute("SELECT pg_sleep(10)").unwrap());
    let start = std::time::Instant::now();
    loop {
        let batch = success(
            &observer,
            &format!("SELECT state FROM pg_catalog.pg_stat_activity WHERE pid = {pid}"),
        );
        if batch.results[0].rows[0][0] == "active" {
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(2));
    }
    session.cancel_query("sleep").unwrap();
    assert!(matches!(
        task.join().unwrap().batch.error,
        Some(DatabaseError::Cancelled)
    ));
    success(&session, "SELECT 1");
    assert!(matches!(
        run(&session, "SELECT pg_sleep(10)").batch.error,
        Some(DatabaseError::Timeout)
    ));
    success(&session, "SELECT 1");
    success(&observer, &format!("SELECT pg_terminate_backend({pid})"));
    let response = run(&session, "SELECT 1");
    assert!(response.batch.error.is_some());
    assert!(session.disconnected());
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn tls_matches_profile_and_never_falls_back_to_plaintext() {
    let (mut profile, password) = profile();
    let session = session(profile.clone(), password.clone());
    let ssl = success(
        &session,
        "SELECT ssl FROM pg_catalog.pg_stat_ssl WHERE pid = pg_backend_pid()",
    );
    let expected = if profile.tls_mode == TlsMode::Required {
        "t"
    } else {
        "f"
    };
    assert_eq!(ssl.results[0].rows[0], [expected]);
    profile.tls_mode = TlsMode::Required;
    profile.tls_ca_path.clear();
    assert!(transport::open(&profile, &password).is_err());
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn preview_budget_spans_statements_and_keeps_later_errors() {
    let (profile, password) = profile();
    let mut live = transport::open(&profile, &password).unwrap();
    let batch = live.execute("SELECT 1; SELECT 2; SELECT 1 / 0", 300);
    assert_eq!(batch.results[0].rows[0], ["1"]);
    assert!(batch.results[1].truncated);
    assert!(batch.results[1].rows.is_empty());
    assert!(batch.exports[1].is_some());
    assert!(batch.error.is_some());
}
