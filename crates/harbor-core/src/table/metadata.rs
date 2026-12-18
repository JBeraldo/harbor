use crate::error::DatabaseError;
use crate::sql::quote_identifier;
use mysql::prelude::Queryable;
use mysql::{Conn, Params, Row};
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ColumnInfo {
    pub name: String,
    pub column_type: String,
    pub nullable: bool,
    pub default_value: Option<String>,
    pub extra: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexInfo {
    pub name: String,
    pub unique: bool,
    pub columns: Vec<String>,
    #[serde(skip)]
    pub(crate) directions: Vec<Option<bool>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForeignKey {
    pub name: String,
    pub columns: Vec<String>,
    pub referenced_database: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub referenced_schema: Option<String>,
    pub referenced_table: String,
    pub referenced_columns: Vec<String>,
}

impl ForeignKey {
    pub fn referenced_qualifier(&self) -> &str {
        self.referenced_schema
            .as_deref()
            .unwrap_or(&self.referenced_database)
    }
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableMetadata {
    pub columns: Vec<ColumnInfo>,
    pub indexes: Vec<IndexInfo>,
    pub foreign_keys: Vec<ForeignKey>,
}

#[derive(Default)]
pub(crate) struct TableMetadataCache {
    // Browsing adjacent pages usually touches one table. Keep its snapshot briefly
    // so external DDL is picked up without retaining metadata for every open tab.
    recent: Option<(String, String, Instant, TableMetadata)>,
}

impl TableMetadataCache {
    pub fn get(
        &mut self,
        conn: &mut Conn,
        database: &str,
        table: &str,
        refresh: bool,
    ) -> Result<&TableMetadata, DatabaseError> {
        let reload = refresh
            || self.recent.as_ref().is_none_or(|(db, name, loaded, _)| {
                db != database || name != table || loaded.elapsed() >= Duration::from_secs(30)
            });
        if reload {
            self.clear();
            let metadata = load_metadata(conn, database, table)?;
            self.recent = Some((
                database.to_owned(),
                table.to_owned(),
                Instant::now(),
                metadata,
            ));
        }
        self.recent
            .as_ref()
            .map(|(_, _, _, metadata)| metadata)
            .ok_or_else(|| "Table metadata is unavailable".into())
    }

    pub fn clear(&mut self) {
        self.recent = None;
    }
}

pub(crate) fn load_metadata(
    conn: &mut Conn,
    database: &str,
    table: &str,
) -> Result<TableMetadata, DatabaseError> {
    let mut tables = load_tables_metadata(conn, database, Some(table))?;
    tables
        .remove(table)
        .or_else(|| tables.into_values().next())
        .ok_or_else(|| "Table no longer exists or is not accessible".into())
}

pub(crate) fn load_schema_metadata(
    conn: &mut Conn,
    database: &str,
) -> Result<BTreeMap<String, TableMetadata>, DatabaseError> {
    load_tables_metadata(conn, database, None)
}

fn load_tables_metadata(
    conn: &mut Conn,
    database: &str,
    table: Option<&str>,
) -> Result<BTreeMap<String, TableMetadata>, DatabaseError> {
    let (params, table_filter): (Params, _) = match table {
        Some(table) => ((database, table).into(), " AND TABLE_NAME = ?"),
        None => ((database,).into(), ""),
    };
    let column_filter = if table.is_some() {
        table_filter
    } else {
        " AND EXISTS (SELECT 1 FROM information_schema.TABLES AS t \
          WHERE t.TABLE_SCHEMA = c.TABLE_SCHEMA AND t.TABLE_NAME = c.TABLE_NAME \
          AND t.TABLE_TYPE = 'BASE TABLE')"
    };
    let column_rows = conn.exec_map(
        format!(
            "SELECT TABLE_NAME, COLUMN_NAME, COLUMN_TYPE, IS_NULLABLE, COLUMN_DEFAULT, EXTRA, \
                        VERSION() LIKE '%MariaDB%' \
                 FROM information_schema.COLUMNS AS c WHERE TABLE_SCHEMA = ?{column_filter} \
                 ORDER BY TABLE_NAME, ORDINAL_POSITION"
        ),
        &params,
        |(table, name, column_type, nullable, default_value, extra, mariadb): (
            String,
            String,
            String,
            String,
            Option<String>,
            String,
            bool,
        )| {
            (
                table,
                ColumnInfo {
                    name,
                    column_type,
                    nullable: nullable == "YES",
                    default_value,
                    extra,
                },
                mariadb,
            )
        },
    )?;
    let mut tables = BTreeMap::<String, TableMetadata>::new();
    let mut has_mariadb_longtext = false;
    for (table, column, mariadb) in column_rows {
        has_mariadb_longtext |= mariadb && column.column_type == "longtext";
        tables.entry(table).or_default().columns.push(column);
    }
    if tables.is_empty() {
        return Ok(tables);
    }
    if has_mariadb_longtext {
        // MariaDB stores JSON as LONGTEXT with a column-level JSON_VALID check.
        let checks: Vec<(String, String, String)> = conn
            .exec(
                format!(
                    "SELECT TABLE_NAME, CONSTRAINT_NAME, CHECK_CLAUSE \
                     FROM information_schema.CHECK_CONSTRAINTS WHERE CONSTRAINT_SCHEMA = ?{table_filter} \
                     AND LEVEL = 'Column'"
                ),
                &params,
            )?;
        for (table, name, clause) in checks {
            if is_json_check(&clause, &name)
                && let Some(metadata) = tables.get_mut(&table)
                && let Some(column) = metadata
                    .columns
                    .iter_mut()
                    .find(|column| column.name == name && column.column_type == "longtext")
            {
                column.column_type = "json".into();
            }
        }
    }

    let index_rows: Vec<Row> = conn
        .exec(
            format!(
                "SELECT TABLE_NAME, INDEX_NAME, NON_UNIQUE, COLUMN_NAME, INDEX_TYPE, COLLATION, SUB_PART \
                 FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ?{table_filter} \
                 ORDER BY TABLE_NAME, INDEX_NAME, SEQ_IN_INDEX"
            ),
            &params,
        )?;
    for row in index_rows {
        let table: String = row.get(0).unwrap_or_default();
        let Some(metadata) = tables.get_mut(&table) else {
            continue;
        };
        let name: String = row.get(1).unwrap_or_default();
        let non_unique: u64 = row.get(2).unwrap_or(1);
        let column: Option<String> = row.get(3).unwrap_or(None);
        let index_type: String = row.get(4).unwrap_or_default();
        let collation: Option<String> = row.get(5).unwrap_or(None);
        let sub_part: Option<u64> = row.get(6).unwrap_or(None);
        let direction = match (index_type.as_str(), collation.as_deref(), sub_part) {
            ("BTREE", Some("A"), None) => Some(false),
            ("BTREE", Some("D"), None) => Some(true),
            _ => None,
        };
        // Keep functional index positions visible and ineligible as ordering keys.
        let column = column.unwrap_or_else(|| "(expression)".into());
        if let Some(index) = metadata
            .indexes
            .last_mut()
            .filter(|index| index.name == name)
        {
            index.columns.push(column);
            index.directions.push(direction);
        } else {
            metadata.indexes.push(IndexInfo {
                name,
                unique: non_unique == 0,
                columns: vec![column],
                directions: vec![direction],
            });
        }
    }
    conn.exec_map(
        format!(
            "SELECT TABLE_NAME, CONSTRAINT_NAME, COLUMN_NAME, REFERENCED_TABLE_SCHEMA, \
                        REFERENCED_TABLE_NAME, REFERENCED_COLUMN_NAME \
                 FROM information_schema.KEY_COLUMN_USAGE WHERE TABLE_SCHEMA = ?{table_filter} \
                 AND REFERENCED_TABLE_NAME IS NOT NULL \
                 ORDER BY TABLE_NAME, CONSTRAINT_NAME, ORDINAL_POSITION"
        ),
        params,
        |(table, name, column, referenced_database, referenced_table, referenced_column): (
            String,
            String,
            String,
            String,
            String,
            String,
        )| {
            let Some(metadata) = tables.get_mut(&table) else {
                return;
            };
            if let Some(key) = metadata
                .foreign_keys
                .last_mut()
                .filter(|key| key.name == name)
            {
                key.columns.push(column);
                key.referenced_columns.push(referenced_column);
            } else {
                metadata.foreign_keys.push(ForeignKey {
                    name,
                    columns: vec![column],
                    referenced_database,
                    referenced_schema: None,
                    referenced_table,
                    referenced_columns: vec![referenced_column],
                });
            }
        },
    )?;
    Ok(tables)
}

fn is_json_check(clause: &str, name: &str) -> bool {
    clause
        .strip_prefix("json_valid(")
        .and_then(|argument| argument.strip_suffix(')'))
        .is_some_and(|argument| {
            argument == name
                || argument == quote_identifier(name)
                || argument == format!("\"{}\"", name.replace('"', "\"\""))
        })
}

pub(crate) struct OrderColumn<'a> {
    pub name: &'a str,
    pub descending: bool,
}

impl TableMetadata {
    pub(crate) fn primary_key(&self) -> &[String] {
        self.indexes
            .iter()
            .find(|index| index.name == "PRIMARY")
            .map_or(&[], |index| index.columns.as_slice())
    }

    fn stable_key(&self) -> Option<&IndexInfo> {
        self.indexes
            .iter()
            .find(|index| index.name == "PRIMARY")
            .or_else(|| {
                self.indexes.iter().find(|index| {
                    index.unique
                        && !index.columns.is_empty()
                        && index.columns.iter().all(|name| {
                            self.columns
                                .iter()
                                .any(|column| &column.name == name && !column.nullable)
                        })
                })
            })
    }

    pub(crate) fn order_columns<'a>(
        &'a self,
        sort: Option<&'a str>,
        descending: bool,
    ) -> Result<Vec<OrderColumn<'a>>, String> {
        let mut columns = Vec::new();
        let sort = sort.filter(|name| !name.is_empty());
        if let Some(sort) = sort {
            if !self.columns.iter().any(|c| c.name == sort) {
                return Err("The selected sort column no longer exists".into());
            }
            columns.push(OrderColumn {
                name: sort,
                descending,
            });
        }
        let tie_breakers: Vec<&str> = self
            .stable_key()
            .map(|i| i.columns.iter().map(String::as_str).collect())
            .unwrap_or_else(|| self.columns.iter().map(|c| c.name.as_str()).collect());
        for column in tie_breakers {
            if Some(column) != sort {
                columns.push(OrderColumn {
                    name: column,
                    descending: false,
                });
            }
        }
        Ok(columns)
    }

    pub(crate) fn supports_cursor(&self, order: &[OrderColumn<'_>]) -> bool {
        if self.primary_key().is_empty()
            || order.is_empty()
            || !order.iter().all(|field| {
                self.columns.iter().any(|column| {
                    let data_type = column
                        .column_type
                        .split(['(', ' '])
                        .next()
                        .unwrap_or_default();
                    column.name == field.name
                        && !column.nullable
                        && matches!(
                            data_type,
                            "tinyint"
                                | "smallint"
                                | "mediumint"
                                | "int"
                                | "bigint"
                                | "char"
                                | "varchar"
                                | "binary"
                                | "varbinary"
                        )
                })
            })
        {
            return false;
        }
        self.indexes.iter().any(|index| {
            index.columns.len() >= order.len()
                && index
                    .columns
                    .iter()
                    .zip(order)
                    .all(|(name, field)| name == field.name)
                && [false, true].into_iter().any(|reverse| {
                    index
                        .directions
                        .iter()
                        .zip(order)
                        .all(|(direction, field)| {
                            direction
                                .is_some_and(|descending| descending ^ reverse == field.descending)
                        })
                })
        })
    }
}

pub(crate) fn order_by(columns: &[OrderColumn<'_>]) -> String {
    let columns = columns
        .iter()
        .map(|field| {
            format!(
                "{} {}",
                quote_identifier(field.name),
                if field.descending { "DESC" } else { "ASC" }
            )
        })
        .collect::<Vec<_>>();
    format!(" ORDER BY {}", columns.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires MYSQL_TEST_URL pointing to a disposable MySQL database"]
    fn schema_metadata_excludes_views_and_preserves_composite_keys() {
        let url = std::env::var("MYSQL_TEST_URL").unwrap();
        let mut conn = Conn::new(mysql::Opts::from_url(&url).unwrap()).unwrap();
        let database: String = conn.query_first("SELECT DATABASE()").unwrap().unwrap();
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let parent = format!("parent_{suffix}");
        let child = format!("child_{suffix}");
        let view = format!("view_{suffix}");

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            conn.query_drop(format!(
                "CREATE TABLE {parent} (tenant INT, code INT, PRIMARY KEY (tenant, code)) ENGINE=InnoDB"
            )).unwrap();
            conn.query_drop(format!(
                "CREATE TABLE {child} (account INT, ref_code INT, FOREIGN KEY (account, ref_code) \
                 REFERENCES {parent} (tenant, code)) ENGINE=InnoDB"
            ))
            .unwrap();
            conn.query_drop(format!("CREATE VIEW {view} AS SELECT * FROM {parent}"))
                .unwrap();

            let schema = load_schema_metadata(&mut conn, &database).unwrap();
            assert!(!schema.contains_key(&view));
            assert_eq!(schema[&parent].indexes[0].columns, ["tenant", "code"]);
            let foreign_key = &schema[&child].foreign_keys[0];
            assert_eq!(foreign_key.columns, ["account", "ref_code"]);
            assert_eq!(foreign_key.referenced_database, database);
            assert_eq!(foreign_key.referenced_table, parent);
            assert_eq!(foreign_key.referenced_columns, ["tenant", "code"]);
        }));
        conn.query_drop(format!("DROP VIEW IF EXISTS {view}"))
            .unwrap();
        conn.query_drop(format!("DROP TABLE IF EXISTS {child}, {parent}"))
            .unwrap();
        outcome.unwrap();
    }

    #[test]
    fn ordering_uses_key_tie_breakers_and_validates_sort_columns() {
        let metadata = TableMetadata {
            columns: vec![
                ColumnInfo {
                    name: "tenant".into(),
                    column_type: "bigint".into(),
                    nullable: false,
                    default_value: None,
                    extra: String::new(),
                },
                ColumnInfo {
                    name: "id".into(),
                    column_type: "int".into(),
                    nullable: false,
                    default_value: None,
                    extra: String::new(),
                },
                ColumnInfo {
                    name: "name".into(),
                    column_type: "varchar(80)".into(),
                    nullable: true,
                    default_value: None,
                    extra: String::new(),
                },
            ],
            indexes: vec![IndexInfo {
                name: "PRIMARY".into(),
                unique: true,
                columns: vec!["tenant".into(), "id".into()],
                directions: vec![Some(false), Some(false)],
            }],
            foreign_keys: vec![],
        };
        assert_eq!(
            order_by(&metadata.order_columns(Some("name"), true).unwrap()),
            " ORDER BY `name` DESC, `tenant` ASC, `id` ASC"
        );
        assert_eq!(
            order_by(&metadata.order_columns(Some("tenant"), false).unwrap()),
            " ORDER BY `tenant` ASC, `id` ASC"
        );
        assert!(
            metadata
                .order_columns(Some("id; DROP TABLE users"), false)
                .is_err()
        );
        assert!(metadata.supports_cursor(&metadata.order_columns(None, false).unwrap()));
        assert!(!metadata.supports_cursor(&metadata.order_columns(Some("tenant"), true).unwrap()));
        assert!(!metadata.supports_cursor(&metadata.order_columns(Some("name"), true).unwrap()));
        let mut unique_only = metadata.clone();
        unique_only.indexes[0].name = "unique_tenant_id".into();
        assert!(!unique_only.supports_cursor(&unique_only.order_columns(None, false).unwrap()));
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TableDetails {
    pub engine: Option<String>,
    pub collation: Option<String>,
    pub auto_increment: Option<String>,
    pub row_format: Option<String>,
    pub create_options: String,
    pub checks: Vec<CheckInfo>,
    pub checks_error: Option<String>,
    pub foreign_key_rules: BTreeMap<String, ForeignKeyRules>,
    pub index_details: BTreeMap<String, IndexDetails>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CheckInfo {
    pub name: String,
    pub clause: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ForeignKeyRules {
    pub update_rule: String,
    pub delete_rule: String,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexDetails {
    pub algorithm: String,
    pub comment: String,
    pub columns: Vec<IndexColumnDetails>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexColumnDetails {
    pub name: Option<String>,
    pub prefix_length: Option<u64>,
    pub direction: Option<String>,
}

pub(crate) fn load_table_details(
    conn: &mut Conn,
    database: &str,
    table: &str,
) -> Result<TableDetails, DatabaseError> {
    let row: Option<Row> = conn.exec_first(
        "SELECT ENGINE, TABLE_COLLATION, CAST(AUTO_INCREMENT AS CHAR), ROW_FORMAT, COALESCE(CREATE_OPTIONS, '') \
         FROM information_schema.TABLES WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? AND TABLE_TYPE IN ('BASE TABLE', 'VIEW')",
        (database, table),
    )?;
    let row = row.ok_or_else(|| "Table no longer exists or is not accessible".to_owned())?;
    let foreign_key_rules = conn.exec_map(
        "SELECT CONSTRAINT_NAME, UPDATE_RULE, DELETE_RULE FROM information_schema.REFERENTIAL_CONSTRAINTS \
         WHERE CONSTRAINT_SCHEMA = ? AND TABLE_NAME = ?",
        (database, table),
        |(name, update_rule, delete_rule): (String, String, String)| (name, ForeignKeyRules { update_rule, delete_rule }),
    )?.into_iter().collect();
    let index_rows: Vec<Row> = conn.exec(
        "SELECT INDEX_NAME, INDEX_TYPE, INDEX_COMMENT, COLUMN_NAME, SUB_PART, COLLATION \
         FROM information_schema.STATISTICS WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? \
         ORDER BY INDEX_NAME, SEQ_IN_INDEX",
        (database, table),
    )?;
    let mut index_details = BTreeMap::<String, IndexDetails>::new();
    for row in index_rows {
        let name: String = row.get(0).unwrap_or_default();
        let index = index_details.entry(name).or_default();
        index.algorithm = row.get(1).unwrap_or_default();
        index.comment = row.get(2).unwrap_or_default();
        index.columns.push(IndexColumnDetails {
            name: row.get(3).unwrap_or(None),
            prefix_length: row.get(4).unwrap_or(None),
            direction: row.get(5).unwrap_or(None),
        });
    }
    let checks_result: Result<Vec<(String, String)>, _> = conn.exec(
        "SELECT tc.CONSTRAINT_NAME, cc.CHECK_CLAUSE FROM information_schema.TABLE_CONSTRAINTS tc \
         JOIN information_schema.CHECK_CONSTRAINTS cc ON cc.CONSTRAINT_SCHEMA = tc.CONSTRAINT_SCHEMA \
         AND cc.CONSTRAINT_NAME = tc.CONSTRAINT_NAME WHERE tc.TABLE_SCHEMA = ? AND tc.TABLE_NAME = ? \
         AND tc.CONSTRAINT_TYPE = 'CHECK' ORDER BY tc.CONSTRAINT_NAME",
        (database, table),
    );
    let (checks, checks_error) = match checks_result {
        Ok(rows) => (
            rows.into_iter()
                .map(|(name, clause)| CheckInfo { name, clause })
                .collect(),
            None,
        ),
        Err(error) => (Vec::new(), Some(error.to_string())),
    };
    Ok(TableDetails {
        engine: row.get(0).unwrap_or(None),
        collation: row.get(1).unwrap_or(None),
        auto_increment: row.get(2).unwrap_or(None),
        row_format: row.get(3).unwrap_or(None),
        create_options: row.get(4).unwrap_or_default(),
        checks,
        checks_error,
        foreign_key_rules,
        index_details,
    })
}
