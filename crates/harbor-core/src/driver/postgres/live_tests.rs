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
fn failed_transaction_rejects_commit_until_rollback_or_savepoint_recovery() {
    use TransactionCommand::*;
    let (profile, password) = profile();
    let session = session(profile, password);
    let send = |cmd| session.begin_query("tx".into()).unwrap().transaction(cmd);
    success(
        &session,
        "CREATE TEMP TABLE commit_check(id int PRIMARY KEY)",
    );
    for recover in [false, true] {
        send(Begin).unwrap();
        success(&session, "INSERT INTO commit_check VALUES (1)");
        success(&session, "SAVEPOINT before_error");
        assert!(run(&session, "SELECT 1/0").batch.error.is_some());
        assert!(matches!(send(Commit), Err(DatabaseError::Transaction(_))));
        for sql in [
            "COMMIT",
            "/* finish */ ; end work;",
            "COMMIT; SELECT $$text$$",
        ] {
            assert!(matches!(
                session.begin_query("sql".into()).unwrap().execute(sql),
                Err(DatabaseError::Transaction(_))
            ));
        }
        assert!(!Commit.allowed(session.policy()));
        assert!(Rollback.allowed(session.policy()));
        assert_eq!(session.transaction().active, Some(true));
        assert!(session.transaction().failed);
        if recover {
            success(&session, "ROLLBACK TO SAVEPOINT before_error");
            assert!(Commit.allowed(session.policy()));
            send(Commit).unwrap();
        } else {
            send(Rollback).unwrap();
        }
        assert_eq!(session.transaction().active, Some(false));
        assert!(!session.transaction().failed);
        let result = success(&session, "SELECT count(*) FROM commit_check");
        assert_eq!(result.results[0].rows, [[if recover { "1" } else { "0" }]]);
    }
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn table_read_errors_can_abort_an_explicit_transaction() {
    let (profile, password) = profile();
    let db = profile.database.clone();
    let session = session(profile, password);
    success(&session, "BEGIN");
    let page = TablePageQuery {
        database: &db,
        schema: Some("pg_catalog"),
        table: "pg_namespace",
        filter_expression: Some("1/0 = 0"),
        sort_column: None,
        sort_descending: false,
        offset: 0,
        page_size: 1,
        equality_filters: &[],
        cell_filters: &[],
        cursor: None,
    };
    assert!(matches!(
        session.read_page(page, false),
        Err(DatabaseError::Postgres(_))
    ));
    assert!(session.transaction().failed);
    assert!(!TransactionCommand::Commit.allowed(session.policy()));
    success(&session, "ROLLBACK");
    assert!(!session.transaction().failed);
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
    let db = profile.database.clone();
    let session = session(profile, password);
    assert_eq!(
        success(&session, "SHOW transaction_read_only").results[0].rows[0],
        ["on"]
    );
    success(&session, "SELECT count(*) FROM pg_catalog.pg_class");
    let page = |filter| TablePageQuery {
        database: &db,
        schema: Some("pg_catalog"),
        table: "pg_namespace",
        filter_expression: Some(filter),
        sort_column: None,
        sort_descending: false,
        offset: 0,
        page_size: 1,
        equality_filters: &[],
        cell_filters: &[],
        cursor: None,
    };
    assert_eq!(
        session
            .read_page(page("nspname = 'pg_catalog'"), false)
            .unwrap()
            .results
            .rows
            .len(),
        1
    );
    assert!(matches!(
        session.read_page(
            page("set_config('search_path', 'public', false) IS NOT NULL"),
            false
        ),
        Err(DatabaseError::Validation(_))
    ));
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

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn grid_pages_and_structure_stay_in_the_explored_schema() -> Result<(), DatabaseError> {
    use crate::database::{EqualityFilter, SqlValue};
    let (profile, password) = profile();
    let db = profile.database.clone();
    let session = session(profile, password);
    success(
        &session,
        r#"
        BEGIN;
        CREATE SCHEMA "grid.test";
        SET LOCAL search_path TO "grid.test";
        CREATE TABLE parent (tenant integer, code text, PRIMARY KEY (code, tenant));
        INSERT INTO parent VALUES (7, 'x'';--');
        CREATE TABLE "odd""items" (id int PRIMARY KEY, "Name" text, payload jsonb,
            tenant int CHECK (tenant > 0), code text, data bytea,
            FOREIGN KEY (code, tenant) REFERENCES parent(code, tenant) ON DELETE CASCADE);
        INSERT INTO "odd""items" SELECT n, CASE WHEN n=2 THEN NULL ELSE repeat('é', 501) END,
            '{}'::jsonb, 7, 'x'';--', 'a'::bytea FROM generate_series(1,3) n;
        CREATE VIEW v AS SELECT id, payload::json FROM "odd""items";
        SET LOCAL search_path TO public;
        CREATE TEMP TABLE "odd""items" (wrong int);
    "#,
    );
    let ns = Namespace {
        database: Some(&db),
        schema: Some("grid.test"),
    };
    let table = "odd\"items";
    let page = || TablePageQuery {
        database: &db,
        schema: ns.schema,
        table,
        filter_expression: Some("id >= 2 AND payload::jsonb = '{}'"),
        sort_column: Some("id"),
        sort_descending: true,
        page_size: 1,
        offset: 0,
        equality_filters: &[],
        cell_filters: &[],
        cursor: None,
    };
    let catalog = session.explorer_catalog(ns)?;
    assert_eq!(catalog.indexes[table].len(), 1);
    assert!(
        catalog.constraints[table]
            .iter()
            .any(|(_, kind)| kind == "FOREIGN KEY")
    );
    let first = session.read_page(page(), false)?;
    assert_eq!(
        first.results.columns,
        ["id", "Name", "payload", "tenant", "code", "data"]
    );
    assert_eq!(first.results.rows[0][0], "3");
    assert!(first.results.truncated && first.results.truncated_cells[0][1]);
    assert!(first.results.json_columns[2] && first.results.binary_columns[5]);
    let second = session.read_page(
        TablePageQuery {
            offset: 1,
            ..page()
        },
        false,
    )?;
    assert_eq!(second.results.rows[0][0], "2");
    assert!(second.results.null_cells[0][1] && !second.results.truncated);
    use crate::database::FilterOp;
    let cells = [
        second.results.cell_filter(0, 0, FilterOp::Equal).unwrap(),
        second
            .results
            .cell_filter(0, 4, FilterOp::Contains)
            .unwrap(),
    ];
    let singled = session.read_page(
        TablePageQuery {
            cell_filters: &cells,
            ..page()
        },
        false,
    )?;
    assert_eq!(singled.results.rows, second.results.rows);
    assert!(
        first
            .results
            .sql_inserts(
                DatabaseEngine::Postgres,
                table,
                &first.metadata,
                &[0],
                false
            )
            .is_err()
    );
    let statement = second
        .results
        .sql_inserts(
            DatabaseEngine::Postgres,
            table,
            &second.metadata,
            &[0],
            false,
        )
        .unwrap();
    assert!(statement.contains("E'x'';--'"));
    let fk = &first.metadata.foreign_keys[0];
    assert_eq!(fk.referenced_schema, Some("grid.test".into()));
    assert_eq!(fk.columns, ["code", "tenant"]);
    let keys = &first.results.foreign_key_values[0];
    assert!(matches!(&keys["tenant"], SqlValue::Text(s) if s == "7"));
    let filters = fk
        .columns
        .iter()
        .zip(&fk.referenced_columns)
        .map(|(src, dest)| EqualityFilter {
            column: dest.clone(),
            value: keys[src].clone(),
        })
        .collect::<Vec<_>>();
    let related = session.read_page(
        TablePageQuery {
            table: "parent",
            filter_expression: None,
            sort_column: None,
            equality_filters: &filters,
            ..page()
        },
        false,
    )?;
    assert_eq!(related.results.rows, [["7", "x';--"]]);
    let view = session.read_page(
        TablePageQuery {
            table: "v",
            filter_expression: None,
            sort_column: None,
            ..page()
        },
        false,
    )?;
    assert_eq!(view.results.rows[0][0], "1");
    let empty = session.read_page(
        TablePageQuery {
            table: "v",
            filter_expression: Some("false"),
            ..page()
        },
        false,
    )?;
    assert!(empty.results.rows.is_empty());
    assert_eq!(empty.results.columns, ["id", "payload"]);
    let schema = session.schema_metadata(ns)?;
    assert_eq!(schema["parent"].primary_key(), ["code", "tenant"]);
    assert!(!schema.contains_key("v"));
    let details = session.table_structure(ns, table)?.details?;
    assert_eq!(details.checks.len(), 1);
    assert_eq!(details.foreign_key_rules[&fk.name].delete_rule, "CASCADE");
    assert!(session.table_ddl(ns, table)?.contains("PRIMARY KEY (id)"));
    assert!(session.table_ddl(ns, "v")?.starts_with("CREATE VIEW"));
    for filter in [
        "1 = 1; DELETE FROM parent",
        "true --",
        "true) UNION SELECT 1 WHERE (true",
        "id = $1",
    ] {
        assert!(
            session
                .read_page(
                    TablePageQuery {
                        filter_expression: Some(filter),
                        ..page()
                    },
                    false
                )
                .is_err()
        );
    }
    assert!(
        session
            .read_page(
                TablePageQuery {
                    database: "other",
                    ..page()
                },
                false
            )
            .is_err()
    );
    assert!(
        session
            .read_page(
                TablePageQuery {
                    sort_column: Some("bad"),
                    ..page()
                },
                false
            )
            .is_err()
    );
    success(&session, "ROLLBACK");
    Ok(())
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn postgres_grid_writes_and_transfers() -> Result<(), DatabaseError> {
    let (profile, password) = profile();
    let db = profile.database.clone();
    let session = session(profile, password);
    let schema = format!("edits_{}", uuid::Uuid::new_v4().simple());
    success(
        &session,
        &format!(
            "CREATE SCHEMA {schema}; CREATE TABLE {schema}.items(id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY, body text CHECK(body <> 'bad')); INSERT INTO {schema}.items(body) VALUES(repeat('a',600));"
        ),
    );
    let result = super::super::tests::exercise_grid(&session, &db, Some(&schema));
    success(&session, &format!("DROP SCHEMA {schema} CASCADE"));
    result
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL and PostgreSQL client tools"]
fn postgres_backup_round_trip() -> Result<(), DatabaseError> {
    if std::env::var_os("HARBOR_TEST_PG_TOOLS").is_none() {
        return Ok(());
    }
    let (profile, password) = profile();
    let db = profile.database.clone();
    let session = session(profile, password);
    let schema = format!("backup_{}", uuid::Uuid::new_v4().simple());
    success(
        &session,
        &format!(
            "CREATE SCHEMA {schema}; CREATE TABLE {schema}.items(id integer PRIMARY KEY); INSERT INTO {schema}.items VALUES(1)"
        ),
    );
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("backup.sql");
    let options = BackupOptions {
        schema: Some(schema.clone()),
        tables: Some(vec!["items".into()]),
        ..Default::default()
    };
    session.backup_database(&db, &path, &options)?;
    success(&session, &format!("DROP TABLE {schema}.items"));
    session.database_file(&db, &path, true)?;
    assert_eq!(
        success(&session, &format!("SELECT * FROM {schema}.items")).results[0].rows,
        [["1"]]
    );
    success(&session, &format!("DROP SCHEMA {schema} CASCADE"));
    Ok(())
}

#[test]
#[ignore = "requires disposable POSTGRES_TEST_URL"]
fn budgeted_keysets_follow_the_last_retained_row() {
    let (profile, password) = profile();
    let db = profile.database.clone();
    let session = session(profile, password);
    let fields = (0..40)
        .map(|i| format!(", repeat('x', 500) AS c{i}"))
        .collect::<String>();
    success(&session, &format!("BEGIN;
        CREATE TABLE public.harbor_wide AS SELECT n AS id, n % 2 AS tag, n AS nullable{fields} FROM generate_series(1,500) n;
        ALTER TABLE public.harbor_wide ADD PRIMARY KEY(id), ALTER COLUMN tag SET NOT NULL;"));
    let query = || TablePageQuery {
        database: &db,
        schema: Some("public"),
        table: "harbor_wide",
        filter_expression: None,
        sort_column: Some("tag"),
        sort_descending: true,
        offset: 0,
        page_size: 500,
        equality_filters: &[],
        cell_filters: &[],
        cursor: None,
    };
    let first = session.read_page(query(), false).unwrap();
    let count = first.results.rows.len();
    assert!((1..500).contains(&count));
    assert_eq!(first.next_offset, Some(count as u64));
    assert_eq!(first.results.row_keys.len(), count);
    assert_eq!(first.results.row_versions.len(), count);
    let cursor = first.cursor.unwrap();
    let next = session
        .read_page(
            TablePageQuery {
                offset: 999,
                cursor: Some(&cursor),
                ..query()
            },
            false,
        )
        .unwrap();
    assert!(next.next_offset.is_none());
    let ids = first
        .results
        .rows
        .iter()
        .chain(&next.results.rows)
        .map(|r| r[0].parse::<usize>().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        ids,
        (1..=500)
            .step_by(2)
            .chain((2..=500).step_by(2))
            .collect::<Vec<_>>()
    );
    let fallback = session
        .read_page(
            TablePageQuery {
                sort_column: Some("nullable"),
                offset: 2,
                cursor: Some(&cursor),
                page_size: 2,
                ..query()
            },
            false,
        )
        .unwrap();
    assert!(fallback.cursor.is_none());
    assert_eq!(fallback.results.rows[0][0], "498");
    success(&session, "ROLLBACK");
}
