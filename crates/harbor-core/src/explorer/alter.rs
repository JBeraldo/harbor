//! Explorer property edits and rename-only previews.
use super::Object;
use crate::connection::DatabaseEngine;
use crate::sql::quote_identifier as quote_ident;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    DatabaseCharset,
    DatabaseCollation,
    TableRename,
    TableEngine,
    TableComment,
    TableAddColumn,
    ColumnModify,
    ColumnRename,
    ViewDefinition,
    RoutineSecurity,
    RoutineComment,
    EventEnable,
    EventDisable,
    EventRename,
    EventComment,
    IndexVisible,
    IndexInvisible,
    IndexIgnored,
    IndexNotIgnored,
}

fn build(
    object: &Object,
    op: Operation,
    first: &str,
    second: &str,
    security_definer: bool,
) -> Result<String, String> {
    let pair = |db: &str, name: &str| format!("{}.{}", quote_ident(db), quote_ident(name));
    let required = |value: &str| -> Result<String, String> {
        let value = value.trim();
        if value.is_empty() {
            Err("Complete the required fields.".into())
        } else if value.contains('\0') {
            Err("Values cannot contain NUL characters.".into())
        } else {
            Ok(value.to_owned())
        }
    };
    let identifier = |value: &str| required(value).map(|v| quote_ident(&v));
    let word = |value: &str| -> Result<String, String> {
        let value = required(value)?;
        if value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            Ok(value)
        } else {
            Err("Use only letters, numbers and underscores for this value.".into())
        }
    };
    let raw = |value: &str| -> Result<String, String> {
        let value = required(value)?;
        if value.contains(';') {
            Err("Enter a single definition without a semicolon.".into())
        } else {
            Ok(value)
        }
    };
    let comment = |value: &str| -> Result<String, String> {
        if value.contains(['\\', '\0']) {
            return Err("Comments cannot contain backslashes or NUL characters.".into());
        }
        Ok(format!("'{}'", value.replace('\'', "''")))
    };
    use Operation::*;
    let sql = match (object, op) {
        (Object::Database(db), DatabaseCharset) => format!(
            "ALTER DATABASE {} DEFAULT CHARACTER SET {};",
            quote_ident(db),
            word(first)?
        ),
        (Object::Database(db), DatabaseCollation) => format!(
            "ALTER DATABASE {} DEFAULT COLLATE {};",
            quote_ident(db),
            word(first)?
        ),
        (Object::Table(db, table), TableRename) => format!(
            "RENAME TABLE {} TO {}.{};",
            pair(db, table),
            quote_ident(db),
            identifier(first)?
        ),
        (Object::Table(db, table), TableEngine) => {
            format!("ALTER TABLE {} ENGINE = {};", pair(db, table), word(first)?)
        }
        (Object::Table(db, table), TableComment) => format!(
            "ALTER TABLE {} COMMENT = {};",
            pair(db, table),
            comment(first)?
        ),
        (Object::Table(db, table), TableAddColumn) => format!(
            "ALTER TABLE {} ADD COLUMN {} {};",
            pair(db, table),
            identifier(first)?,
            raw(second)?
        ),
        (Object::Column(db, table, name), ColumnModify) => format!(
            "ALTER TABLE {} MODIFY COLUMN {} {};",
            pair(db, table),
            quote_ident(name),
            raw(first)?
        ),
        (Object::Column(db, table, name), ColumnRename) => format!(
            "ALTER TABLE {} CHANGE COLUMN {} {} {};",
            pair(db, table),
            quote_ident(name),
            identifier(first)?,
            raw(second)?
        ),
        (Object::View(db, name), ViewDefinition) => {
            format!("ALTER VIEW {} AS {};", pair(db, name), raw(first)?)
        }
        (Object::Function(db, name), RoutineSecurity)
        | (Object::Procedure(db, name), RoutineSecurity) => format!(
            "ALTER {} {} SQL SECURITY {};",
            if matches!(object, Object::Function(..)) {
                "FUNCTION"
            } else {
                "PROCEDURE"
            },
            pair(db, name),
            if security_definer {
                "DEFINER"
            } else {
                "INVOKER"
            }
        ),
        (Object::Function(db, name), RoutineComment)
        | (Object::Procedure(db, name), RoutineComment) => format!(
            "ALTER {} {} COMMENT {};",
            if matches!(object, Object::Function(..)) {
                "FUNCTION"
            } else {
                "PROCEDURE"
            },
            pair(db, name),
            comment(first)?
        ),
        (Object::Event(db, name), EventEnable | EventDisable) => format!(
            "ALTER EVENT {} {};",
            pair(db, name),
            if op == EventEnable {
                "ENABLE"
            } else {
                "DISABLE"
            }
        ),
        (Object::Event(db, name), EventRename) => format!(
            "ALTER EVENT {} RENAME TO {}.{};",
            pair(db, name),
            quote_ident(db),
            identifier(first)?
        ),
        (Object::Event(db, name), EventComment) => format!(
            "ALTER EVENT {} COMMENT {};",
            pair(db, name),
            comment(first)?
        ),
        (
            Object::Index(db, table, name),
            IndexVisible | IndexInvisible | IndexIgnored | IndexNotIgnored,
        ) => format!(
            "ALTER TABLE {} ALTER INDEX {} {};",
            pair(db, table),
            quote_ident(name),
            match op {
                IndexVisible => "VISIBLE",
                IndexInvisible => "INVISIBLE",
                IndexIgnored => "IGNORED",
                _ => "NOT IGNORED",
            }
        ),
        _ => return Err("This operation is not available for this object.".into()),
    };
    Ok(sql)
}

