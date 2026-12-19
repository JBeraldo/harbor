use super::*;

fn memory() -> ConnectionProfile {
    ConnectionProfile::sqlite("test".into(), "Test".into(), ":memory:".into())
}

#[test]
fn sqlite_query_policy() -> Result<(), DatabaseError> {
    let (driver, _) = open(&memory())?;
    super::super::tests::check_query_policy(
        &driver,
        "SELECT 1",
        "CREATE TABLE t(x)",
        "SELECT 1; DELETE FROM t",
    );
    for sql in [
        "WITH t(a) AS (VALUES (1)) SELECT a FROM t",
        "EXPLAIN QUERY PLAN SELECT 1",
        "SELECT ';' AS [a;b] --no space\n; /* ok */",
        "SELECT 'it''s fine'",
        "SELECT replace('a', 'a', 'b')",
    ] {
        assert!(driver.read_only_query(sql), "{sql}");
    }
    for sql in [
        "WITH t AS (SELECT 1) DELETE FROM items RETURNING *",
        "SELECT 'x\\'; DROP TABLE items; -- '",
        "SELECT 1 --'\n; DROP TABLE items; -- '",
        "SELECT 1; PRAGMA query_only=OFF",
        "SELECT 1; SELECT 2",
        "ATTACH ':memory:' AS db",
        "PRAGMA journal_mode=WAL",
        "BEGIN",
        "SELECT load_extension('test')",
        "SELECT [load_extension]('test')",
        "WITH t AS (SELECT 1) REPLACE INTO items SELECT * FROM t",
    ] {
        assert!(!driver.read_only_query(sql), "{sql}");
        assert!(!driver.preserves_schema(sql), "{sql}");
    }
    Ok(())
}

#[test]
fn memory_session_keeps_startup_state_and_transactional_schema() -> Result<(), DatabaseError> {
    let mut profile = memory();
    profile.init_sql = "CREATE TABLE t(id INTEGER PRIMARY KEY); INSERT INTO t VALUES (1);".into();
    let session = Arc::new(connect(profile)?.0);
    let job = || session.begin_query("q".into());
    assert_eq!(session.completions("main")?["t"], ["id"]);
    job()?.transaction(TransactionCommand::Begin)?;
    assert_eq!(session.transaction().active, Some(true));
    assert_eq!(session.transaction().autocommit, Some(false));
    let response = job()?
        .execute("ALTER TABLE t ADD COLUMN x; INSERT INTO t VALUES(2, 'a'); SELECT * FROM t")?;
    assert_eq!(response.batch.results[2].rows[1], ["2", "a"]);
    assert_eq!(session.completions("main")?["t"], ["id", "x"]);
    job()?.transaction(TransactionCommand::Rollback)?;
    assert_eq!(session.completions("main")?["t"], ["id"]);
    assert_eq!(session.transaction().active, Some(false));
    assert_eq!(session.transaction().autocommit, Some(true));
    assert_eq!(
        job()?.execute("SELECT * FROM t")?.batch.results[0].rows,
        [["1"]]
    );
    job()?.transaction(TransactionCommand::Begin)?;
    job()?.execute("CREATE TABLE other(x)")?;
    job()?.transaction(TransactionCommand::Commit)?;
    assert_eq!(session.select_database("main")?, ["other", "t"]);
    assert!(session.select_database("temp").is_err());
    assert_ne!(
        session.recovery_target(),
        connect(memory())?.0.recovery_target()
    );
    Ok(())
}

#[test]
fn read_only_is_enforced_by_sqlite_and_missing_files_are_not_created() -> Result<(), DatabaseError>
{
    let dir = tempfile::tempdir()?;
    let mut profile = memory();
    profile.read_only = true;
    let (_, conn) = open(&profile)?;
    assert!(conn.execute("CREATE TABLE t(x)", []).is_err());
    profile.sqlite_path = dir.path().join("test.db").to_str().unwrap().into();
    assert!(open(&profile).is_err());
    assert!(!Path::new(&profile.sqlite_path).exists());
    std::fs::write(&profile.sqlite_path, b"not a sqlite database")?;
    assert!(open(&profile).is_err());
    assert_eq!(
        std::fs::read(&profile.sqlite_path)?,
        b"not a sqlite database"
    );
    Ok(())
}

#[test]
fn rejects_ambiguous_file_settings_and_protected_startup_sql() {
    let mut profile = memory();
    for path in ["", "relative.db", "file:test.db?mode=memory", "/bad\0path"] {
        profile.sqlite_path = path.into();
        assert!(profile.validate_connection_settings().is_err());
    }
    profile = memory();
    profile.production = true;
    profile.init_sql = "CREATE TABLE t(x)".into();
    assert!(profile.validate_connection_settings().is_err());
}

