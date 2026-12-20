use super::{actions::Object, *};
use crate::components::{dialog_action, dialog_footer, open_dialog};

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

fn operations(object: &Object, engine: DatabaseEngine) -> Vec<Operation> {
    use Operation::*;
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

pub(super) fn available(object: &Object) -> bool {
    !operations(object, DatabaseEngine::MySql).is_empty()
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

fn property_operations(object: &Object, engine: DatabaseEngine) -> Vec<Operation> {
    operations(object, engine)
        .into_iter()
        .filter(|op| !matches!(op, Operation::TableAddColumn | Operation::ColumnModify))
        .collect()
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

use gpui_kit::component::{
    IndexPath,
    radio::{Radio, RadioGroup},
    searchable_list::SearchableVec,
    select::{Select, SelectEvent, SelectState},
};
use std::collections::BTreeMap;
type Values = BTreeMap<String, String>;
type Picker = SearchableVec<String>;
enum Control {
    Text(Entity<InputState>),
    Select(Entity<SelectState<Picker>>),
    Radio(Vec<String>),
    Check,
}
struct Field {
    label: &'static str,
    control: Control,
}
struct AlterDialog {
    engine: DatabaseEngine,
    object: Object,
    fields: Vec<Field>,
    original: Values,
    values: Values,
    loading: bool,
    error: Option<String>,
    eligible: bool,
}
fn column_values(ddl: &str, name: &str) -> Result<Values, String> {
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
impl AlterDialog {
    fn change(&mut self, k: &str, v: String, cx: &mut Context<Self>) {
        self.values.insert(k.into(), v);
        self.error = None;
        cx.notify();
    }
    fn setup(
        &mut self,
        engine: DatabaseEngine,
        mut data: Values,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut rows = vec![];
        let mut add =
            |label: &'static str, value: String, kind: &'static str, options: Vec<String>| {
                let mut options = options;
                let control = match kind {
                    "check" => Control::Check,
                    "radio" => Control::Radio(options),
                    "select" => {
                        if !options.contains(&value) {
                            options.insert(0, value.clone());
                        }
                        let index = options.iter().position(|s| s == &value).map(IndexPath::new);
                        let state = cx.new(|cx| {
                            SelectState::new(SearchableVec::new(options), index, window, cx)
                                .searchable(true)
                        });
                        cx.subscribe(&state, move |this, _, event: &SelectEvent<Picker>, cx| {
                            if let SelectEvent::Confirm(Some(v)) = event {
                                this.change(label, v.clone(), cx)
                            }
                        })
                        .detach();
                        Control::Select(state)
                    }
                    _ => {
                        let state =
                            cx.new(|cx| InputState::new(window, cx).default_value(value.clone()));
                        cx.subscribe(&state, move |this, input, event: &InputEvent, cx| {
                            if matches!(event, InputEvent::Change) {
                                let v = input.read(cx).value().to_string();
                                this.change(label, v, cx)
                            }
                        })
                        .detach();
                        Control::Text(state)
                    }
                };
                self.values.insert(label.into(), value);
                rows.push(Field { label, control });
            };
        let list = |s: &str| s.split(',').map(str::to_owned).collect::<Vec<_>>();
        let name = self.object.kind_and_name().1.to_owned();
        if !engine.is_mysql_family() {
            add("Name", name, "", vec![]);
            self.fields = rows;
            self.original = self.values.clone();
            return;
        }
        let first = data.remove("first").unwrap_or_default();
        let second = data.remove("second").unwrap_or_default();
        match &self.object {
            Object::Table(..) => {
                add("Name", name, "", vec![]);
                add("Comment", second, "", vec![]);
                add("Storage engine", first, "select", list(&data["engines"]));
                add(
                    "Collation",
                    data["collation"].clone(),
                    "select",
                    list(&data["collations"]),
                );
                add(
                    "Row format",
                    data["format"].clone(),
                    "select",
                    list("DEFAULT,DYNAMIC,COMPACT,COMPRESSED,REDUNDANT,FIXED"),
                );
                if let Some(n) = data.get("next") {
                    add("Next auto-increment", n.clone(), "", vec![]);
                }
                add("Checksum", data["checksum"].clone(), "check", vec![]);
                add(
                    "Apply collation",
                    "Table default".into(),
                    "radio",
                    list("Table default,Convert existing text"),
                );
            }
            Object::Database(..) => {
                let mut charsets: Vec<_> = data["collations"]
                    .split(',')
                    .filter_map(|c| c.split_once('_').map(|x| x.0.to_owned()))
                    .collect();
                charsets.dedup();
                add("Character set", first, "select", charsets);
                add("Collation", second, "select", list(&data["collations"]));
            }
            Object::Column(..) => {
                add("Name", name, "", vec![]);
                add(
                    "Type",
                    data["Type"].clone(),
                    "select",
                    list(
                        "tinyint,smallint,mediumint,int,bigint,decimal,float,double,char,varchar,text,mediumtext,longtext,binary,varbinary,blob,date,time,datetime,timestamp,year,json,bit",
                    ),
                );
                let mut charsets: Vec<_> = data["collations"]
                    .split(',')
                    .filter_map(|c| c.split_once('_').map(|x| x.0.to_owned()))
                    .collect();
                charsets.dedup();
                charsets.insert(0, "Inherit".into());
                let mut collations = list(&data["collations"]);
                collations.insert(0, "Inherit".into());
                for (k, opts) in [("Character set", charsets), ("Collation", collations)] {
                    if data[k].is_empty() {
                        data.insert(k.into(), "Inherit".into());
                    }
                    add(k, data[k].clone(), "select", opts);
                }
                for k in ["Length / precision", "Default", "Comment"] {
                    add(k, data[k].clone(), "", vec![]);
                }
                for k in ["Not null", "Unsigned", "Zero fill", "Auto increment"] {
                    add(k, data[k].clone(), "check", vec![]);
                }
                if !data["On update"].is_empty()
                    || matches!(data["Type"].as_str(), "timestamp" | "datetime")
                {
                    add(
                        "On update",
                        data["On update"].clone(),
                        "select",
                        list("CURRENT_TIMESTAMP,CURRENT_TIMESTAMP(6),"),
                    );
                }
            }
            Object::Event(..) => {
                add("Name", name, "", vec![]);
                add("Comment", second, "", vec![]);
                add("Status", first, "radio", list("ENABLED,DISABLED"));
            }
            Object::Function(..) | Object::Procedure(..) => {
                add("Comment", second, "", vec![]);
                add("SQL security", first, "radio", list("DEFINER,INVOKER"));
            }
            Object::Index(..) => {
                let opts = if engine.uses_ignored_indexes() {
                    "Unchanged,Ignored,Not ignored"
                } else {
                    "Unchanged,Visible,Invisible"
                };
                add("Visibility", "Unchanged".into(), "radio", list(opts));
            }
            Object::View(..) => add("SELECT statement", first, "", vec![]),
            _ => {}
        }
        self.fields = rows;
        if matches!(self.object, Object::Column(..)) {
            for k in ["On update", "Comment SQL", "Character set", "Collation"] {
                self.values.insert(k.into(), data[k].clone());
            }
        }
        self.original = self.values.clone();
    }

    fn auto_allowed(&self) -> bool {
        self.eligible
            && matches!(
                self.values["Type"].as_str(),
                "tinyint" | "smallint" | "mediumint" | "int" | "bigint"
            )
    }
    fn sql(&self) -> Result<String, String> {
        if self.loading {
            return Err("Loading properties…".into());
        }
        let v = &self.values;
        let changed = |k: &str| v.get(k) != self.original.get(k);
        if v == &self.original {
            return Err("No changes to preview.".into());
        }
        if !self.engine.is_mysql_family() {
            let name = v["Name"].trim();
            if name.is_empty() || name.contains('\0') {
                return Err("Enter a valid name.".into());
            }
            let name = self.engine.quote_identifier(name);
            return match &self.object {
                Object::Table(db, table) => Ok(format!(
                    "ALTER TABLE {} RENAME TO {name};",
                    self.engine.qualified_name(db, table)
                )),
                Object::Column(db, table, column) => Ok(format!(
                    "ALTER TABLE {} RENAME COLUMN {} TO {name};",
                    self.engine.qualified_name(db, table),
                    self.engine.quote_identifier(column)
                )),
                _ => Err("Choose a table or column.".into()),
            };
        }
        use Operation::*;
        let mut changes = vec![];
        let mut push = |key: &str, op| {
            if changed(key) {
                changes.push((op, v[key].clone(), String::new()));
            }
        };
        let mut security = None;
        match &self.object {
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
                let def = column_sql(v, &self.original, self.auto_allowed())?;
                return if changed("Name") {
                    build(&self.object, ColumnRename, &v["Name"], &def, false)
                } else {
                    build(&self.object, ColumnModify, &def, "", false)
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
                match v["Visibility"].as_str() {
                    "Ignored" => IndexIgnored,
                    "Not ignored" => IndexNotIgnored,
                    "Visible" => IndexVisible,
                    _ => IndexInvisible,
                },
            ),
            Object::View(..) => push("SELECT statement", ViewDefinition),
            _ => {}
        }
        combine(&self.object, &changes, security)
    }
}
pub(super) fn open(
    explorer: &mut Explorer,
    object: Object,
    engine: DatabaseEngine,
    window: &mut Window,
    cx: &mut Context<Explorer>,
) {
    if explorer.locked || explorer.selecting || !explorer.connect_allowed {
        return;
    }
    let ops = property_operations(&object, engine);
    if ops.is_empty() {
        return;
    }
    let Some(session) = explorer.connection.as_ref().map(|c| c.session.clone()) else {
        return;
    };
    let (kind, db, name) = match &object {
        Object::Database(db) => ("database", db.clone(), db.clone()),
        Object::Table(db, name) => ("table", db.clone(), name.clone()),
        Object::View(db, name) => ("view", db.clone(), name.clone()),
        Object::Function(db, name) => ("function", db.clone(), name.clone()),
        Object::Procedure(db, name) => ("procedure", db.clone(), name.clone()),
        Object::Event(db, name) => ("event", db.clone(), name.clone()),
        _ => ("other", String::new(), String::new()),
    };
    let owner = cx.weak_entity();
    let panel = cx.new(|_| AlterDialog {
        engine,
        object: object.clone(),
        fields: vec![],
        original: Values::new(),
        values: Values::new(),
        eligible: false,
        loading: true,
        error: None,
    });
    let (object_kind, object_name) = object.kind_and_name();
    let title = match &object {
        Object::Column(_, table, _) | Object::Index(_, table, _) => {
            format!("Alter {object_kind} · {table}.{object_name}")
        }
        _ => format!("Alter {object_kind} · {object_name}"),
    };
    let reader = session.clone();
    let task = cx.background_spawn(async move {
        if !engine.is_mysql_family() {
            return Ok(Values::new());
        }
        if let Object::Column(db, table, column) = object {
            let ddl = reader.table_ddl(&db, &table).map_err(|e| e.to_string())?;
            let mut data = column_values(&ddl, &column)?;
            let props = reader
                .explorer_properties("database", &db, &db)
                .map_err(|e| e.to_string())?;
            data.insert("collations".into(), props["collations"].clone());
            let metadata = reader
                .table_structure(&db, &table)
                .map_err(|e| e.to_string())?
                .metadata;
            if metadata
                .indexes
                .iter()
                .any(|i| i.columns.first() == Some(&column))
                && !metadata
                    .columns
                    .iter()
                    .any(|c| c.name != column && c.extra.contains("auto_increment"))
            {
                data.insert("eligible".into(), "true".into());
            }
            Ok(data)
        } else {
            reader
                .explorer_properties(kind, &db, &name)
                .map_err(|e| e.to_string())
        }
    });
    let handle = panel.clone();
    cx.spawn_in(window, async move |_, cx| {
        let result = task.await;
        let _ = handle.update_in(cx, |panel, window, cx| {
            match result {
                Ok(data) => {
                    panel.eligible = data.contains_key("eligible");
                    panel.setup(engine, data, window, cx);
                }
                Err(e) => panel.error = Some(e),
            }
            panel.loading = false;
            cx.notify();
        });
    })
    .detach();
    open_dialog(
        window,
        cx,
        title,
        gpui_kit::assets::IconName::SquarePen,
        px(760.),
        move |dialog, _, cx| {
            let handle = panel.clone();
            let owner = owner.clone();
            let session = session.clone();
            let review = dialog_action("alter-review", "Review SQL…")
                .disabled(panel.read(cx).sql().is_err())
                .primary()
                .on_click(move |_, window, cx| {
                    let Some(explorer) = owner.upgrade() else {
                        return;
                    };
                    let current = explorer.read(cx);
                    let problem = if current
                        .connection
                        .as_ref()
                        .is_none_or(|c| !Arc::ptr_eq(&c.session, &session))
                    {
                        Some("The connection changed. Close this dialog and try again.")
                    } else if current.locked || current.selecting || !current.connect_allowed {
                        Some(
                            "Finish the current operation or staged table edits before continuing.",
                        )
                    } else {
                        None
                    };
                    let result = handle.update(cx, |panel, cx| {
                        if let Some(message) = problem {
                            panel.error = Some(message.to_owned());
                            cx.notify();
                            return None;
                        }
                        // Invalid changes already have an explanation in the preview.
                        panel.sql().ok().map(|sql| (panel.object.clone(), sql))
                    });
                    if let Some((object, sql)) = result {
                        window.close_dialog(cx);
                        explorer.update(cx, |explorer, cx| {
                            explorer.confirm_action(object, sql, window, cx)
                        });
                    }
                });
            let footer = dialog_footer(cx)
                .child(crate::components::hint(
                    cx,
                    "Review the statement before you run it.",
                ))
                .child(div().flex_1())
                .child(
                    dialog_action("alter-cancel", "Cancel")
                        .ghost()
                        .on_click(|_, window, cx| window.close_dialog(cx)),
                )
                .child(review);
            dialog
                .overlay_closable(false)
                .on_ok(|_, _, _| false)
                .footer(footer)
                .child(panel.clone())
        },
    );
}

impl Render for AlterDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let preview = self.sql();
        let mut form = v_flex().w_full().p_1().gap_3();
        let mut checks = h_flex().gap_3().flex_wrap();
        let mut has_checks = false;
        for field in &self.fields {
            let k = field.label;
            let value = &self.values[k];
            if matches!(self.object, Object::Column(..))
                && matches!(k, "Character set" | "Collation")
                && !matches!(
                    self.values["Type"].as_str(),
                    "char"
                        | "varchar"
                        | "text"
                        | "longtext"
                        | "mediumtext"
                        | "tinytext"
                        | "enum"
                        | "set"
                )
                && value == "Inherit"
            {
                continue;
            }
            let control = match &field.control {
                Control::Text(state) => Input::new(state).small().aria_label(k).into_any_element(),
                Control::Select(state) => Select::new(state).small().into_any_element(),
                Control::Radio(opts) => {
                    let mut group = RadioGroup::horizontal(k)
                        .selected_index(opts.iter().position(|s| s == value));
                    for opt in opts {
                        group = group.child(
                            Radio::new(SharedString::from(format!("{k}-{opt}"))).label(opt.clone()),
                        );
                    }
                    let opts = opts.clone();
                    group
                        .on_change(cx.listener(move |this, i: &usize, _, cx| {
                            this.change(k, opts[*i].clone(), cx)
                        }))
                        .into_any_element()
                }
                Control::Check => {
                    if k == "Auto increment" && !self.auto_allowed() && value != "true" {
                        continue;
                    }
                    if matches!(k, "Unsigned" | "Zero fill")
                        && !matches!(
                            self.values["Type"].as_str(),
                            "tinyint"
                                | "smallint"
                                | "mediumint"
                                | "int"
                                | "bigint"
                                | "decimal"
                                | "float"
                                | "double"
                        )
                        && value != "true"
                    {
                        continue;
                    }
                    has_checks = true;
                    checks =
                        checks.child(Checkbox::new(k).label(k).checked(value == "true").on_click(
                            cx.listener(move |this, b: &bool, _, cx| {
                                this.change(k, b.to_string(), cx)
                            }),
                        ));
                    continue;
                }
            };
            form = form.child(
                h_flex()
                    .gap_4()
                    .child(div().w(px(165.)).child(k))
                    .child(div().min_w_0().flex_1().child(control)),
            );
        }
        if has_checks {
            form = form.child(
                h_flex()
                    .gap_4()
                    .child(div().w(px(165.)).child("Options"))
                    .child(checks),
            );
        }
        v_flex()
            .w_full()
            .gap_3()
            .pt_2()
            .child(
                div()
                    .id("modify-properties")
                    .max_h(px(275.))
                    .overflow_y_scroll()
                    .child(form),
            )
            .when_some(self.error.clone(), |panel, error| {
                panel.child(div().text_color(cx.theme().danger).child(error))
            })
            .child(
                h_flex()
                    .gap_2()
                    .child(icon(IconName::FileCode).text_color(cx.theme().link))
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("SQL preview"),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .id("alter-preview")
                    .h(px(105.))
                    .overflow_y_scroll()
                    .p_3()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().sidebar)
                    .when(preview.is_ok(), |r| {
                        r.font_family(cx.theme().mono_font_family.clone())
                    })
                    .when(preview.is_err(), |r| {
                        r.text_color(if self.values == self.original {
                            cx.theme().muted_foreground
                        } else {
                            cx.theme().danger
                        })
                    })
                    .child(preview.unwrap_or_else(|message| message)),
            )
    }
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
