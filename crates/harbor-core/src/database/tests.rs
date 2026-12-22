use super::*;
use super::{
    pagination::{contains_unsafe_filter_syntax, filter_table},
    results::{LimitedExport, run_query},
    values::{MAX_CELL_CHARS, truncate_chars},
};
use crate::{error::DatabaseError, table::metadata::load_metadata};
use mysql::OptsBuilder;
use mysql::{Value, consts::ColumnType};
use std::time::Duration;

#[test]
fn query_export_storage_limit_rejects_excess_without_writing_it() {
    use std::io::Write;
    let mut export = LimitedExport {
        file: tempfile::NamedTempFile::new().unwrap(),
        written: 0,
        limit: 4,
    };
    export.write_all(b"1234").unwrap();
    assert!(export.write_all(b"5").is_err());
    assert_eq!(std::fs::read(export.file.path()).unwrap(), b"1234");
}

#[test]
fn query_results_retain_full_csv_values() {
    use crate::test_support::{Server, query, select};
    let value = "7".repeat(200);
    let sent = value.clone();
    let server = Server::start(move |stream| {
        assert_eq!(query(stream), "SELECT long_value");
        select(stream, 1, &sent, false);
    });
    let mut connection = server.connect();
    let batch = run_query_batch(&mut connection, "SELECT long_value");
    assert!(batch.error.is_none());
    let data = std::fs::read_to_string(batch.exports[0].as_ref().unwrap().path()).unwrap();
    assert_eq!(data, format!("value\n{value}\n"));
    drop(connection);
    server.finish();
}

#[test]
fn query_export_keeps_rows_beyond_the_preview() {
    use crate::test_support::{Server, query, send};
    let server = Server::start(|stream| {
        assert_eq!(query(stream), "SELECT many");
        send(stream, 1, &[1]);
        let mut column = Vec::new();
        for part in ["def", "", "", "", "value", ""] {
            column.push(part.len() as u8);
            column.extend(part.as_bytes());
        }
        column.push(12);
        column.extend(63_u16.to_le_bytes());
        column.extend(20_u32.to_le_bytes());
        column.push(3);
        column.extend([0; 5]);
        send(stream, 2, &column);
        send(stream, 3, &[254, 0, 0, 2, 0]);
        for index in 0..501 {
            send(stream, (4 + index) as u8, &[1, b'1']);
        }
        send(stream, (4_u16 + 501) as u8, &[254, 0, 0, 2, 0]);
    });
    let mut connection = server.connect();
    let batch = run_query_batch(&mut connection, "SELECT many");
    assert!(batch.error.is_none(), "{:?}", batch.error);
    assert_eq!(batch.results[0].rows.len(), 500);
    assert!(batch.results[0].truncated);
    let data = std::fs::read_to_string(batch.exports[0].as_ref().unwrap().path()).unwrap();
    assert_eq!(data.lines().count(), 502);
    drop(connection);
    server.finish();
}

#[test]
#[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL or MariaDB database"]
fn batch_preserves_results_and_session_database_after_a_later_error() {
    let options = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
    let mut connection = Conn::new(options).unwrap();
    let batch = run_query_batch(
        &mut connection,
        "SELECT 1 AS first_result; USE information_schema; SELECT 2 AS second_result; SELECT * FROM harbor_missing_table",
    );
    assert!(batch.error.is_some());
    assert_eq!(batch.results.len(), 3, "{:?}", batch.error);
    assert_eq!(batch.results[0].rows[0][0], "1");
    assert_eq!(batch.results[2].rows[0][0], "2");
    let database: String = connection
        .query_first("SELECT DATABASE()")
        .unwrap()
        .unwrap();
    assert_eq!(database, "information_schema");
}

#[test]
fn batch_errors_after_the_first_result_are_propagated() {
    use crate::test_support::{Server, error, query, select};
    let server = Server::start(|stream| {
        assert_eq!(query(stream), "SELECT 1; SELECT * FROM missing");
        let sequence = select(stream, 1, "1", true);
        error(stream, sequence);
    });
    let mut connection = server.connect();
    let result = run_query(&mut connection, "SELECT 1; SELECT * FROM missing");
    assert!(
        result.is_err(),
        "a later statement error must fail the batch"
    );
    server.finish();
}

