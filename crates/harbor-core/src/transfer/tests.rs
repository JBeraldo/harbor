use super::*;
use super::{export::spreadsheet_cell, import::copy_snapshot};
use crate::{sql::quote_identifier, table::row_ops::input_value};
use mysql::{Conn, Opts, TxOpts, Value, prelude::Queryable};
use sha2::{Digest, Sha256};
use std::{
    io::Read,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[test]
fn snapshot_copy_stops_when_cancelled_during_a_read() {
    struct CancellingReader<'a>(&'a AtomicBool);
    impl Read for CancellingReader<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
            buffer[0] = b'x';
            self.0.store(true, Ordering::Relaxed);
            Ok(1)
        }
    }

    let cancel = AtomicBool::new(false);
    let mut snapshot = Vec::new();
    let result = copy_snapshot(&mut CancellingReader(&cancel), &mut snapshot, &cancel).unwrap();
    assert!(result.is_none());
    assert!(snapshot.is_empty());
}

#[test]
fn snapshot_copy_hashes_the_bytes_it_writes() {
    let cancel = AtomicBool::new(false);
    let mut snapshot = Vec::new();
    let source = vec![b'x'; 150_000];
    let digest = copy_snapshot(&mut source.as_slice(), &mut snapshot, &cancel)
        .unwrap()
        .unwrap();
    assert_eq!(snapshot, source);
    assert_eq!(digest, crate::digest_hex(&Sha256::digest(&snapshot)));
}

#[test]
fn spreadsheet_protection_covers_formula_prefixes_and_whitespace() {
    for value in [
        "=1+1", "+SUM(A1)", "-1", "@SUM(A1)", "  =1", "\ttext", "＝1",
    ] {
        assert_eq!(spreadsheet_cell(value), format!("'{value}"));
    }
    assert_eq!(spreadsheet_cell("ordinary"), "ordinary");
}

#[test]
fn csv_null_escape_binary_and_quoted_fields_are_distinct() {
    use mysql::consts::ColumnType;
    assert_eq!(
        csv_value(&Value::NULL, false, ColumnType::MYSQL_TYPE_STRING).unwrap(),
        "\\N"
    );
    assert_eq!(
        csv_value(
            &Value::Bytes(b"\\N".to_vec()),
            false,
            ColumnType::MYSQL_TYPE_STRING
        )
        .unwrap(),
        "\\\\N"
    );
    assert_eq!(
        csv_value(
            &Value::Bytes(vec![0, 255]),
            true,
            ColumnType::MYSQL_TYPE_BLOB
        )
        .unwrap(),
        "0x00FF"
    );
    let file = tempfile::NamedTempFile::with_suffix(".csv").unwrap();
    std::fs::write(
        file.path(),
        "name,note\r\n\"quoted, name\",\"two\nlines\"\r\n",
    )
    .unwrap();
    let preview = preview_csv(file.path()).unwrap();
    assert_eq!(preview.total_rows, 1);
    assert_eq!(preview.rows[0], ["quoted, name", "two\nlines"]);
}

#[test]
fn csv_preserves_midnight_datetime_and_timestamp() {
    use mysql::consts::ColumnType;
    let value = Value::Date(2026, 12, 10, 0, 0, 0, 0);
    for kind in [
        ColumnType::MYSQL_TYPE_DATETIME,
        ColumnType::MYSQL_TYPE_TIMESTAMP,
    ] {
        let text = csv_value(&value, false, kind).unwrap();
        assert_eq!(text, "2026-12-10 00:00:00");
        let column = crate::table::metadata::ColumnInfo {
            name: "created".into(),
            column_type: "datetime".into(),
            nullable: false,
            default_value: None,
            extra: String::new(),
        };
        assert!(input_value(&column, Some(&text)).is_ok());
    }
    assert_eq!(
        csv_value(&value, false, ColumnType::MYSQL_TYPE_DATE).unwrap(),
        "2026-12-10"
    );
}

#[test]
fn task_slots_isolate_cancellation_and_release_on_completion() {
    let tasks = Arc::new(Tasks::default());
    let job = tasks.begin("first".into()).unwrap();
    assert!(tasks.begin("second".into()).is_err());
    tasks.cancel("unknown");
    assert!(!job.cancellation().load(Ordering::Relaxed));
    tasks.cancel("first");
    assert!(job.cancellation().load(Ordering::Relaxed));
    assert!(matches!(
        job.attach(Box::new(|| panic!("cancelled before attachment"))),
        Err(crate::error::DatabaseError::Cancelled)
    ));
    drop(job);
    assert!(tasks.begin("next".into()).is_ok());
}

