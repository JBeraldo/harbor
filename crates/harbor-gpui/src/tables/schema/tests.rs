use super::*;

#[test]
fn postgres_templates_quote_the_schema_and_skip_identity_columns() {
    use harbor_core::table::metadata::ColumnInfo;
    let spec = TableSpec {
        database: "app".into(),
        schema: Some("a.b".into()),
        table: "t".into(),
        ..Default::default()
    };
    let mut meta = TableMetadata::default();
    for (name, extra) in [
        ("id", "GENERATED ALWAYS AS IDENTITY"),
        ("a\"b", ""),
        ("other", ""),
    ] {
        meta.columns.push(ColumnInfo {
            name: name.into(),
            extra: extra.into(),
            nullable: false,
            column_type: "integer".into(),
            default_value: None,
        });
    }
    let sql = template(DatabaseEngine::Postgres, target(&spec), &meta, true);
    assert!(sql.ends_with("INSERT INTO \"a.b\".\"t\" (\"a\"\"b\", \"other\")\nVALUES ($1, $2);"));
    assert!(
        template(DatabaseEngine::Postgres, target(&spec), &meta, false)
            .starts_with("SELECT \"id\"")
    );
}

#[test]
fn schema_indexes_use_dialect_qualification() {
    let spec = TableSpec {
        database: "main".into(),
        table: "items".into(),
        ..Default::default()
    };
    let fields = BTreeMap::from([
        ("Type", "INDEX".into()),
        ("Name", "i".into()),
        ("Columns", "a,b".into()),
    ]);
    assert_eq!(
        schema_sql(
            DatabaseEngine::Sqlite,
            target(&spec),
            Section::Indexes,
            &fields
        )
        .unwrap(),
        r#"CREATE INDEX "main"."i" ON "items" ("a", "b");"#
    );
    assert_eq!(
        schema_sql(
            DatabaseEngine::Postgres,
            target(&spec),
            Section::Indexes,
            &fields
        )
        .unwrap(),
        r#"CREATE INDEX "i" ON "main"."items" ("a", "b");"#
    );
}

#[test]
fn option_numbers_are_lossless_and_tokens_are_validated() {
    let mut form = BTreeMap::from([("Next auto-increment", "18446744073709551615".into())]);
    assert_eq!(
        schema_sql(
            DatabaseEngine::MySql,
            target(&TableSpec::default()),
            Section::Options,
            &form
        )
        .unwrap(),
        "ALTER TABLE ``.``\n  AUTO_INCREMENT = 18446744073709551615;"
    );
    form.insert("Engine", "x; DROP".into());
    assert!(
        schema_sql(
            DatabaseEngine::MySql,
            target(&TableSpec::default()),
            Section::Options,
            &form
        )
        .is_err()
    );
}
#[test]
fn index_names_and_columns_are_quoted() {
    let form = BTreeMap::from([
        ("Type", "UNIQUE INDEX".into()),
        ("Name", "idx`name".into()),
        ("Columns", "a, first name".into()),
    ]);
    assert_eq!(
        schema_sql(
            DatabaseEngine::MySql,
            target(&TableSpec::default()),
            Section::Indexes,
            &form
        )
        .unwrap(),
        "ALTER TABLE ``.``\n  ADD UNIQUE INDEX `idx``name` (`a`, `first name`);"
    );
}
#[test]
fn foreign_keys_require_matching_arity() {
    let form = BTreeMap::from([
        ("Columns", "a,b".into()),
        ("Referenced columns", "c".into()),
    ]);
    assert!(
        schema_sql(
            DatabaseEngine::MySql,
            target(&TableSpec::default()),
            Section::ForeignKeys,
            &form
        )
        .unwrap_err()
        .contains("must match")
    );
}