#[test]
fn batches_check_errors_after_empty_results_and_leave_the_session_usable() {
    use crate::test_support::{Server, error, ok, query, select};
    let server = Server::start(|stream| {
        assert_eq!(query(stream), "SET @x = 1; SELECT * FROM missing");
        ok(stream, 1, true);
        error(stream, 2);
        assert_eq!(query(stream), "SELECT 2; SELECT 3");
        let sequence = select(stream, 1, "2", true);
        select(stream, sequence, "3", false);
        assert_eq!(query(stream), "SELECT 4");
        select(stream, 1, "4", false);
    });
    let mut connection = server.connect();
    assert!(run_query(&mut connection, "SET @x = 1; SELECT * FROM missing").is_err());
    assert_eq!(
        run_query(&mut connection, "SELECT 2; SELECT 3")
            .unwrap()
            .rows,
        vec![vec!["2"]]
    );
    assert_eq!(
        run_query(&mut connection, "SELECT 4").unwrap().rows,
        vec![vec!["4"]]
    );
    server.finish();
}

#[test]
fn silent_servers_are_bounded_by_the_read_timeout() {
    use crate::test_support::{Server, query};
    let (release, waiting) = std::sync::mpsc::channel();
    let server = Server::start(move |stream| {
        assert_eq!(query(stream), "SELECT 1");
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    });
    let options = OptsBuilder::from_opts(server.options.clone())
        .read_timeout(Some(Duration::from_millis(50)));
    let mut connection = Conn::new(options).unwrap();
    let result = run_query(&mut connection, "SELECT 1");
    release.send(()).unwrap();
    assert!(
        result.is_err(),
        "the client must not wait for the server forever"
    );
    server.finish();
}

#[test]
#[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
fn isolated_grid_edits_do_not_commit_an_open_console_transaction() {
    let options = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
    let mut console = Conn::new(options.clone()).unwrap();
    let mut observer = Conn::new(options.clone()).unwrap();
    let database: String = console.query_first("SELECT DATABASE()").unwrap().unwrap();
    let table = format!("isolated_edits_{}", uuid::Uuid::new_v4().simple());
    let qualified = format!(
        "{}.{}",
        quote_identifier(&database),
        quote_identifier(&table)
    );
    console
        .query_drop(format!(
            "CREATE TABLE {qualified} (id INT PRIMARY KEY, value INT) ENGINE=InnoDB"
        ))
        .unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        console
            .query_drop(format!("INSERT INTO {qualified} VALUES (1, 10)"))
            .unwrap();
        let page = filter_table(&mut observer, &database, &table, None, None, false).unwrap();
        console.query_drop("BEGIN").unwrap();
        console
            .query_drop(format!("INSERT INTO {qualified} VALUES (2, 20)"))
            .unwrap();
        let request = TableChangeRequest {
            database: database.clone(),
            schema: None,
            table: table.clone(),
            primary_key_columns: page.primary_key_columns.clone(),
            inserts: vec![],
            changes: vec![RowChange {
                keys: page.row_keys[0].clone(),
                version: page.row_versions[0].clone(),
                delete: false,
                updates: vec![CellUpdate {
                    column: "value".into(),
                    value: Some("11".into()),
                }],
            }],
        };
        assert_eq!(
            crate::session::DatabaseSession::from_options(options)
                .unwrap()
                .apply_changes(&request)
                .unwrap(),
            1
        );
        let rows: Vec<(i32, i32)> = observer
            .query(format!("SELECT * FROM {qualified} ORDER BY id"))
            .unwrap();
        assert_eq!(
            rows,
            [(1, 11)],
            "the pending console insert must remain uncommitted"
        );
        console.query_drop("ROLLBACK").unwrap();
        let rows: Vec<(i32, i32)> = console
            .query(format!("SELECT * FROM {qualified} ORDER BY id"))
            .unwrap();
        assert_eq!(rows, [(1, 11)]);
    }));
    let _ = console.query_drop("ROLLBACK");
    observer
        .query_drop(format!("DROP TABLE {qualified}"))
        .unwrap();
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