#[test]
#[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
fn csv_transfers_preserve_full_data_and_report_partial_commits() {
    let opts = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
    let mut conn = Conn::new(opts).unwrap();
    let db: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let source = format!("csv_source_{suffix}");
    let destination = format!("csv_destination_{suffix}");
    let target = format!("{}.{}", quote_identifier(&db), quote_identifier(&source));
    let imported = format!(
        "{}.{}",
        quote_identifier(&db),
        quote_identifier(&destination)
    );
    conn.query_drop(format!("CREATE TABLE {target} (id BIGINT UNSIGNED PRIMARY KEY AUTO_INCREMENT, name LONGTEXT NOT NULL, nullable_value TEXT, amount DECIMAL(25,6), payload VARBINARY(20), created DATETIME(6)) ENGINE=InnoDB")).unwrap();
    conn.query_drop(format!("CREATE TABLE {imported} LIKE {target}"))
        .unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let text = format!("multi,\nquote\" {}", "α".repeat(800));
        let mut tx = conn.start_transaction(TxOpts::default()).unwrap();
        tx.exec_batch(format!("INSERT INTO {target} (name, nullable_value, amount, payload, created) VALUES (?, ?, ?, ?, '2026-01-02 03:04:05.123456')"), (0..505).map(|i| (text.clone(), if i == 0 { Some("\\N") } else { None }, "1234567890123456789.123456", vec![0u8,255,44]))).unwrap();
        tx.commit().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("full.csv");
        let cancel = AtomicBool::new(false);
        let export = ExportRequest {
            database: db.clone(),
            schema: None,
            table: source.clone(),
            path: path.to_string_lossy().into_owned(),
            filter: "".into(),
            sort_column: Some("id".into()),
            sort_descending: false,
            equality_filters: vec![],
            cell_filters: vec![],
            spreadsheet_safe: false,
        };
        assert_eq!(
            export_table(&mut conn, &export, &cancel, |_| {})
                .unwrap()
                .rows,
            505
        );
        let preview = preview_csv(&path).unwrap();
        assert_eq!(preview.total_rows, 505);
        assert_eq!(preview.rows.len(), 20);
        conn.query_drop("SET @harbor_export_id = 1").unwrap();
        let filtered = ExportRequest {
            database: db.clone(),
            schema: None,
            table: source.clone(),
            path: dir
                .path()
                .join("filtered.csv")
                .to_string_lossy()
                .into_owned(),
            filter: "id = @harbor_export_id".into(),
            sort_column: None,
            sort_descending: false,
            equality_filters: vec![],
            cell_filters: vec![],
            spreadsheet_safe: false,
        };
        assert_eq!(
            export_table(&mut conn, &filtered, &cancel, |_| {})
                .unwrap()
                .rows,
            1
        );
        let request = ImportRequest {
            database: db.clone(),
            schema: None,
            table: destination.clone(),
            path: export.path.clone(),
            fingerprint: preview.fingerprint,
            mappings: preview
                .headers
                .iter()
                .map(|name| Some(name.clone()))
                .collect(),
            null_marker: "\\N".into(),
            batch_size: 100,
        };
        let executions = |conn: &mut Conn| -> u64 {
            let (_, count): (String, u64) = conn
                .query_first("SHOW SESSION STATUS LIKE 'Com_stmt_execute'")
                .unwrap()
                .unwrap();
            count
        };
        let before_import = executions(&mut conn);
        assert_eq!(
            import_csv(&mut conn, &request, &cancel, |_| {})
                .unwrap()
                .rows,
            505
        );
        assert!(executions(&mut conn) - before_import < 50);
        let copied: (String, String, String, String, String) = conn.query_first(format!("SELECT name, nullable_value, CAST(amount AS CHAR), HEX(payload), DATE_FORMAT(created, '%Y-%m-%d %H:%i:%s.%f') FROM {imported} WHERE id = 1")).unwrap().unwrap();
        assert_eq!(
            copied,
            (
                text,
                "\\N".into(),
                "1234567890123456789.123456".into(),
                "00FF2C".into(),
                "2026-01-02 03:04:05.123456".into()
            )
        );
        let nulls: u64 = conn
            .query_first(format!(
                "SELECT COUNT(*) FROM {imported} WHERE nullable_value IS NULL"
            ))
            .unwrap()
            .unwrap();
        assert_eq!(nulls, 504);
        conn.query_drop(format!("TRUNCATE {imported}")).unwrap();
        let partial = import_csv(&mut conn, &request, &cancel, |progress| {
            if progress.phase == "Importing" && progress.rows >= 100 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
        assert!(partial.cancelled);
        assert_eq!(partial.rows, 100);
        cancel.store(false, Ordering::Relaxed);
        let count: u64 = conn
            .query_first(format!("SELECT COUNT(*) FROM {imported}"))
            .unwrap()
            .unwrap();
        assert_eq!(count, 100);
        std::fs::write(&path, "existing destination").unwrap();
        let cancelled = export_table(&mut conn, &export, &cancel, |p| {
            if p.rows >= 100 {
                cancel.store(true, Ordering::Relaxed);
            }
        })
        .unwrap();
        assert!(cancelled.cancelled);
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "existing destination"
        );
        cancel.store(false, Ordering::Relaxed);
        conn.query_drop(format!("TRUNCATE {imported}")).unwrap();
        std::fs::write(&path, "id,name\n1,one\n2,two\n3,three\n3,duplicate\n").unwrap();
        let preview = preview_csv(&path).unwrap();
        let mut request = ImportRequest {
            database: db.clone(),
            schema: None,
            table: destination.clone(),
            path: export.path.clone(),
            fingerprint: preview.fingerprint,
            mappings: vec![Some("id".into()), Some("name".into())],
            null_marker: "\\N".into(),
            batch_size: 2,
        };
        let failed = import_csv(&mut conn, &request, &cancel, |_| {}).unwrap();
        assert_eq!(failed.rows, 2);
        assert!(failed.error.is_some());
        let ids: Vec<u64> = conn
            .query(format!("SELECT id FROM {imported} ORDER BY id"))
            .unwrap();
        assert_eq!(ids, [1, 2]);
        conn.query_drop(format!("TRUNCATE {imported}")).unwrap();
        std::fs::write(&path, "id,name\n1,valid\nnot-an-int,invalid\n").unwrap();
        request.fingerprint = preview_csv(&path).unwrap().fingerprint;
        assert!(import_csv(&mut conn, &request, &cancel, |_| {}).is_err());
        let count: u64 = conn
            .query_first(format!("SELECT COUNT(*) FROM {imported}"))
            .unwrap()
            .unwrap();
        assert_eq!(count, 0);
        conn.query_drop("SET SESSION sql_mode = ''").unwrap();
        std::fs::write(
            &path,
            format!(
                "id,name,payload\n1,valid,0xAA\n2,warning,0x{}\n",
                "AB".repeat(30)
            ),
        )
        .unwrap();
        request.fingerprint = preview_csv(&path).unwrap().fingerprint;
        request.mappings = vec![
            Some("id".into()),
            Some("name".into()),
            Some("payload".into()),
        ];
        let warning = import_csv(&mut conn, &request, &cancel, |_| {}).unwrap();
        assert_eq!(warning.rows, 0);
        assert!(warning.error.unwrap().contains("warning"));
        assert_eq!(
            conn.query_first::<u64, _>(format!("SELECT COUNT(*) FROM {imported}"))
                .unwrap(),
            Some(0)
        );
    }));
    conn.query_drop(format!("DROP TABLE {imported}")).unwrap();
    conn.query_drop(format!("DROP TABLE {target}")).unwrap();
    result.unwrap();
}

