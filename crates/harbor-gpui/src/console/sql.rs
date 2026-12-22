use gpui_kit::{
    App, Task, Window,
    component::input::{CompletionProvider, Rope},
};
use harbor_core::session::CompletionSchema;
use lsp_types::{CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse};
use std::{cell::RefCell, collections::BTreeMap, sync::Arc};

use harbor_core::sql::tokens;

#[derive(Default)]
pub struct Completions(pub RefCell<Arc<CompletionSchema>>);

const KEYWORDS: &str = "SELECT FROM WHERE GROUP BY HAVING ORDER LIMIT OFFSET JOIN LEFT RIGHT INNER OUTER CROSS AS ON WITH UNION ALL DISTINCT AND OR NOT IN EXISTS IS NULL IFNULL COALESCE CASE WHEN THEN ELSE END ASC DESC LIKE BETWEEN COUNT MAX MIN SUM AVG NOW INSERT INTO VALUES SET UPDATE DELETE CREATE DATABASE TABLE INDEX VIEW DROP ALTER SHOW DESCRIBE EXPLAIN USE BEGIN START TRANSACTION COMMIT ROLLBACK RETURNING";

// Inspect both sides of the caret, keeping aliases local to their query block.
fn alias<'a>(source: &'a str, offset: usize, name: &str) -> Option<&'a str> {
    let words = tokens(source, true).ok()?;
    let mut scopes = vec![Vec::new()];
    let mut parents = vec![None];
    let mut current = 0;
    let mut selected = 0;
    for word in words {
        let start = word.as_ptr() as usize - source.as_ptr() as usize;
        match word {
            ";" => {
                if start >= offset {
                    break;
                }
                scopes = vec![Vec::new()];
                parents = vec![None];
                current = 0;
            }
            "(" => {
                parents.push(Some(current));
                current = scopes.len();
                scopes.push(Vec::new());
            }
            ")" => current = parents[current].unwrap_or(0),
            _ => scopes[current].push(word),
        }
        if start < offset {
            selected = current;
        }
    }
    loop {
        let scope = &scopes[selected];
        for (i, word) in scope.iter().enumerate() {
            if !["FROM", "JOIN", "UPDATE"]
                .iter()
                .any(|kw| word.eq_ignore_ascii_case(kw))
            {
                continue;
            }
            let mut j = i + 1;
            if scope.get(j + 1) == Some(&".") {
                j += 2
            }
            let Some(table) = scope.get(j) else { continue };
            j += 1;
            if scope.get(j).is_some_and(|w| w.eq_ignore_ascii_case("AS")) {
                j += 1
            }
            if scope
                .get(j)
                .is_some_and(|w| w.trim_matches('`').eq_ignore_ascii_case(name))
            {
                return Some(table.trim_matches('`'));
            }
        }
        selected = parents[selected]?;
    }
}

impl Completions {
    pub(crate) fn items(&self, source: &str, offset: usize) -> Vec<CompletionItem> {
        let prefix = source.get(..offset).unwrap_or("");
        let schema = self.0.borrow();
        let is_ident = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
        let word = prefix.rsplit(|c| !is_ident(c)).next().unwrap_or("");
        let qualifier = prefix[..prefix.len() - word.len()]
            .strip_suffix('.')
            .map(|prefix| {
                prefix
                    .trim_end_matches('`')
                    .rsplit(|c| !is_ident(c))
                    .next()
                    .unwrap_or("")
            });
        let table_context = qualifier.is_none()
            && prefix[..prefix.len() - word.len()]
                .split_whitespace()
                .next_back()
                .is_some_and(|prev| {
                    ["FROM", "JOIN", "UPDATE", "INTO"]
                        .iter()
                        .any(|k| k.eq_ignore_ascii_case(prev))
                });
        let word = word.to_lowercase();
        let mut items = BTreeMap::new();
        let mut add = |name: &str, kind, detail: &str| {
            if name.to_lowercase().starts_with(&word) {
                items
                    .entry(name.to_string())
                    .or_insert_with(|| CompletionItem {
                        label: name.to_owned(),
                        kind: Some(kind),
                        detail: Some(detail.to_owned()),
                        ..Default::default()
                    });
            }
        };
        let qualified = qualifier.and_then(|name| {
            let name = alias(source, offset, name).unwrap_or(name);
            schema
                .iter()
                .find(|(table, _)| table.eq_ignore_ascii_case(name))
        });
        if let Some((table, columns)) = qualified {
            for name in columns {
                add(name, CompletionItemKind::FIELD, table);
            }
        } else if table_context {
            for table in schema.keys() {
                add(table, CompletionItemKind::CLASS, "Table");
            }
        } else if qualifier.is_none() {
            for (table, columns) in schema.iter() {
                add(table, CompletionItemKind::CLASS, "Table");
                for name in columns {
                    add(name, CompletionItemKind::FIELD, table);
                }
            }
            for name in KEYWORDS.split_whitespace() {
                add(name, CompletionItemKind::KEYWORD, "SQL");
            }
        }
        items.into_values().collect()
    }
}

impl CompletionProvider for Completions {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        _: CompletionContext,
        _: &mut Window,
        _: &mut App,
    ) -> Task<gpui::Result<CompletionResponse>> {
        let source = text.to_string();
        Task::ready(Ok(CompletionResponse::Array(self.items(&source, offset))))
    }
    fn is_completion_trigger(&self, _: usize, new_text: &str, _: &mut App) -> bool {
        new_text
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$'))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aliases_respect_caret_and_scope() {
        let sql =
            "SELECT u. FROM db.users AS `u` JOIN orders o ON o.id=u.id; SELECT u. FROM other u";
        assert_eq!(alias(sql, 9, "u"), Some("users"));
        assert_eq!(alias(sql, 9, "o"), Some("orders"));
        assert_eq!(alias(sql, sql.len(), "u"), Some("other"));
        let nested = "SELECT (SELECT u. FROM inner_t u) FROM outer_t u";
        assert_eq!(alias(nested, 17, "u"), Some("inner_t"));
        assert_eq!(alias(nested, nested.len(), "u"), Some("outer_t"));
    }
    #[test]
    fn completion_uses_qualified_table() {
        let completions = Completions::default();
        Arc::make_mut(&mut completions.0.borrow_mut())
            .insert("first".into(), vec!["name".into(), "tenant".into()]);
        let labels = completions
            .items("SELECT first.", 13)
            .into_iter()
            .map(|item| item.label)
            .collect::<Vec<_>>();
        assert_eq!(labels, ["name", "tenant"]);
        let sql = "SELECT a. FROM first AS a";
        assert_eq!(completions.items(sql, 9).len(), 2);
        let sql = "SELECT * FROM ";
        assert_eq!(completions.items(sql, sql.len()).len(), 1);
    }
}