#[test]
fn binary_metadata_does_not_make_numbers_or_dates_read_only() {
    use ColumnType::*;
    for kind in [
        MYSQL_TYPE_LONG,
        MYSQL_TYPE_LONGLONG,
        MYSQL_TYPE_NEWDECIMAL,
        MYSQL_TYPE_DOUBLE,
        MYSQL_TYPE_DATETIME,
        MYSQL_TYPE_DATE,
        MYSQL_TYPE_TIME,
        MYSQL_TYPE_JSON,
    ] {
        assert!(!is_binary_column(kind, 63), "{kind:?} must not be binary");
    }
    assert!(!is_binary_column(MYSQL_TYPE_VAR_STRING, 45));
    assert!(!is_binary_column(MYSQL_TYPE_BLOB, 45));
    for kind in [
        MYSQL_TYPE_VAR_STRING,
        MYSQL_TYPE_STRING,
        MYSQL_TYPE_BLOB,
        MYSQL_TYPE_BIT,
        MYSQL_TYPE_GEOMETRY,
        MYSQL_TYPE_VECTOR,
    ] {
        assert!(is_binary_column(kind, 63), "{kind:?} must remain binary");
    }
}

#[test]
#[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
fn indexed_cursor_preserves_composite_keys_filters_and_page_boundaries() {
    let options = mysql::Opts::from_url(&std::env::var("MYSQL_TEST_URL").unwrap()).unwrap();
    let mut conn = Conn::new(options).unwrap();
    let database: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
    let table = format!("cursor_{}", uuid::Uuid::new_v4().simple());
    let target = format!(
        "{}.{}",
        quote_identifier(&database),
        quote_identifier(&table)
    );
    conn.query_drop(format!("CREATE TABLE {target} (tenant BIGINT UNSIGNED NOT NULL, code VARCHAR(80) NOT NULL, label VARCHAR(20), PRIMARY KEY (tenant, code)) ENGINE=InnoDB")).unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let tenant = 18_446_744_073_709_551_600_u64;
        for code in ["a'", "Áb", "b", "c", "d"] {
            conn.exec_drop(
                format!("INSERT INTO {target} VALUES (?, ?, 'same')"),
                (tenant, code),
            )
            .unwrap();
        }
        let metadata = load_metadata(&mut conn, &database, &table).unwrap();
        let filter = [EqualityFilter {
            column: "tenant".into(),
            value: SqlValue::UInt(tenant.to_string()),
        }];
        let page = |offset, cursor| TablePageQuery {
            database: &database,
            schema: None,
            table: &table,
            filter_expression: None,
            sort_column: None,
            sort_descending: false,
            page_size: 2,
            offset,
            equality_filters: &filter,
            cell_filters: &[],
            cursor,
        };
        let (first, cursor) = read_table_page(&mut conn, &metadata, page(0, None)).unwrap();
        assert_eq!(
            first
                .rows
                .iter()
                .map(|row| row[1].as_str())
                .collect::<Vec<_>>(),
            ["a'", "Áb"]
        );
        let engine = crate::connection::DatabaseEngine::MySql;
        assert_eq!(
            first.sql_values(engine, &[0], 0).unwrap(),
            tenant.to_string()
        );
        assert!(
            first
                .sql_inserts(engine, &table, &metadata, &[0], false)
                .unwrap()
                .contains("'a'''")
        );
        let cells = [
            first.cell_filter(0, 1, FilterOp::Equal).unwrap(),
            first.cell_filter(0, 2, FilterOp::Contains).unwrap(),
        ];
        let mut filtered = page(0, None);
        filtered.cell_filters = &cells;
        let (one, _) = read_table_page(&mut conn, &metadata, filtered).unwrap();
        assert_eq!(one.rows, first.rows[..1]);
        let cursor = cursor.expect("indexed composite key should produce a cursor");
        let (second, cursor) =
            read_table_page(&mut conn, &metadata, page(999_999, Some(&cursor))).unwrap();
        assert_eq!(
            second
                .rows
                .iter()
                .map(|row| row[1].as_str())
                .collect::<Vec<_>>(),
            ["b", "c"]
        );
        let cursor = cursor.expect("second page should have a cursor");
        let (last, cursor) =
            read_table_page(&mut conn, &metadata, page(999_999, Some(&cursor))).unwrap();
        assert_eq!(last.rows[0][1], "d");
        assert!(!last.truncated && cursor.is_none());
        let mut unordered = page(0, None);
        unordered.sort_column = Some("label");
        assert!(
            read_table_page(&mut conn, &metadata, unordered)
                .unwrap()
                .1
                .is_none()
        );
        conn.exec_batch(
            format!("INSERT INTO {target} VALUES (?, ?, 'same')"),
            (0..500).map(|index| (tenant, format!("z{index:03}"))),
        )
        .unwrap();
        let mut full_page = page(0, None);
        full_page.page_size = 500;
        let (first, cursor) = read_table_page(&mut conn, &metadata, full_page).unwrap();
        assert_eq!(first.rows.len(), 500);
        assert!(first.truncated && cursor.is_some());
        conn.query_drop(format!(
            "ALTER TABLE {target} DROP PRIMARY KEY, ADD UNIQUE KEY unique_key (tenant, code)"
        ))
        .unwrap();
        conn.query_drop(format!("ALTER TABLE {target} DROP INDEX unique_key"))
            .unwrap();
        assert!(read_table_page(&mut conn, &metadata, page(0, None)).is_err());
    }));
    conn.query_drop(format!("DROP TABLE {target}")).unwrap();
    outcome.unwrap();
}