fn combine(
    object: &Object,
    changes: &[(Operation, String, String)],
    security: Option<bool>,
) -> Result<String, String> {
    let mut statements = Vec::new();
    for (op, first, second) in changes {
        let sql = if matches!((object, op), (Object::Column(..), Operation::ColumnRename))
            && first == object.kind_and_name().1
        {
            build(object, Operation::ColumnModify, second, "", true)?
        } else {
            build(object, *op, first, second, true)?
        };
        statements.push((*op, sql));
    }
    if let Some(definer) = security {
        statements.push((
            Operation::RoutineSecurity,
            build(object, Operation::RoutineSecurity, "", "", definer)?,
        ));
    }
    if statements.is_empty() {
        return Err("No changes to preview.".into());
    }
    if statements.len() == 1 {
        return Ok(statements.remove(0).1);
    }
    let pair = |db: &str, name: &str| format!("{}.{}", quote_ident(db), quote_ident(name));
    let (prefix, separator) = match object {
        Object::Database(db) => (format!("ALTER DATABASE {}", quote_ident(db)), " "),
        Object::Table(db, table) => (format!("ALTER TABLE {}", pair(db, table)), ",\n  "),
        Object::Function(db, name) => (format!("ALTER FUNCTION {}", pair(db, name)), " "),
        Object::Procedure(db, name) => (format!("ALTER PROCEDURE {}", pair(db, name)), " "),
        Object::Event(db, name) => (format!("ALTER EVENT {}", pair(db, name)), " "),
        _ => return Err("These changes cannot be combined.".into()),
    };
    let mut clauses = Vec::new();
    if matches!(object, Object::Event(..)) {
        statements.sort_by_key(|(op, _)| match op {
            Operation::EventRename => 0,
            Operation::EventEnable | Operation::EventDisable => 1,
            Operation::EventComment => 2,
            _ => 3,
        });
    }
    for (op, sql) in statements {
        if op == Operation::TableRename {
            let Object::Table(db, _) = object else {
                unreachable!()
            };
            let (_, new_name, _) = changes.iter().find(|(kind, _, _)| *kind == op).unwrap();
            clauses.push(format!(
                "RENAME TO {}.{}",
                quote_ident(db),
                quote_ident(new_name.trim())
            ));
        } else {
            let clause = sql
                .strip_prefix(&prefix)
                .and_then(|s| s.strip_suffix(';'))
                .ok_or("Cannot combine changes.")?;
            clauses.push(clause.trim().to_owned());
        }
    }
    Ok(format!("{prefix} {};", clauses.join(separator)))
}

