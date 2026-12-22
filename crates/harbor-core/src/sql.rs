pub mod console;
use crate::error::DatabaseError;

pub fn quote_standard_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

// A filter must stay inside its enclosing parentheses.
pub(crate) fn validate_filter(filter: &str, postgres: bool) -> Result<(), DatabaseError> {
    if filter.len() > 2_000 {
        return Err(DatabaseError::Validation(
            "Filter expression is too long".into(),
        ));
    }
    let mut rest = filter;
    let mut depth = 0;
    let invalid = || {
        DatabaseError::Validation(
            "Enter one filter expression without comments or parameters.".into(),
        )
    };
    let tokens = if postgres {
        postgres_tokens(filter)
    } else {
        sqlite_tokens(filter)
    };
    for token in tokens.map_err(|_| invalid())? {
        // The tokenizer omits comments. Only whitespace may separate tokens here.
        rest = rest.trim_start().strip_prefix(token).ok_or_else(invalid)?;
        match token {
            "(" => depth += 1,
            ")" if depth > 0 => depth -= 1,
            ")" | ";" | "$" | "\0" => return Err(invalid()),
            "?" | ":" | "@" if !postgres => return Err(invalid()),
            _ => {}
        }
    }
    if depth != 0 || !rest.trim().is_empty() {
        return Err(invalid());
    }
    Ok(())
}

pub fn quote_identifier(identifier: &str) -> String {
    format!("`{}`", identifier.replace('`', "``"))
}

pub fn tokens(sql: &str, escapes: bool) -> Result<Vec<&str>, &'static str> {
    tokenize(sql, Dialect::MySql { escapes })
}

pub fn sqlite_tokens(sql: &str) -> Result<Vec<&str>, &'static str> {
    tokenize(sql, Dialect::Sqlite)
}

/// Conservative tokens for PostgreSQL safety checks. Unsupported quoting
/// must prompt for confirmation or reject an operation that requires a read.
pub fn postgres_tokens(sql: &str) -> Result<Vec<&str>, &'static str> {
    tokenize(sql, Dialect::Postgres)
}

enum Dialect {
    MySql { escapes: bool },
    Sqlite,
    Postgres,
}