#[test]
#[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
fn paginated_tables_preserve_composite_foreign_key_values() {
    let url = std::env::var("MYSQL_TEST_URL").unwrap();
    let mut conn = Conn::new(mysql::Opts::from_url(&url).unwrap()).unwrap();
    let db: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
    let suffix = uuid::Uuid::new_v4().simple().to_string();
    let parent = format!("parent_{suffix}");
    let child = format!("child_{suffix}");
    let parent_sql = format!("{}.{}", quote_identifier(&db), quote_identifier(&parent));
    let child_sql = format!("{}.{}", quote_identifier(&db), quote_identifier(&child));
    conn.query_drop(format!("CREATE TABLE {parent_sql} (tenant BIGINT UNSIGNED, code VARCHAR(80), PRIMARY KEY (tenant, code)) ENGINE=InnoDB")).unwrap();
    conn.query_drop(format!("CREATE TABLE {child_sql} (id INT PRIMARY KEY, tenant BIGINT UNSIGNED, code VARCHAR(80), label VARCHAR(10), FOREIGN KEY (tenant, code) REFERENCES {parent_sql} (tenant, code)) ENGINE=InnoDB")).unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let tenant = 18_446_744_073_709_551_600_u64;
        let code = "quoted ' value; --";
        conn.exec_drop(
            format!("INSERT INTO {parent_sql} VALUES (?, ?)"),
            (tenant, code),
        )
        .unwrap();
        for id in 1..=5 {
            conn.exec_drop(
                format!("INSERT INTO {child_sql} VALUES (?, ?, ?, 'same')"),
                (id, tenant, code),
            )
            .unwrap();
        }
        let meta = load_metadata(&mut conn, &db, &child).unwrap();
        assert_eq!(meta.foreign_keys[0].columns, ["tenant", "code"]);
        assert_eq!(meta.foreign_keys[0].referenced_columns, ["tenant", "code"]);
        let first = filter_table_page(
            &mut conn,
            &db,
            &child,
            None,
            Some("label"),
            false,
            2,
            0,
            &[],
        )
        .unwrap();
        let second = filter_table_page(
            &mut conn,
            &db,
            &child,
            None,
            Some("label"),
            false,
            2,
            2,
            &[],
        )
        .unwrap();
        let last = filter_table_page(
            &mut conn,
            &db,
            &child,
            None,
            Some("label"),
            false,
            2,
            4,
            &[],
        )
        .unwrap();
        assert_eq!(
            first.rows.iter().map(|r| r[0].as_str()).collect::<Vec<_>>(),
            ["1", "2"]
        );
        assert_eq!(
            second
                .rows
                .iter()
                .map(|r| r[0].as_str())
                .collect::<Vec<_>>(),
            ["3", "4"]
        );
        assert_eq!(last.rows.len(), 1);
        assert!(first.truncated && second.truncated && !last.truncated);
        let filters = meta.foreign_keys[0]
            .columns
            .iter()
            .zip(&meta.foreign_keys[0].referenced_columns)
            .map(|(source, target)| EqualityFilter {
                column: target.clone(),
                value: first.foreign_key_values[0][source].clone(),
            })
            .collect::<Vec<_>>();
        let related =
            filter_table_page(&mut conn, &db, &parent, None, None, false, 100, 0, &filters)
                .unwrap();
        assert_eq!(related.rows.len(), 1);
        assert_eq!(related.rows[0][0], tenant.to_string());
        assert_eq!(related.rows[0][1], code);
        assert!(
            !first.binary_columns[1],
            "numeric foreign keys must be editable"
        );
        let request = TableChangeRequest {
            schema: None,
            inserts: Vec::new(),
            database: db.clone(),
            table: child.clone(),
            primary_key_columns: first.primary_key_columns.clone(),
            changes: vec![RowChange {
                keys: first.row_keys[0].clone(),
                version: first.row_versions[0].clone(),
                delete: false,
                updates: vec![CellUpdate {
                    column: "tenant".into(),
                    value: None,
                }],
            }],
        };
        assert_eq!(apply_table_changes(&mut conn, &request).unwrap(), 1);
        let updated = filter_table_page(
            &mut conn,
            &db,
            &child,
            Some("id = 1"),
            None,
            false,
            100,
            0,
            &[],
        )
        .unwrap();
        assert!(updated.null_cells[0][1]);
        assert!(filter_table_page(&mut conn, &db, &child, None, None, false, 0, 0, &[]).is_err());
        assert!(filter_table_page(&mut conn, &db, &child, None, None, false, 501, 0, &[]).is_err());
    }));
    conn.query_drop(format!("DROP TABLE {child_sql}")).unwrap();
    conn.query_drop(format!("DROP TABLE {parent_sql}")).unwrap();
    outcome.unwrap();
}