use std::collections::BTreeMap;
type Values = BTreeMap<String, String>;
fn literal(s: &str) -> Result<String, String> {
    if s.contains(['\\', '\0']) {
        return Err("Comments cannot contain backslashes or NUL characters.".into());
    }
    Ok(format!("'{}'", s.replace('\'', "''")))
}
fn column_sql(v: &Values, old: &Values, eligible: bool) -> Result<String, String> {
    let mut s = v["Type"].clone();
    let length = &v["Length / precision"];
    if !length.is_empty() {
        if length.contains([';', '\0']) {
            return Err("Invalid type parameters".into());
        }
        s.push_str(&format!("({length})"));
    }
    for (key, token) in [("Unsigned", " UNSIGNED"), ("Zero fill", " ZEROFILL")] {
        if v[key] == "true" {
            s.push_str(token)
        }
    }
    for (k, t) in [
        ("Character set", " CHARACTER SET "),
        ("Collation", " COLLATE "),
    ] {
        if !v[k].is_empty() && v[k] != "Inherit" {
            s.push_str(t);
            s.push_str(&v[k]);
        }
    }
    let auto = v["Auto increment"] == "true";
    if auto && !eligible {
        return Err("Auto increment requires an indexed integer column.".into());
    }
    let not_null = auto || v["Not null"] == "true";
    s.push_str(if not_null { " NOT NULL" } else { " NULL" });
    let default = &v["Default"];
    if !default.is_empty() && !(not_null && default.eq_ignore_ascii_case("NULL")) {
        if auto {
            return Err("Clear the default before enabling auto increment.".into());
        }
        s.push_str(" DEFAULT ");
        s.push_str(default);
    }
    if !v["On update"].is_empty() {
        s.push_str(" ON UPDATE ");
        s.push_str(&v["On update"]);
    }
    if auto {
        s.push_str(" AUTO_INCREMENT")
    }
    if v["Comment"] == old["Comment"] {
        if !old["Comment SQL"].is_empty() {
            s.push_str(" COMMENT ");
            s.push_str(&old["Comment SQL"]);
        }
    } else {
        s.push_str(" COMMENT ");
        s.push_str(&literal(&v["Comment"])?);
    }
    Ok(s)
}
pub fn can_alter(object: &Object, engine: DatabaseEngine) -> bool {
    !operations(object, engine).is_empty()
}

pub fn auto_increment_allowed(indexed: bool, data_type: &str) -> bool {
    indexed
        && matches!(
            data_type,
            "tinyint" | "smallint" | "mediumint" | "int" | "bigint"
        )
}

