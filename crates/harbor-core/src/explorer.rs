//! Typed explorer targets and SQL plans.
use crate::connection::DatabaseEngine;
pub mod alter;

#[derive(Clone)]
pub enum Object {
    Database(String),
    Table(String, String),
    View(String, String),
    Trigger(String, String),
    Function(String, String),
    Procedure(String, String),
    Event(String, String),
    Column(String, String, String),
    Index(String, String, String),
    Constraint(String, String, String, String),
}

impl Object {
    pub fn kind_and_name(&self) -> (&'static str, &str) {
        match self {
            Self::Database(name) => ("database", name),
            Self::Table(_, name) => ("table", name),
            Self::View(_, name) => ("view", name),
            Self::Trigger(_, name) => ("trigger", name),
            Self::Function(_, name) => ("function", name),
            Self::Procedure(_, name) => ("procedure", name),
            Self::Event(_, name) => ("event", name),
            Self::Column(_, _, name) => ("column", name),
            Self::Index(_, _, name) => ("index", name),
            Self::Constraint(_, _, name, _) => ("constraint", name),
        }
    }

    pub fn database(&self) -> &str {
        match self {
            Self::Database(db)
            | Self::Table(db, _)
            | Self::View(db, _)
            | Self::Trigger(db, _)
            | Self::Function(db, _)
            | Self::Procedure(db, _)
            | Self::Event(db, _)
            | Self::Column(db, _, _)
            | Self::Index(db, _, _)
            | Self::Constraint(db, _, _, _) => db,
        }
    }

    fn valid(&self) -> bool {
        let valid = |s: &str| !s.is_empty() && !s.contains('\0');
        match self {
            Self::Database(a) => valid(a),
            Self::Table(a, b)
            | Self::View(a, b)
            | Self::Trigger(a, b)
            | Self::Function(a, b)
            | Self::Procedure(a, b)
            | Self::Event(a, b) => valid(a) && valid(b),
            Self::Column(a, b, c) | Self::Index(a, b, c) => valid(a) && valid(b) && valid(c),
            Self::Constraint(a, b, c, _) => valid(a) && valid(b) && valid(c),
        }
    }

    /// Rename support is deliberately limited to operations that need no
    /// additional column definition or server-version dependent syntax.
    pub fn rename_sql(&self, engine: DatabaseEngine, new_name: &str) -> Option<String> {
        if !self.valid()
            || new_name.trim().is_empty()
            || new_name.contains('\0')
            || engine.is_mysql_family()
        {
            return None;
        }
        let name = engine.quote_identifier(new_name.trim());
        match self {
            Self::Table(db, table) => Some(format!(
                "ALTER TABLE {} RENAME TO {name};",
                engine.qualified_name(db, table)
            )),
            Self::Column(db, table, column) => Some(format!(
                "ALTER TABLE {} RENAME COLUMN {} TO {name};",
                engine.qualified_name(db, table),
                engine.quote_identifier(column)
            )),
            _ => None,
        }
    }

    pub fn clear_rows_sql(&self, engine: DatabaseEngine) -> Option<String> {
        if !self.valid() {
            return None;
        }
        match self {
            Self::Table(db, table) => Some(format!(
                "{} {};",
                if !engine.capabilities().truncate_table {
                    "DELETE FROM"
                } else {
                    "TRUNCATE TABLE"
                },
                engine.qualified_name(db, table)
            )),
            _ => None,
        }
    }

    /// Build a statement only for a supported, fully identified object.
    pub fn drop_sql(&self, engine: DatabaseEngine) -> Option<String> {
        if !self.valid() {
            return None;
        }
        let pair = |db: &str, name: &str| engine.qualified_name(db, name);
        let quote_ident = |name: &str| engine.quote_identifier(name);
        if !engine.is_mysql_family() {
            match self {
                Self::Database(_) | Self::Procedure(..) | Self::Function(..) | Self::Event(..) => {
                    return None;
                }
                Self::Trigger(..) if engine == DatabaseEngine::Postgres => return None,
                Self::Index(_, _, name)
                    if name == "PRIMARY"
                        || name == r#""PRIMARY""#
                        || (engine == DatabaseEngine::Sqlite
                            && name.starts_with("sqlite_autoindex_")) =>
                {
                    return None;
                }
                Self::Index(db, _, name) => return Some(format!("DROP INDEX {};", pair(db, name))),
                Self::Constraint(db, table, name, _) => {
                    return (engine == DatabaseEngine::Postgres).then(|| {
                        format!(
                            "ALTER TABLE {} DROP CONSTRAINT {};",
                            pair(db, table),
                            quote_ident(name)
                        )
                    });
                }
                _ => {}
            }
        }
        Some(match self {
            Self::Database(db) => format!("DROP DATABASE {};", quote_ident(db)),
            Self::Table(db, name) => format!("DROP TABLE {};", pair(db, name)),
            Self::View(db, name) => format!("DROP VIEW {};", pair(db, name)),
            Self::Trigger(db, name) => format!("DROP TRIGGER {};", pair(db, name)),
            Self::Function(db, name) => format!("DROP FUNCTION {};", pair(db, name)),
            Self::Procedure(db, name) => format!("DROP PROCEDURE {};", pair(db, name)),
            Self::Event(db, name) => format!("DROP EVENT {};", pair(db, name)),
            Self::Column(db, table, name) => format!(
                "ALTER TABLE {} DROP COLUMN {};",
                pair(db, table),
                quote_ident(name)
            ),
            Self::Index(db, table, name) if name == "PRIMARY" => {
                format!("ALTER TABLE {} DROP PRIMARY KEY;", pair(db, table))
            }
            Self::Index(db, table, name) => format!(
                "ALTER TABLE {} DROP INDEX {};",
                pair(db, table),
                quote_ident(name)
            ),
            Self::Constraint(db, table, name, kind) => {
                let clause = match kind.as_str() {
                    "PRIMARY KEY" => "DROP PRIMARY KEY".to_owned(),
                    "UNIQUE" => format!("DROP INDEX {}", quote_ident(name)),
                    "FOREIGN KEY" => format!("DROP FOREIGN KEY {}", quote_ident(name)),
                    "CHECK" => {
                        format!("DROP {} {}", engine.drop_check_keyword(), quote_ident(name))
                    }
                    _ => return None,
                };
                format!("ALTER TABLE {} {clause};", pair(db, table))
            }
        })
    }
}