#[test]
#[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
fn table_edits_preserve_row_versions_and_detect_conflicts() {
    let url = std::env::var("MYSQL_TEST_URL").expect("set MYSQL_TEST_URL to a test database");
    let mut connection = Conn::new(mysql::Opts::from_url(&url).unwrap()).unwrap();
    let database: String = connection
        .query_first("SELECT DATABASE()")
        .unwrap()
        .unwrap();
    let table = format!("harbor_regression_{}", uuid::Uuid::new_v4().simple());
    let qualified = format!(
        "{}.{}",
        quote_identifier(&database),
        quote_identifier(&table)
    );
    connection
        .query_drop(format!(
            "CREATE TABLE {qualified} (id INT PRIMARY KEY, name VARCHAR(100), \
         created_at DATETIME(3), score DOUBLE) ENGINE=InnoDB"
        ))
        .unwrap();

    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        connection
            .query_drop(format!(
                "INSERT INTO {qualified} VALUES \
             (1, 'first', '2026-01-02 03:04:05.123456', 1.25), \
             (2, 'second', '2026-01-03 04:05:06.654321', 2.5)"
            ))
            .unwrap();
        let loaded =
            filter_table(&mut connection, &database, &table, None, Some("id"), false).unwrap();
        let mut request = TableChangeRequest {
            schema: None,
            inserts: Vec::new(),
            database: database.clone(),
            table: table.clone(),
            primary_key_columns: loaded.primary_key_columns.clone(),
            changes: vec![RowChange {
                keys: loaded.row_keys[0].clone(),
                version: loaded.row_versions[0].clone(),
                delete: false,
                updates: vec![CellUpdate {
                    column: "name".to_owned(),
                    value: Some("updated".to_owned()),
                }],
            }],
        };
        request.changes[0].updates[0] = CellUpdate {
            column: "score".into(),
            value: Some("not a number".into()),
        };
        assert!(preview_table_changes(&mut connection, &request).is_err());
        assert!(apply_table_changes(&mut connection, &request).is_err());
        request.changes[0].updates[0] = CellUpdate {
            column: "created_at".into(),
            value: Some("2026-01-02 03:04:05.123001".into()),
        };
        assert!(preview_table_changes(&mut connection, &request).is_err());
        request.changes[0].updates[0].value = Some("2026-01-02 03:04:05.123000".into());
        assert!(preview_table_changes(&mut connection, &request).is_ok());
        request.changes[0].updates[0] = CellUpdate {
            column: "name".into(),
            value: Some("updated".into()),
        };
        assert_eq!(
            preview_table_changes(&mut connection, &request)
                .unwrap()
                .len(),
            1
        );
        assert_eq!(apply_table_changes(&mut connection, &request).unwrap(), 1);
        let name: String = connection
            .query_first(format!("SELECT name FROM {qualified} WHERE id = 1"))
            .unwrap()
            .unwrap();
        assert_eq!(name, "updated");

        let refreshed =
            filter_table(&mut connection, &database, &table, None, Some("id"), false).unwrap();
        request.changes[0].version = refreshed.row_versions[0].clone();
        request.changes[0].updates[0].value = Some("must roll back".to_owned());
        request.changes.push(RowChange {
            keys: refreshed.row_keys[1].clone(),
            version: refreshed.row_versions[1].clone(),
            delete: true,
            updates: vec![],
        });
        connection
            .query_drop(format!(
                "UPDATE {qualified} SET name = 'external' WHERE id = 2"
            ))
            .unwrap();
        let error = apply_table_changes(&mut connection, &request).unwrap_err();
        assert!(matches!(error, DatabaseError::Conflict(_)), "{error}");
        let names: Vec<String> = connection
            .query(format!("SELECT name FROM {qualified} ORDER BY id"))
            .unwrap();
        assert_eq!(names, vec!["updated", "external"]);

        let refreshed =
            filter_table(&mut connection, &database, &table, None, Some("id"), false).unwrap();
        request.changes = vec![RowChange {
            keys: refreshed.row_keys[1].clone(),
            version: refreshed.row_versions[1].clone(),
            delete: true,
            updates: vec![],
        }];
        assert_eq!(apply_table_changes(&mut connection, &request).unwrap(), 1);
        let count: u64 = connection
            .query_first(format!("SELECT COUNT(*) FROM {qualified}"))
            .unwrap()
            .unwrap();
        assert_eq!(count, 1);
    }));
    connection
        .query_drop(format!("DROP TABLE {qualified}"))
        .unwrap();
    if let Err(error) = outcome {
        std::panic::resume_unwind(error);
    }
}