pub fn preview(
    engine: crate::connection::DatabaseEngine,
    object: &Object,
    values: &Values,
    original: &Values,
    eligible: bool,
) -> Result<String, String> {
    if !can_alter(object, engine) {
        return Err("Unsupported object.".into());
    }
    if values.values().any(|v| v.contains('\0')) {
        return Err("Values cannot contain NUL characters.".into());
    }
    let required: &[&str] = if !engine.capabilities().edit_properties {
        &["Name"]
    } else {
        match object {
            Object::Column(..) => &[
                "Type",
                "Length / precision",
                "Unsigned",
                "Zero fill",
                "Character set",
                "Collation",
                "Auto increment",
                "Not null",
                "Default",
                "On update",
                "Comment",
                "Comment SQL",
            ],
            Object::Table(..) => &["Collation", "Apply collation"],
            Object::Index(..) => &["Visibility"],
            _ => &[],
        }
    };
    if required
        .iter()
        .any(|&key| !values.contains_key(key) || !original.contains_key(key))
        || original.keys().any(|key| !values.contains_key(key))
    {
        return Err("Incomplete object properties.".into());
    }
    let v = values;
    let changed = |k: &str| v.get(k) != original.get(k);
    if v == original {
        return Err("No changes to preview.".into());
    }
    if !engine.capabilities().edit_properties {
        return object
            .rename_sql(engine, &v["Name"])
            .ok_or_else(|| "Enter a valid name for a table or column.".into());
    }
    use Operation::*;
    let mut changes = vec![];
    let mut push = |key: &str, op| {
        if changed(key) {
            changes.push((op, v[key].clone(), String::new()));
        }
    };
    let mut security = None;
    match object {
        Object::Table(db, t) => {
            let prefix = format!("ALTER TABLE {}.{}", quote_ident(db), quote_ident(t));
            let mut parts = vec![];
            for (k, token) in [
                ("Storage engine", "ENGINE"),
                ("Row format", "ROW_FORMAT"),
                ("Next auto-increment", "AUTO_INCREMENT"),
            ] {
                if changed(k) {
                    if k == "Next auto-increment" && v[k].parse::<u64>().is_err() {
                        return Err("Enter a non-negative integer.".into());
                    }
                    if v[k].is_empty()
                        || !v[k].bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        return Err(format!("Invalid {k}."));
                    }
                    parts.push(format!("{token} = {}", v[k]));
                }
            }
            if changed("Checksum") {
                parts.push(format!("CHECKSUM = {}", u8::from(v["Checksum"] == "true")));
            }
            if changed("Comment") {
                parts.push(format!("COMMENT = {}", literal(&v["Comment"])?));
            }
            let col = &v["Collation"];
            if v["Apply collation"] == "Convert existing text" {
                parts.push(format!(
                    "CONVERT TO CHARACTER SET {} COLLATE {col}",
                    col.split('_').next().unwrap_or_default()
                ));
            } else if changed("Collation") {
                parts.push(format!("DEFAULT COLLATE = {col}"));
            }
            if changed("Name") {
                if v["Name"].trim().is_empty() {
                    return Err("Enter a name.".into());
                }
                parts.push(format!(
                    "RENAME TO {}.{}",
                    quote_ident(db),
                    quote_ident(&v["Name"])
                ));
            }
            if parts.is_empty() {
                return Err("No changes to preview.".into());
            }
            return Ok(format!("{prefix}\n  {};", parts.join(",\n  ")));
        }
        Object::Database(..) => {
            push("Character set", DatabaseCharset);
            push("Collation", DatabaseCollation);
            if changed("Character set")
                && changed("Collation")
                && !v["Collation"].starts_with(&format!("{}_", v["Character set"]))
            {
                return Err("Choose a matching collation.".into());
            }
        }
        Object::Column(..) => {
            let def = column_sql(v, original, auto_increment_allowed(eligible, &v["Type"]))?;
            return if changed("Name") {
                build(object, ColumnRename, &v["Name"], &def, false)
            } else {
                build(object, ColumnModify, &def, "", false)
            };
        }
        Object::Function(..) | Object::Procedure(..) => {
            push("Comment", RoutineComment);
            if changed("SQL security") {
                security = Some(v["SQL security"] == "DEFINER");
            }
        }
        Object::Event(..) => {
            push("Name", EventRename);
            push("Comment", EventComment);
            if changed("Status") {
                changes.push((
                    if v["Status"] == "ENABLED" {
                        EventEnable
                    } else {
                        EventDisable
                    },
                    String::new(),
                    String::new(),
                ));
            }
        }
        Object::Index(..) => push(
            "Visibility",
            match (engine.uses_ignored_indexes(), v["Visibility"].as_str()) {
                (true, "Ignored") => IndexIgnored,
                (true, "Not ignored") => IndexNotIgnored,
                (false, "Visible") => IndexVisible,
                (false, "Invisible") => IndexInvisible,
                _ => return Err("Unsupported index visibility.".into()),
            },
        ),
        Object::View(..) => push("SELECT statement", ViewDefinition),
        _ => {}
    }
    combine(object, &changes, security)
}
fn operations(object: &Object, engine: DatabaseEngine) -> Vec<Operation> {
    use Operation::*;
    if !object.valid() {
        return vec![];
    }
    if !engine.capabilities().edit_properties {
        return match object {
            Object::Table(..) => vec![TableRename],
            Object::Column(..) => vec![ColumnRename],
            _ => vec![],
        };
    }
    match object {
        Object::Database(_) => vec![DatabaseCharset, DatabaseCollation],
        Object::Table(..) => vec![TableRename, TableEngine, TableComment, TableAddColumn],
        Object::Column(..) => vec![ColumnModify, ColumnRename],
        Object::View(..) => vec![ViewDefinition],
        Object::Function(..) | Object::Procedure(..) => vec![RoutineSecurity, RoutineComment],
        Object::Event(..) => vec![EventEnable, EventDisable, EventRename, EventComment],
        Object::Index(_, _, name) if name != "PRIMARY" => {
            if engine.uses_ignored_indexes() {
                vec![IndexIgnored, IndexNotIgnored]
            } else {
                vec![IndexVisible, IndexInvisible]
            }
        }
        _ => vec![],
    }
}