#[test]
fn native_batch_handles_triggers_and_preserves_result_boundaries() -> Result<(), DatabaseError> {
    let mut live = Live::in_memory()?;
    let batch = live.execute(
        "CREATE TABLE t(x);
         CREATE TRIGGER add_more AFTER INSERT ON t BEGIN
           INSERT INTO t VALUES ('a;b'); INSERT INTO t VALUES (NULL);
         END;
         INSERT INTO t VALUES (1) RETURNING x;
         SELECT * FROM t;
         SELECT 1.25, X'00AB', NULL, 'NULL';",
        8192,
    );
    assert!(batch.error.is_none(), "{:?}", batch.error);
    assert_eq!(batch.results[2].affected_rows, 1);
    assert_eq!(batch.results[3].affected_rows, 0);
    assert_eq!(batch.results[3].rows, [["1"], ["a;b"], ["NULL"]]);
    let result = &batch.results[4];
    assert_eq!(result.rows[0], ["1.25", "0x00ab", "NULL", "NULL"]);
    assert_eq!(result.null_cells[0], [false, false, true, false]);
    assert_eq!(result.binary_columns, [false, true, false, false]);
    let batch = live.execute(&("SELECT 1;".repeat(22) + "SELECT * FROM missing"), 0);
    assert!(batch.error.is_some());
    assert_eq!(batch.omitted_results, 2);
    assert_eq!(batch.results.len(), 20);
    assert_eq!(batch.exports.len(), 20);
    Ok(())
}

#[test]
fn preview_limits_do_not_truncate_the_cached_csv() -> Result<(), DatabaseError> {
    let mut live = Live::in_memory()?;
    let batch = live.execute(
        r"SELECT printf('%0600d', 0) AS large, zeroblob(500), NULL, '\N';
          SELECT 1;",
        8192,
    );
    assert!(batch.error.is_none());
    assert_eq!(
        batch.results[0].truncated_cells[0],
        [true, true, false, false]
    );
    let small = live.execute("SELECT 1; SELECT 2", 320);
    assert_eq!(small.results[0].rows, [["1"]]);
    assert!(small.results[1].truncated);
    let path = batch.exports[0].as_ref().unwrap().path();
    let record = csv::Reader::from_path(path)
        .unwrap()
        .records()
        .next()
        .unwrap()
        .unwrap();
    assert_eq!(record[0].len(), 600);
    assert_eq!(record[1].len(), 1002);
    assert_eq!(&record[2], r"\N");
    assert_eq!(&record[3], r"\\N");
    let batch = live.execute("WITH RECURSIVE t(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM t WHERE x<510) SELECT x FROM t", 1_000_000);
    assert_eq!(batch.results[0].rows.len(), 500);
    assert!(batch.results[0].truncated);
    assert_eq!(
        csv::Reader::from_path(batch.exports[0].as_ref().unwrap().path())
            .unwrap()
            .records()
            .count(),
        510
    );
    Ok(())
}

#[test]
fn cancellation_interrupts_running_sql_and_keeps_connection_usable() -> Result<(), DatabaseError> {
    let (driver, mut conn) = open(&memory())?;
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    conn.progress_handler(
        1000,
        Some(move || {
            let _ = send.try_send(());
            false
        }),
    )?;
    let live = Live::new(conn, driver.timeout);
    let session = Arc::new(DatabaseSession::new(driver, live));
    let job = session.begin_query("long".into())?;
    let worker = std::thread::spawn(move || {
        job.execute(
            "WITH RECURSIVE t(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM t)
         SELECT sum(n) FROM t; CREATE TABLE should_not_run(x)",
        )
    });
    receive.recv_timeout(Duration::from_secs(3)).unwrap();
    session.cancel_query("long")?;
    let response = worker.join().unwrap()?;
    assert!(matches!(
        response.batch.error,
        Some(DatabaseError::Cancelled)
    ));
    assert!(session.list_tables("main")?.is_empty());
    let next = session.begin_query("next".into())?.execute("SELECT 42")?;
    assert_eq!(next.batch.results[0].rows[0], ["42"]);
    Ok(())
}

#[test]
fn sqlite_grid_and_native_backup_round_trip() -> Result<(), DatabaseError> {
    let profile = ConnectionProfile::sqlite("local".into(), "Local".into(), ":memory:".into());
    let session = Arc::new(connect(profile)?.0);
    let run = |sql: &str| -> Result<(), DatabaseError> {
        let batch = session.begin_query("setup".into())?.execute(sql)?.batch;
        if let Some(e) = batch.error {
            return Err(e);
        }
        Ok(())
    };
    run(
        "CREATE TABLE items(id INTEGER PRIMARY KEY,body TEXT CHECK(body <> 'bad')); INSERT INTO items(body) VALUES(replace(hex(zeroblob(300)), '0','a'));",
    )?;
    super::super::tests::exercise_grid(&session, "main", None)?;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("backup.sqlite");
    run("CREATE TABLE payload(data BLOB); INSERT INTO payload VALUES(zeroblob(8388608))")?;
    session.backup_database("main", &file, &BackupOptions::default())?;
    run("BEGIN; DROP TABLE items; DROP TABLE payload;")?;
    assert!(
        session
            .backup_database("main", &file, &BackupOptions::default())
            .is_err()
    );
    assert!(session.database_file("main", &file, true).is_err());
    run("COMMIT")?;
    session.database_file("main", &file, true)?;
    run("CREATE TEMP TABLE verified(ok INTEGER CHECK(ok = 1));
         INSERT INTO verified SELECT count(*) FROM payload WHERE data = zeroblob(8388608);
         DROP TABLE payload;")?;
    assert_eq!(session.explorer_catalog("main")?.tables, ["items"]);
    let bad = dir.path().join("bad.sqlite");
    std::fs::write(&bad, [0xff; 512])?;
    assert!(session.database_file("main", &bad, true).is_err());
    run("SELECT * FROM items")?;
    Ok(())
}