#[test]
fn quotes_mysql_identifiers() {
    assert_eq!(quote_identifier("order"), "`order`");
    assert_eq!(quote_identifier("a`b"), "`a``b`");
}

#[test]
fn show_create_table_quotes_both_identifiers() {
    assert_eq!(
        show_create_table_statement("my`db", "order`items"),
        "SHOW CREATE TABLE `my``db`.`order``items`"
    );
}

#[test]
fn filter_expression_allows_quoted_delimiters_but_rejects_comments_and_statements() {
    assert!(!contains_unsafe_filter_syntax("name = 'a;-- /* # b'"));
    assert!(!contains_unsafe_filter_syntax("name = `part;name`"));
    assert!(contains_unsafe_filter_syntax("id = 1; DROP TABLE users"));
    assert!(contains_unsafe_filter_syntax("id = 1 -- comment"));
    assert!(contains_unsafe_filter_syntax("id = 1 /* comment */"));
    assert!(contains_unsafe_filter_syntax(
        "name = 'x\\') ; DELETE FROM users; SELECT ('"
    ));
    assert!(contains_unsafe_filter_syntax("name = 'x\\' # comment"));
    for control in ['\u{0001}', '\u{001a}', '\u{007f}'] {
        assert!(contains_unsafe_filter_syntax(&format!(
            "id = 1 --{control} comment"
        )));
    }
}