fn tokenize(sql: &str, dialect: Dialect) -> Result<Vec<&str>, &'static str> {
    let mysql = matches!(dialect, Dialect::MySql { .. });
    let escapes = matches!(dialect, Dialect::MySql { escapes: true });
    let postgres = matches!(dialect, Dialect::Postgres);
    let s = sql.as_bytes();
    let mut words = Vec::new();
    let mut i = 0;
    while i < s.len() {
        let start = i;
        match s[i] {
            b'$' | b'`' | 0 if postgres => return Err("Ambiguous PostgreSQL quoting."),
            b'/' if s[i..].starts_with(b"/*") => {
                if mysql && (s[i..].starts_with(b"/*!") || s[i..].starts_with(b"/*M!")) {
                    return Err("Select a query without executable comments to explain.");
                }
                let end = sql[i + 2..].find("*/").ok_or("Unclosed SQL comment.")?;
                if postgres && sql[i + 2..i + 2 + end].contains("/*") {
                    return Err("Nested PostgreSQL comments require manual review.");
                }
                i += end + 4;
            }
            b'#' | b'-'
                if (mysql && s[i] == b'#')
                    || (s[i..].starts_with(b"--")
                        && (!mysql || s.get(i + 2).is_none_or(|b| *b <= 32 || *b == 127))) =>
            {
                let end = if postgres {
                    sql[i..].find(['\n', '\r'])
                } else {
                    sql[i..].find('\n')
                };
                i += end.unwrap_or(s.len() - i);
            }
            b'[' if matches!(dialect, Dialect::Sqlite) => {
                i += sql[i..].find(']').ok_or("Unclosed SQLite identifier.")? + 1;
                words.push(&sql[start..i]);
            }
            quote @ (b'\'' | b'"' | b'`') => {
                i += 1;
                loop {
                    let &b = s.get(i).ok_or("Unclosed SQL string or identifier.")?;
                    i += 1;
                    if postgres && b == b'\\' && quote == b'\'' {
                        return Err("Backslash escapes require manual review.");
                    }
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

#[test]
fn read_only_restricts_batches_and_side_effects() {
    for sql in [
        "SELECT 1; DELETE FROM t",
        "SELECT 1 INTO OUTFILE 'file'",
        "/*! DROP TABLE t */",
        "SET TRANSACTION READ WRITE",
        "WITH c AS (SELECT 1) UPDATE t SET a=1",
        "CALL p()",
        "SELECT 'x\\'; DROP TABLE t; -- '",
    ] {
        assert!(!read_only_query(sql), "{sql}");
    }
    for sql in [
        "SELECT 'DELETE';",
        "SHOW TABLES",
        "EXPLAIN SELECT * FROM t",
        "WITH c AS (SELECT 1) SELECT * FROM c",
    ] {
        assert!(read_only_query(sql), "{sql}");
    }
}

/// Conservative client guard. Server grants remain the authority for functions and external effects.
pub fn read_only_query(sql: &str) -> bool {
    [true, false].into_iter().all(|escapes| {
        let Ok(mut words) = tokens(sql, escapes) else {
            return false;
        };
        if words.last() == Some(&";") {
            words.pop();
        }
        words.first().is_some_and(|w| {
            [
                "SELECT", "SHOW", "DESCRIBE", "DESC", "EXPLAIN", "WITH", "USE", "COMMIT",
                "ROLLBACK",
            ]
            .iter()
            .any(|k| w.eq_ignore_ascii_case(k))
        }) && !words.iter().any(|w| {
            [
                ";",
                "INTO",
                "UPDATE",
                "DELETE",
                "REPLACE",
                "INSERT",
                "LOAD",
                "CALL",
                "DO",
                "CREATE",
                "DROP",
                "ALTER",
                "TRUNCATE",
                "ANALYZE",
                "LOCK",
                "GET_LOCK",
                "RELEASE_LOCK",
                "NEXTVAL",
                "SETVAL",
                "PROCEDURE",
                "FOR",
            ]
            .iter()
            .any(|k| w.eq_ignore_ascii_case(k))
        })
    })
}

#[test]
fn only_unambiguous_reads_preserve_schema() {
    for sql in [
        "SELECT * FROM t;",
        "show tables",
        "SELECT ';' /* comment */",
        "SELECT 1",
    ] {
        assert!(preserves_schema(sql), "{sql}");
    }
    for sql in [
        "SELECT 1; DROP TABLE t",
        "/*! ALTER TABLE t */",
        "CALL p()",
        "USE other_db",
        "SELECT 'unfinished",
        "SET sql_mode='ANSI'",
        "SELECT 1; SELECT 2",
        "ROLLBACK",
    ] {
        assert!(!preserves_schema(sql), "{sql}");
    }
}

// Cache hint only. Keep invalidating on batches, session changes and ambiguous SQL.
pub(crate) fn preserves_schema(sql: &str) -> bool {
    sql.split_ascii_whitespace().next().is_some_and(|word| {
        ["SELECT", "SHOW", "DESCRIBE", "DESC"]
            .iter()
            .any(|k| word.eq_ignore_ascii_case(k))
    }) && read_only_query(sql)
}

#[cfg(test)]
proptest::proptest! {
    #[test]
    fn identifiers_round_trip_through_the_tokenizer(name in ".{1,100}") {
        let quoted = quote_identifier(&name);
        for escapes in [true,false] {
            let parsed = tokens(&quoted, escapes).unwrap();
            proptest::prop_assert_eq!(parsed, vec![quoted.as_str()]);
        }
        proptest::prop_assert_eq!(quoted[1..quoted.len()-1].replace("``", "`"),name);
    }
}