impl Object {
    pub fn definition_sql(&self, engine: DatabaseEngine) -> Option<String> {
        if !self.valid() {
            return None;
        }
        let caps = engine.capabilities();
        let (db, kind, name) = match self {
            Self::Trigger(db, n) => (db, "TRIGGER", n),
            Self::Function(db, n) if caps.routines => (db, "FUNCTION", n),
            Self::Procedure(db, n) if caps.routines => (db, "PROCEDURE", n),
            Self::Event(db, n) if caps.events => (db, "EVENT", n),
            _ => return None,
        };
        Some(definition_sql(engine, db, kind, name))
    }
}
fn definition_sql(engine: DatabaseEngine, db: &str, kind: &str, name: &str) -> String {
    if engine == DatabaseEngine::Postgres {
        let literal = |s: &str| format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''"));
        let schema = literal(db);
        let name = literal(name);
        if kind == "TRIGGER" {
            return format!(
                "SELECT pg_catalog.pg_get_triggerdef(t.oid) FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_class c ON c.oid=t.tgrelid JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname={schema} AND t.tgname={name} AND NOT t.tgisinternal;"
            );
        }
        let kinds = if kind == "PROCEDURE" {
            "('p')"
        } else {
            "('f','w')"
        };
        return format!(
            "SELECT pg_catalog.pg_get_functiondef(p.oid) FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace WHERE n.nspname={schema} AND p.proname={name} AND p.prokind IN {kinds};"
        );
    }
    if engine == DatabaseEngine::Sqlite {
        // Only triggers are opened as SQL from SQLite's object groups.
        return format!(
            "SELECT sql FROM {}.sqlite_schema WHERE type = 'trigger' AND name = '{}';",
            engine.quote_identifier(db),
            name.replace('\'', "''")
        );
    }
    format!(
        "SHOW CREATE {kind} {}.{};",
        crate::sql::quote_identifier(db),
        crate::sql::quote_identifier(name)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drop_and_rename_keep_qualified_identity_and_quote_names() {
        let column = Object::Column("s\"chema".into(), "table".into(), "old\"name".into());
        assert_eq!(
            column
                .rename_sql(DatabaseEngine::Postgres, "new\"name")
                .as_deref(),
            Some(
                "ALTER TABLE \"s\"\"chema\".\"table\" RENAME COLUMN \"old\"\"name\" TO \"new\"\"name\";"
            )
        );
        assert_eq!(
            column.drop_sql(DatabaseEngine::MySql).as_deref(),
            Some("ALTER TABLE `s\"chema`.`table` DROP COLUMN `old\"name`;")
        );
        assert!(
            column
                .rename_sql(DatabaseEngine::Sqlite, "bad\0name")
                .is_none()
        );
        assert!(
            Object::Table("".into(), "t".into())
                .drop_sql(DatabaseEngine::Postgres)
                .is_none()
        );
        assert!(
            Object::Trigger("s".into(), "t".into())
                .drop_sql(DatabaseEngine::Postgres)
                .is_none()
        );
    }

    #[test]
    fn sqlite_definition_uses_the_target_schema_and_escaped_literal() {
        assert_eq!(
            Object::Trigger("aux\"db".into(), "a'b".into())
                .definition_sql(DatabaseEngine::Sqlite)
                .unwrap(),
            "SELECT sql FROM \"aux\"\"db\".sqlite_schema WHERE type = 'trigger' AND name = 'a''b';"
        );
    }
    #[test]
    fn statements_quote_identifiers_and_use_constraint_type() {
        assert_eq!(
            Object::Column("d`b".into(), "t".into(), "c`x".into())
                .drop_sql(DatabaseEngine::MySql)
                .unwrap(),
            "ALTER TABLE `d``b`.`t` DROP COLUMN `c``x`;"
        );
        let check = Object::Constraint("db".into(), "t".into(), "ck".into(), "CHECK".into());
        assert_eq!(
            check.drop_sql(DatabaseEngine::MySql).unwrap(),
            "ALTER TABLE `db`.`t` DROP CHECK `ck`;"
        );
        assert_eq!(
            check.drop_sql(DatabaseEngine::MariaDb).unwrap(),
            "ALTER TABLE `db`.`t` DROP CONSTRAINT `ck`;"
        );
        assert_eq!(
            check.drop_sql(DatabaseEngine::Postgres).unwrap(),
            r#"ALTER TABLE "db"."t" DROP CONSTRAINT "ck";"#
        );
        assert!(check.drop_sql(DatabaseEngine::Sqlite).is_none());
        assert_eq!(
            Object::Index("main".into(), "t".into(), "a\"b".into())
                .drop_sql(DatabaseEngine::Sqlite)
                .unwrap(),
            r#"DROP INDEX "main"."a""b";"#
        );
    }
}