#[test]
fn displays_null_and_binary_values() {
    assert_eq!(display_value(&Value::NULL, false), "NULL");
    assert_eq!(display_value(&Value::Bytes(vec![0, 255]), true), "0x00ff");
}

#[test]
fn truncates_long_cells_without_splitting_utf8() {
    let text = "é".repeat(MAX_CELL_CHARS + 4);
    let display = truncate_chars(&text, MAX_CELL_CHARS);
    assert_eq!(display.chars().count(), MAX_CELL_CHARS);
    assert!(display.ends_with("..."));
}

#[test]
fn preview_budget_spans_results_without_losing_exports_or_later_errors() {
    use crate::test_support::{Server, error, query, select};
    let server = Server::start(|stream| {
        assert_eq!(query(stream), "batch");
        let seq = select(stream, 1, &"a".repeat(200), true);
        let seq = select(stream, seq, &"b".repeat(200), true);
        error(stream, seq);
    });
    let mut conn = server.connect();
    let batch = results::run_with_budget(&mut conn, "batch", 600);
    assert_eq!(batch.results[0].rows.len(), 1);
    assert!(batch.results[1].rows.is_empty());
    assert!(batch.results[1].truncated);
    assert!(matches!(batch.error, Some(DatabaseError::MySql(_))));
    let data = std::fs::read_to_string(batch.exports[1].as_ref().unwrap().path()).unwrap();
    assert_eq!(data, format!("value\n{}\n", "b".repeat(200)));
    drop(conn);
    server.finish();
}

#[test]
#[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
fn byte_limited_pages_seek_after_the_last_retained_mysql_row() {
    let url = std::env::var("MYSQL_TEST_URL").unwrap();
    let mut conn = Conn::new(mysql::Opts::from_url(&url).unwrap()).unwrap();
    let db: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
    let table = format!("wide_{}", uuid::Uuid::new_v4().simple());
    let fields = (0..40).map(|i| format!(", c{i} TEXT")).collect::<String>();
    conn.query_drop(format!("CREATE TABLE {table}(id INT PRIMARY KEY{fields})"))
        .unwrap();
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let values = (1..=500)
            .map(|i| format!("({i}{})", ", REPEAT('x',500)".repeat(40)))
            .collect::<Vec<_>>();
        conn.query_drop(format!("INSERT INTO {table} VALUES {}", values.join(",")))
            .unwrap();
        let metadata = load_metadata(&mut conn, &db, &table).unwrap();
        let request = || TablePageQuery {
            database: &db,
            schema: None,
            table: &table,
            filter_expression: None,
            sort_column: None,
            sort_descending: false,
            page_size: 500,
            offset: 0,
            equality_filters: &[],
            cell_filters: &[],
            cursor: None,
        };
        let (first, cursor) = read_table_page(&mut conn, &metadata, request()).unwrap();
        assert!((1..500).contains(&first.rows.len()));
        assert!(first.truncated);
        let cursor = cursor.unwrap();
        let (second, _) = read_table_page(
            &mut conn,
            &metadata,
            TablePageQuery {
                offset: 999,
                cursor: Some(&cursor),
                ..request()
            },
        )
        .unwrap();
        assert!(!second.truncated);
        let ids = first
            .rows
            .iter()
            .chain(&second.rows)
            .map(|r| r[0].parse::<usize>().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(ids, (1..=500).collect::<Vec<_>>());
    }));
    conn.query_drop(format!("DROP TABLE {table}")).unwrap();
    outcome.unwrap();
}
