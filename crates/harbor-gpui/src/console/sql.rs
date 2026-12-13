//! SQL tools mirror the two possible server backslash modes. The session's
//! sql_mode can be changed by an earlier statement in the same console.
use gpui_kit::{
    App, Task, Window,
    component::input::{CompletionProvider, Rope},
};
use harbor_core::connection::DatabaseEngine;
use lsp_types::{CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse};
use std::{cell::RefCell, collections::BTreeMap};

fn tokens(sql: &str, escapes: bool) -> Result<Vec<&str>, &'static str> {
    let s = sql.as_bytes();
    let mut words = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let start = i;
        match s[i] {
            b'/' if s[i..].starts_with(b"/*") => {
                if s[i..].starts_with(b"/*!") || s[i..].starts_with(b"/*M!") {
                    return Err("Select a query without executable comments to explain.");
                }
                let end = sql[i + 2..].find("*/").ok_or("Unclosed SQL comment.")?;
                i += end + 4;
            }
            b'#' | b'-'
                if s[i] == b'#'
                    || (s[i..].starts_with(b"--")
                        && s.get(i + 2).is_none_or(|b| *b <= 32 || *b == 127)) =>
            {
                i += sql[i..].find('\n').unwrap_or(s.len() - i);
            }
            quote @ (b'\'' | b'"' | b'`') => {
                i += 1;
                loop {
                    let &b = s.get(i).ok_or("Unclosed SQL string or identifier.")?;
                    i += 1;
                    if escapes && b == b'\\' && quote != b'`' {
                        i += 1;
                    } else if b == quote {
                        if s.get(i) == Some(&quote) {
                            i += 1;
                        } else {
                            break;
                        }
                    }
                }
                words.push(&sql[start..i]);
            }
            b if b.is_ascii_whitespace() => i += 1,
            b if b.is_ascii_alphabetic() || b == b'_' => {
                i += 1;
                while i < s.len() && (s[i].is_ascii_alphanumeric() || matches!(s[i], b'_' | b'$')) {
                    i += 1;
                }
                words.push(&sql[start..i]);
            }
            _ => {
                i += 1;
                while !sql.is_char_boundary(i) {
                    i += 1;
                }
                words.push(&sql[start..i]);
            }
        }
    }
    Ok(words)
}

pub fn confirm(sql: &str) -> bool {
    [true, false].into_iter().any(|escapes| {
        tokens(sql, escapes).map_or(true, |words| {
            words.iter().any(|word| {
                [
                    "ALTER", "DELETE", "DROP", "RENAME", "REPLACE", "TRUNCATE", "UPDATE",
                ]
                .iter()
                .any(|keyword| word.eq_ignore_ascii_case(keyword))
            })
        })
    })
}

pub fn explain(sql: &str) -> Result<String, &'static str> {
    for escapes in [true, false] {
        let mut words = tokens(sql, escapes)?;
        if words.last() == Some(&";") {
            words.pop();
        }
        if !words.first().is_some_and(|word| {
            word.eq_ignore_ascii_case("SELECT") || word.eq_ignore_ascii_case("WITH")
        }) || words.contains(&";")
        {
            return Err("Select a single SELECT or WITH query to explain.");
        }
    }
    Ok(format!("EXPLAIN {}", sql.trim()))
}

pub fn format(sql: &str, engine: Option<&DatabaseEngine>) -> String {
    let formatted = sqlformat::format(
        sql,
        &sqlformat::QueryParams::None,
        &sqlformat::FormatOptions {
            uppercase: Some(true),
            ..Default::default()
        },
    );
    if !matches!(engine, Some(DatabaseEngine::MariaDb)) {
        return formatted;
    }
    // RETURNING is a top-level MariaDB clause, but the generic formatter
    // treats it as an identifier. Never rewrite quoted text or comments.
    let Ok(words) = tokens(&formatted, true) else {
        return formatted;
    };
    if !words.first().is_some_and(|w| {
        ["INSERT", "REPLACE", "DELETE"]
            .iter()
            .any(|k| w.eq_ignore_ascii_case(k))
    }) {
        return formatted;
    }
    let Some(word) = words
        .into_iter()
        .find(|w| w.eq_ignore_ascii_case("RETURNING"))
    else {
        return formatted;
    };
    let start = word.as_ptr() as usize - formatted.as_ptr() as usize;
    format!(
        "{}\nRETURNING\n  {}",
        formatted[..start].trim_end(),
        formatted[start + word.len()..].trim_start()
    )
}

