use harbor_core::table::metadata::{ForeignKey, TableMetadata};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt::Write,
};

pub type Schema = BTreeMap<String, TableMetadata>;
pub type Selection = BTreeSet<String>;

fn label(value: &str) -> String {
    if value.starts_with(char::is_alphanumeric)
        && value.ends_with(char::is_alphanumeric)
        && value.chars().all(|c| c.is_alphanumeric() || c == '_')
    {
        return value.into();
    }
    let clean: String = value
        .chars()
        .map(|c| if c.is_ascii_control() { ' ' } else { c })
        .collect();
    let mut text = String::new();
    for (i, c) in clean.char_indices() {
        let is_directive = c.eq_ignore_ascii_case(&'d')
            && clean[i..]
                .get(..10)
                .is_some_and(|s| s.eq_ignore_ascii_case("direction "))
            && clean[i + 10..].trim_start().get(..2).is_some_and(|dir| {
                matches!(dir.to_ascii_uppercase().as_str(), "LR" | "RL" | "TB" | "BT")
            });
        if !is_directive && (c.is_alphanumeric() || " (),".contains(c)) {
            text.push(c)
        } else {
            let _ = write!(text, "#{};", u32::from(c));
        }
    }
    text
}

fn unique(table: &TableMetadata, cols: &[String]) -> bool {
    table.indexes.iter().any(|index| {
        index.unique
            && !index.columns.is_empty()
            && index
                .columns
                .iter()
                .all(|c| c != "(expression)" && cols.contains(c))
    })
}

fn primary(table: &TableMetadata, name: &str) -> bool {
    table
        .indexes
        .iter()
        .find(|idx| idx.name == "PRIMARY")
        .is_some_and(|pk| pk.columns.iter().any(|c| c == name))
}

pub fn markers(table: &TableMetadata, name: &str) -> &'static str {
    match (
        primary(table, name),
        table
            .foreign_keys
            .iter()
            .any(|key| key.columns.iter().any(|c| c == name)),
    ) {
        (true, true) => " PK, FK",
        (true, false) => " PK",
        (false, true) => " FK",
        _ => "",
    }
}

pub fn relation(parent: &TableMetadata, child: &TableMetadata, key: &ForeignKey) -> String {
    let optional = child
        .columns
        .iter()
        .any(|c| c.nullable && key.columns.contains(&c.name));
    let from = match (unique(parent, &key.referenced_columns), optional) {
        (true, true) => "|o",
        (true, false) => "||",
        (false, true) => "}o",
        (false, false) => "}|",
    };
    let line = if key.columns.iter().all(|c| primary(child, c)) {
        "--"
    } else {
        ".."
    };
    let to = if unique(child, &key.columns) {
        "o|"
    } else {
        "o{"
    };
    format!("{from}{line}{to}")
}

pub fn source(database: &str, schema: &Schema, selection: &Selection, details: bool) -> String {
    let ids: HashMap<_, _> = selection.iter().enumerate().map(|(i, k)| (k, i)).collect();
    let mut output = String::from("erDiagram\n  accTitle: Entity relationship diagram");
    for (i, name) in selection.iter().enumerate() {
        let _ = write!(output, "\n  table_{i}[\"{}\"]", label(name));
        if details {
            let table = &schema[name];
            output.push_str(" {");
            for col in &table.columns {
                let _ = write!(
                    output,
                    "\n    `{}` `{}`{}",
                    label(&col.column_type),
                    label(&col.name),
                    markers(table, &col.name)
                );
            }
            output.push_str("\n  }");
        }
    }
    for (i, name) in selection.iter().enumerate() {
        let child = &schema[name];
        for key in &child.foreign_keys {
            if key.referenced_qualifier() != database {
                continue;
            }
            if let Some(parent) = ids.get(&key.referenced_table) {
                let kind = relation(&schema[&key.referenced_table], child, key);
                let _ = write!(
                    output,
                    "\n  table_{parent} {kind} table_{i} : \"{}\"",
                    label(&key.name)
                );
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use harbor_core::table::metadata::ColumnInfo;

    #[test]
    fn labels_stay_inside_mermaid_text() {
        assert_eq!(label("my_orders"), "my_orders");
        assert_eq!(label("my_\n\"x`"), "my#95; #34;x#96;");
        assert_eq!(label("direction LR"), "#100;irection LR");
        assert_eq!(label("中文"), "中文");
    }

    #[test]
    fn selection_limits_entities_and_links_to_current_database() {
        let child = TableMetadata {
            columns: vec![ColumnInfo {
                name: "a".into(),
                column_type: "int".into(),
                nullable: true,
                default_value: None,
                extra: String::new(),
            }],
            foreign_keys: vec![ForeignKey {
                name: "x".into(),
                columns: vec!["a".into()],
                referenced_schema: None,
                referenced_database: "main".into(),
                referenced_table: "parent".into(),
                referenced_columns: vec!["id".into()],
            }],
            ..Default::default()
        };
        let schema = Schema::from([
            ("child".into(), child),
            ("parent".into(), TableMetadata::default()),
        ]);
        let mut selected = Selection::from(["child".into()]);
        let one = source("main", &schema, &selected, true);
        assert!(!one.contains("parent"));
        assert!(one.contains("`a` FK"));
        selected.insert("parent".into());
        assert!(source("main", &schema, &selected, true).contains("table_1 }o..o{ table_0"));
        assert!(!source("other", &schema, &selected, true).contains("table_1 }o"));
        assert!(!source("main", &schema, &selected, false).contains("`a`"));
    }
}