pub fn column_values(ddl: &str, name: &str) -> Result<Values, String> {
    let prefix = format!("{} ", quote_ident(name));
    let line = ddl
        .lines()
        .find_map(|l| l.trim_start().strip_prefix(&prefix))
        .ok_or("Column definition unavailable")?
        .trim_end_matches(',');
    let re=regex::Regex::new(r"(?i)^([a-z0-9_]+)(?:\(([^()]*)\))?( unsigned)?( zerofill)?(?: CHARACTER SET (\w+))?(?: COLLATE (\w+))?( NOT NULL| NULL)?(?: DEFAULT ('(?:''|\\.|[^'\\])*'|[^ ]+))?(?: ON UPDATE ([^ ]+))?( AUTO_INCREMENT)?(?: COMMENT ('(?:''|\\.|[^'\\])*'))?$").map_err(|e|e.to_string())?;
    let c = re
        .captures(line)
        .ok_or("This column uses attributes that require the SQL editor.")?;
    let mut v = Values::new();
    for (i, k) in [
        (1, "Type"),
        (2, "Length / precision"),
        (5, "Character set"),
        (6, "Collation"),
        (8, "Default"),
        (9, "On update"),
        (11, "Comment SQL"),
    ] {
        v.insert(k.into(), c.get(i).map_or("", |x| x.as_str()).into());
    }
    for (i, k) in [(3, "Unsigned"), (4, "Zero fill"), (10, "Auto increment")] {
        v.insert(k.into(), c.get(i).is_some().to_string());
    }
    v.insert(
        "Not null".into(),
        (c.get(7)
            .is_some_and(|m| m.as_str().trim().eq_ignore_ascii_case("NOT NULL")))
        .to_string(),
    );
    v.insert(
        "Comment".into(),
        v["Comment SQL"].trim_matches('\'').replace("''", "'"),
    );
    Ok(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generates_quoted_changes_and_validates_fields() {
        let table = Object::Table("d`b".into(), "table".into());
        assert_eq!(
            build(&table, Operation::TableRename, "new`name", "", true).unwrap(),
            "RENAME TABLE `d``b`.`table` TO `d``b`.`new``name`;"
        );
        assert!(
            build(
                &table,
                Operation::TableEngine,
                "InnoDB; DROP TABLE x",
                "",
                true
            )
            .is_err()
        );
        let column = Object::Column("db".into(), "t".into(), "old".into());
        assert!(build(&column, Operation::ColumnRename, "new", "", true).is_err());
        assert_eq!(
            build(
                &column,
                Operation::ColumnRename,
                "new",
                "INT NOT NULL",
                true
            )
            .unwrap(),
            "ALTER TABLE `db`.`t` CHANGE COLUMN `old` `new` INT NOT NULL;"
        );
        assert!(build(&table, Operation::TableComment, "bad\\value", "", true).is_err());
        assert_eq!(
            build(&table, Operation::TableComment, "owner's table", "", true).unwrap(),
            "ALTER TABLE `d``b`.`table` COMMENT = 'owner''s table';"
        );
        assert!(
            build(
                &Object::View("db".into(), "v".into()),
                Operation::ViewDefinition,
                "SELECT 1; DROP TABLE t",
                "",
                true
            )
            .is_err()
        );
    }

    #[test]
    fn preserves_column_attributes_when_toggling_unsigned() {
        let old=column_values("CREATE TABLE t (\n  `id` int unsigned NOT NULL AUTO_INCREMENT COMMENT 'identity',\n  PRIMARY KEY (`id`)\n)","id").unwrap();
        let mut edited = old.clone();
        edited.insert("Unsigned".into(), "false".into());
        assert_eq!(
            column_sql(&edited, &old, true).unwrap(),
            "int NOT NULL AUTO_INCREMENT COMMENT 'identity'"
        );
        assert!(column_sql(&edited, &old, false).is_err());
    }
    #[test]
    fn preserves_quoted_defaults_and_collation() {
        let old = column_values(
            "  `title` varchar(50) COLLATE utf8mb4_bin DEFAULT 'some text' COMMENT 'label',",
            "title",
        )
        .unwrap();
        assert_eq!(
            column_sql(&old, &old, false).unwrap(),
            "varchar(50) COLLATE utf8mb4_bin NULL DEFAULT 'some text' COMMENT 'label'"
        );
    }
    #[test]
    fn index_operations_follow_the_server_engine() {
        let index = Object::Index("db".into(), "t".into(), "idx".into());
        assert_eq!(
            operations(&index, DatabaseEngine::MySql),
            vec![Operation::IndexVisible, Operation::IndexInvisible]
        );
        assert_eq!(
            operations(&index, DatabaseEngine::MariaDb),
            vec![Operation::IndexIgnored, Operation::IndexNotIgnored]
        );
        assert_eq!(
            build(&index, Operation::IndexNotIgnored, "", "", true).unwrap(),
            "ALTER TABLE `db`.`t` ALTER INDEX `idx` NOT IGNORED;"
        );
    }

    #[test]
    fn property_changes_form_one_statement_and_keep_event_clauses_in_order() {
        let table = Object::Table("db".into(), "old".into());
        let changes = vec![
            (Operation::TableRename, "new".into(), "".into()),
            (Operation::TableEngine, "InnoDB".into(), "".into()),
        ];
        assert_eq!(
            combine(&table, &changes, None).unwrap(),
            "ALTER TABLE `db`.`old` RENAME TO `db`.`new`,\n  ENGINE = InnoDB;"
        );
        let event = Object::Event("db".into(), "e".into());
        let changes = vec![
            (Operation::EventComment, "hello".into(), "".into()),
            (Operation::EventDisable, "".into(), "".into()),
        ];
        assert_eq!(
            combine(&event, &changes, None).unwrap(),
            "ALTER EVENT `db`.`e` DISABLE COMMENT 'hello';"
        );
    }
}