pub type Schema = BTreeMap<String, Vec<String>>;

#[derive(Default)]
pub struct Completions(pub RefCell<Schema>);

const KEYWORDS: &str = "SELECT FROM WHERE GROUP BY HAVING ORDER LIMIT OFFSET JOIN LEFT RIGHT INNER OUTER CROSS AS ON WITH UNION ALL DISTINCT AND OR NOT IN EXISTS IS NULL IFNULL COALESCE CASE WHEN THEN ELSE END ASC DESC LIKE BETWEEN COUNT MAX MIN SUM AVG NOW INSERT INTO VALUES SET UPDATE DELETE CREATE DATABASE TABLE INDEX VIEW DROP ALTER SHOW DESCRIBE EXPLAIN USE BEGIN START TRANSACTION COMMIT ROLLBACK RETURNING";

impl Completions {
    fn items(&self, prefix: &str) -> Vec<CompletionItem> {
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
            schema
                .iter()
                .find(|(table, _)| table.eq_ignore_ascii_case(name))
        });
        if let Some((table, columns)) = qualified {
            for name in columns {
                add(name, CompletionItemKind::FIELD, table);
            }
        } else {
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
        Task::ready(Ok(CompletionResponse::Array(
            self.items(source.get(..offset).unwrap_or("")),
        )))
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
    fn explain_requires_one_select_in_both_sql_modes() {
        for sql in [
            "SELECT 1; DELETE FROM users",
            "/*! DELETE */ SELECT 1",
            "SELECT 1 /*M! + 1 */",
            "EXPLAIN ANALYZE SELECT 1",
            "UPDATE users SET a=2",
            "SELECT 'unclosed",
            r"SELECT 'value\'; DELETE FROM users; SELECT '",
        ] {
            assert!(explain(sql).is_err(), "{sql}");
        }
        let safe = "SELECT ';' AS value; -- trailing comment";
        assert_eq!(explain(safe).unwrap(), format!("EXPLAIN {safe}"));
        assert!(explain("/* comment */ WITH x AS (SELECT 1) SELECT * FROM x;").is_ok());
    }

    #[test]
    fn confirmation_skips_ordinary_comments_and_handles_control_whitespace() {
        assert!(!confirm("SELECT 'DELETE FROM users', `UPDATE` /* DROP */"));
        for sql in [
            r"SELECT 'value\'; DELETE FROM users; SELECT '",
            "SELECT 1; /*M! DELETE */",
            "SELECT 1; /*! TRUNCATE */",
            "SELECT 1 --\x01'\n; DELETE FROM users",
            "SELECT 1 --\x7f'\n; DELETE FROM users",
        ] {
            assert!(confirm(sql), "{sql}");
        }
    }

    #[test]
    fn format_mariadb_returning_preserves_literals() {
        let sql = format(
            "insert into t values ('returning') returning id;",
            Some(&DatabaseEngine::MariaDb),
        );
        assert!(sql.contains("\nRETURNING\n"));
        assert!(sql.contains("'returning'"));
    }

    #[test]
    fn completion_uses_qualified_table() {
        let completions = Completions::default();
        completions
            .0
            .borrow_mut()
            .insert("first".into(), vec!["name".into(), "tenant".into()]);
        let labels = completions
            .items("SELECT first.")
            .into_iter()
            .map(|item| item.label)
            .collect::<Vec<_>>();
        assert_eq!(labels, ["name", "tenant"]);
    }
}
