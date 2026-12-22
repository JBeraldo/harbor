use crate::{connection::DatabaseEngine, session::DatabaseSession, sql::tokens};
impl DatabaseSession {
    pub fn explain_sql(&self, engine: DatabaseEngine, sql: &str) -> Result<String, &'static str> {
        let invalid = "Select a single read query to explain.";
        match engine {
            DatabaseEngine::Sqlite => {
                let plan = format!("EXPLAIN QUERY PLAN {sql}");
                self.read_only_query(&plan).then_some(plan).ok_or(invalid)
            }
            DatabaseEngine::Postgres => self
                .read_only_query(sql)
                .then(|| format!("EXPLAIN {sql}"))
                .ok_or(invalid),
            DatabaseEngine::MySql | DatabaseEngine::MariaDb => explain(sql),
        }
    }
}
pub fn confirm(sql: &str, engine: DatabaseEngine) -> bool {
    let destructive = |words: Vec<&str>| {
        words.iter().enumerate().any(|(i, word)| {
            if engine == DatabaseEngine::Sqlite
                && word.eq_ignore_ascii_case("REPLACE")
                && words.get(i + 1) == Some(&"(")
            {
                return false;
            }
            [
                "ALTER", "DELETE", "DROP", "RENAME", "REPLACE", "TRUNCATE", "UPDATE",
            ]
            .iter()
            .any(|keyword| word.eq_ignore_ascii_case(keyword))
        })
    };
    if engine == DatabaseEngine::Postgres {
        return crate::sql::postgres_tokens(sql).map_or(true, destructive);
    }
    if engine == DatabaseEngine::Sqlite {
        return crate::sql::sqlite_tokens(sql).map_or(true, destructive);
    }
    [true, false]
        .into_iter()
        .any(|escapes| tokens(sql, escapes).map_or(true, destructive))
}

fn explain(sql: &str) -> Result<String, &'static str> {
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn postgres_confirmation_observes_operators_and_comments() {
        assert!(confirm(
            "SELECT 1 # 2; DROP TABLE items",
            DatabaseEngine::Postgres
        ));
        assert!(!confirm(
            "SELECT 1 --DROP TABLE items",
            DatabaseEngine::Postgres
        ));
    }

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
        assert!(!confirm(
            "SELECT 'DELETE FROM users', `UPDATE` /* DROP */",
            DatabaseEngine::MySql
        ));
        for sql in [
            r"SELECT 'value\'; DELETE FROM users; SELECT '",
            "SELECT 1; /*M! DELETE */",
            "SELECT 1; /*! TRUNCATE */",
            "SELECT 1 --\x01'\n; DELETE FROM users",
            "SELECT 1 --\x7f'\n; DELETE FROM users",
        ] {
            assert!(confirm(sql, DatabaseEngine::MySql), "{sql}");
        }
    }

    #[test]
    fn sqlite_confirmation_recognizes_brackets_and_line_comments() {
        assert!(!confirm(
            "SELECT replace('abc', 'b', 'x')",
            DatabaseEngine::Sqlite
        ));
        assert!(confirm("REPLACE INTO t VALUES (1)", DatabaseEngine::Sqlite));
        assert!(!confirm(
            "SELECT [DROP] FROM t --DELETE",
            DatabaseEngine::Sqlite
        ));
        assert!(confirm(
            "SELECT [x#]; DELETE FROM t",
            DatabaseEngine::Sqlite
        ));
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
}