#[test]
#[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL or MariaDB database"]
fn csv_rolls_back_all_statements_in_a_split_batch() {
    let options = Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
    let mut conn = Conn::new(options).unwrap();
    let database: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
    let table = format!("csv_wide_{}", uuid::Uuid::new_v4().simple());
    let target = format!(
        "{}.{}",
        quote_identifier(&database),
        quote_identifier(&table)
    );
    let names: Vec<String> = std::iter::once("id".into())
        .chain((1..70).map(|index| format!("col_{index}")))
        .collect();
    let definitions = names[1..]
        .iter()
        .map(|name| format!("{} INT NOT NULL", quote_identifier(name)))
        .collect::<Vec<_>>()
        .join(", ");
    conn.query_drop(format!(
        "CREATE TABLE {target} (id INT PRIMARY KEY, {definitions}) ENGINE=InnoDB"
    ))
    .unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("wide.csv");
        let mut writer = csv::Writer::from_path(&path).unwrap();
        writer.write_record(&names).unwrap();
        for index in 1..=1000 {
            let mut row = vec!["1".to_owned(); names.len()];
            row[0] = if index == 1000 {
                "1".into()
            } else {
                index.to_string()
            };
            writer.write_record(row).unwrap();
        }
        writer.flush().unwrap();
        drop(writer);
        let request = ImportRequest {
            database: database.clone(),
            schema: None,
            table: table.clone(),
            path: path.to_string_lossy().into_owned(),
            fingerprint: preview_csv(&path).unwrap().fingerprint,
            mappings: names.iter().cloned().map(Some).collect(),
            null_marker: "\\N".into(),
            batch_size: 1000,
        };
        let outcome = import_csv(&mut conn, &request, &AtomicBool::new(false), |_| {}).unwrap();
        assert_eq!(outcome.rows, 0);
        assert!(outcome.error.is_some());
        assert_eq!(
            conn.query_first::<u64, _>(format!("SELECT COUNT(*) FROM {target}"))
                .unwrap(),
            Some(0)
        );
    }));
    conn.query_drop(format!("DROP TABLE {target}")).unwrap();
    result.unwrap();
}
