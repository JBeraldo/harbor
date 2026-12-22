//! Table editor statements and console templates.
use crate::{
    connection::DatabaseEngine,
    table::{
        metadata::TableMetadata,
        row_ops::{automatic, generated},
    },
};
use std::collections::BTreeMap;

#[derive(Clone, Copy)]
pub struct TableTarget<'a> {
    pub qualifier: &'a str,
    pub table: &'a str,
}
impl TableTarget<'_> {
    pub fn select_all(self, engine: DatabaseEngine) -> String {
        format!(
            "SELECT * FROM {};",
            engine.qualified_name(self.qualifier, self.table)
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Columns,
    Options,
    Indexes,
    ForeignKeys,
    Checks,
}

fn identifiers(engine: DatabaseEngine, list: &str) -> Result<String, String> {
    list.split(',')
        .map(|item| {
            if item.trim().is_empty() {
                Err("Enter comma-separated column names.".to_string())
            } else {
                Ok(engine.quote_identifier(item.trim()))
            }
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|items| items.join(", "))
}

pub fn template(
    engine: DatabaseEngine,
    spec: TableTarget<'_>,
    metadata: &TableMetadata,
    insert: bool,
) -> String {
    let target = engine.qualified_name(spec.qualifier, spec.table);
    let columns = metadata
        .columns
        .iter()
        .filter(|c| !insert || (!generated(c) && !automatic(c)))
        .map(|c| engine.quote_identifier(&c.name))
        .collect::<Vec<_>>();
    let names = columns.join(", ");
    if !insert {
        return format!("SELECT {names}\nFROM {target}\nLIMIT 500;");
    }
    if columns.is_empty() {
        let defaults = if engine.is_mysql_family() {
            "() VALUES ()"
        } else {
            "DEFAULT VALUES"
        };
        return format!("INSERT INTO {target} {defaults};");
    }
    let placeholders = (1..=columns.len())
        .map(|i| {
            if engine == DatabaseEngine::Postgres {
                format!("${i}")
            } else {
                "?".to_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "-- Replace the placeholders with values, or bind parameters in your application.\nINSERT INTO {target} ({names})\nVALUES ({placeholders});"
    )
}

fn alter(engine: DatabaseEngine, spec: TableTarget<'_>, clause: &str) -> String {
    format!(
        "ALTER TABLE {}\n  {clause};",
        engine.qualified_name(spec.qualifier, spec.table)
    )
}

pub const FOREIGN_KEY_RULES: &[&str] = &[
    "RESTRICT",
    "CASCADE",
    "SET NULL",
    "NO ACTION",
    "SET DEFAULT",
];

pub fn schema_sql(
    engine: DatabaseEngine,
    spec: TableTarget<'_>,
    section: Section,
    fields: &BTreeMap<&str, String>,
) -> Result<String, String> {
    let q = |name: &str| engine.quote_identifier(name);
    let identifiers = |names: &str| identifiers(engine, names);
    let get = |key: &str| fields.get(key).map_or("", |v| v.trim());
    let required = |key: &str| {
        if get(key).is_empty() {
            Err(format!("Enter {key}."))
        } else {
            Ok(get(key))
        }
    };
    let name = || required("Name").map(q);
    let caps = engine.capabilities();
    if matches!(section, Section::Options) && !caps.table_options
        || matches!(section, Section::Checks | Section::ForeignKeys) && !caps.add_constraints
    {
        return Err("This database does not support that schema change.".into());
    }
    if fields.values().any(|value| value.contains('\0')) {
        return Err("Values cannot contain NUL characters.".into());
    }
    let clause = match section {
        Section::Options => {
            let mut parts = vec![];
            for (field, keyword) in [
                ("Engine", "ENGINE"),
                ("Default collation", "DEFAULT COLLATE"),
            ] {
                let value = get(field);
                if value.is_empty() {
                    continue;
                }
                if !value
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
                {
                    return Err(format!(
                        "{field} must contain only letters, numbers and underscores."
                    ));
                }
                if field == "Default collation" && get("Convert existing text columns") == "Yes" {
                    let charset = value
                        .split('_')
                        .next()
                        .filter(|s| !s.is_empty())
                        .ok_or("Enter a character set.")?;
                    parts.push(format!(
                        "CONVERT TO CHARACTER SET {charset} COLLATE {value}"
                    ));
                } else {
                    parts.push(format!("{keyword} = {value}"));
                }
            }
            for (field, keyword) in [
                ("Next auto-increment", "AUTO_INCREMENT"),
                ("Average row length", "AVG_ROW_LENGTH"),
                ("Maximum rows", "MAX_ROWS"),
            ] {
                let value = get(field);
                if value.is_empty() {
                    continue;
                }
                if !value.bytes().all(|ch| ch.is_ascii_digit()) {
                    return Err(format!("{field} must be a non-negative integer."));
                }
                parts.push(format!("{keyword} = {value}"));
            }
            for (field, keyword) in [
                ("Checksum", "CHECKSUM"),
                ("Row format", "ROW_FORMAT"),
                ("MERGE insert method", "INSERT_METHOD"),
            ] {
                if !get(field).is_empty() {
                    parts.push(format!("{keyword} = {}", get(field)));
                }
            }
            if !get("MERGE tables").is_empty() {
                parts.push(format!("UNION = ({})", identifiers(get("MERGE tables"))?));
            }
            if parts.is_empty() {
                return Err("Enter at least one option to change.".into());
            }
            parts.join(",\n  ")
        }
        Section::Checks => format!(
            "ADD CONSTRAINT {} CHECK ({})",
            name()?,
            required("Expression")?
        ),
        Section::Indexes => {
            let columns = identifiers(get("Columns"))?;
            let kind = get("Type");
            if !caps.index_types.contains(&kind) {
                return Err("Unsupported index type.".into());
            }
            if kind == "PRIMARY KEY" {
                format!("ADD PRIMARY KEY ({columns})")
            } else if !engine.is_mysql_family() {
                let (index, table) = if engine == DatabaseEngine::Sqlite {
                    (
                        engine.qualified_name(spec.qualifier, required("Name")?),
                        q(spec.table),
                    )
                } else {
                    (name()?, engine.qualified_name(spec.qualifier, spec.table))
                };
                return Ok(format!("CREATE {kind} {index} ON {table} ({columns});"));
            } else {
                format!("ADD {kind} {} ({columns})", name()?)
            }
        }
        Section::ForeignKeys => {
            let local = get("Columns");
            let remote = get("Referenced columns");
            if local.split(',').count() != remote.split(',').count() {
                return Err("The number of local and referenced columns must match.".into());
            }
            if !FOREIGN_KEY_RULES.contains(&get("On update"))
                || !FOREIGN_KEY_RULES.contains(&get("On delete"))
            {
                return Err("Unsupported foreign key action.".into());
            }
            format!(
                "ADD CONSTRAINT {} FOREIGN KEY ({}) REFERENCES {}.{} ({}) ON UPDATE {} ON DELETE {}",
                name()?,
                identifiers(local)?,
                q(required(if engine == DatabaseEngine::Postgres {
                    "Referenced schema"
                } else {
                    "Referenced database"
                })?),
                q(required("Referenced table")?),
                identifiers(remote)?,
                get("On update"),
                get("On delete")
            )
        }
        Section::Columns => format!("ADD COLUMN {} {}", name()?, required("Definition")?),
    };
    Ok(alter(engine, spec, &clause))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schema_changes_follow_adapter_capabilities() {
        let target = TableTarget {
            qualifier: "main",
            table: "orders",
        };
        let fields = BTreeMap::from([("Type", "PRIMARY KEY".into()), ("Columns", "id".into())]);
        assert!(schema_sql(DatabaseEngine::Sqlite, target, Section::Indexes, &fields).is_err());
        assert!(schema_sql(DatabaseEngine::Postgres, target, Section::Indexes, &fields).is_ok());
        let options = BTreeMap::from([("Engine", "InnoDB".into())]);
        for engine in [DatabaseEngine::MySql, DatabaseEngine::MariaDb] {
            assert!(schema_sql(engine, target, Section::Options, &options).is_ok());
        }
        assert!(schema_sql(DatabaseEngine::Postgres, target, Section::Options, &options).is_err());
    }
}
