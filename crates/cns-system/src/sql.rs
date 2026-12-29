//! How each kind of database wants to get a query and its values.

use std::borrow::Cow;
use std::fmt::Write;

use cns_vm::{Refused, SqlError, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    Sqlite,
    Postgres,
    Mysql,
}

impl Dialect {
    pub fn name(self) -> &'static str {
        match self {
            Dialect::Sqlite => "SQLite",
            Dialect::Postgres => "PostgreSQL",
            Dialect::Mysql => "MySQL",
        }
    }
}

/// The values of a query in SQLite are called `:cns1`, `:cns2` and so on. That is how to notice
/// if a program has placeholders of its own.
pub const PREFIX: &str = ":cns";

/// The steps that a database has not had yet. Those that it has had must not be other ones.
pub fn new_steps<'a>(had: &[String], steps: &'a [&'a str]) -> Result<&'a [&'a str], SqlError> {
    // Moving the lines of a query to the right does not change it.
    let words = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    for (i, (had, step)) in had.iter().zip(steps).enumerate() {
        if words(had) != words(step) {
            return Err(failed(format!(
                "step {} is not the one that this database has had; to change something, add a \
                 new step at the end",
                i + 1
            )));
        }
    }
    steps.get(had.len()..).ok_or_else(|| {
        failed(format!(
            "this database has had {} steps, but the program only knows {}, so the program is too \
             old for it",
            had.len(),
            steps.len()
        ))
    })
}

/// What went wrong in a step. It does not matter what kind of error it is, unless trying again or
/// looking what has happened can help.
pub fn in_step(position: usize, error: Refused) -> Refused {
    let why = match error {
        Refused::Error(SqlError::Exists(what)) => {
            format!("there are already rows with the same {what}")
        }
        Refused::Error(SqlError::NotAllowed(why) | SqlError::Failed(why)) => why,
        Refused::NoRoom | Refused::NoSteps => "this takes too much memory or time".to_string(),
        other => return other,
    };
    failed(format!("step {position}: {why}")).into()
}

/// The text of a query with a placeholder for each value, and the values. What the database has
/// no type for became something that it has.
pub fn render<'v>(
    dialect: Dialect,
    texts: &[&str],
    values: &'v [Value],
) -> Result<(String, Vec<Cow<'v, Value>>), SqlError> {
    let mut texts = texts.iter();
    // The compiler always makes one more text than values.
    let mut query = texts.next().copied().unwrap_or_default().to_string();
    let mut sent = Vec::new();
    for (value, after) in values.iter().zip(texts) {
        // Something such as `limit$1` would be a name.
        if query.ends_with(is_in_name) {
            query.push(' ');
        }
        let mut end = "";
        if let Value::Empty(kind) = value {
            query += &nothing(dialect, kind);
        } else if *value == Value::Null && dialect != Dialect::Sqlite {
            // PostgreSQL would ask for the type of a placeholder, and there is none. In MySQL, no
            // placeholder can come after `is`.
            query += "null";
        } else {
            end = compare_with(dialect, &mut query);
            sent.push(in_dialect(dialect, value)?);
            // Writing to a String cannot fail.
            let _ = match dialect {
                Dialect::Sqlite => write!(query, "{PREFIX}{}", sent.len()),
                Dialect::Postgres => write!(query, "${}", sent.len()),
                Dialect::Mysql => write!(query, "{}", place_in_mysql(value, &query, after)),
            };
        }
        query += end;
        // In SQLite, `(` and `:` can also belong to the name of a placeholder.
        if after.starts_with(|c| is_in_name(c) || c == '(' || c == ':') {
            query.push(' ');
        }
        query += after;
    }
    if query.contains('\0') {
        return Err(failed("there is a NUL character in the query"));
    }
    Ok((query, sent))
}

/// MySQL chooses the type of a placeholder itself, and `select ?` gives a text for every value. So
/// the query says which type it has. This does not keep MySQL from using an index.
fn place_in_mysql(value: &Value, before: &str, after: &str) -> Cow<'static, str> {
    Cow::Borrowed(match value {
        Value::Int(_) if needs_plain_place(before, after) => "?",
        Value::Int(_) | Value::Bool(_) => "cast(? as signed)",
        Value::Float(_) => "cast(? as double)",
        Value::Date(_) => "cast(? as date)",
        Value::Time(_) => "cast(? as datetime(6))",
        Value::Json(_) => "cast(? as json)",
        Value::Bytes(_) => "cast(? as binary)",
        Value::Decimal(text) => {
            let digits = text.split_once('.').map_or(0, |(_, after)| after.len());
            return Cow::Owned(format!("cast(? as decimal(65, {digits}))"));
        }
        Value::Text(_) | Value::Null | Value::Empty(_) => "?",
    })
}

/// In a few places, MySQL takes a number or a placeholder, but nothing that has to be calculated.
fn needs_plain_place(before: &str, after: &str) -> bool {
    let last_word = |text: &str| {
        let text = text.trim_end();
        let start = text.rfind(|c| !is_in_name(c)).map_or(0, |at| {
            at + text[at..].chars().next().map_or(0, char::len_utf8)
        });
        text[start..].to_ascii_lowercase()
    };
    let after = after.trim_start();
    let end = after.find(|c| !is_in_name(c)).unwrap_or(after.len());
    if matches!(
        &*after[..end].to_ascii_lowercase(),
        "preceding" | "following"
    ) {
        return true;
    }
    // As in `limit 5, 10`.
    let start = before.trim_end().strip_suffix(',');
    let start = start.map(|start| start.trim_end().trim_end_matches(is_in_name));
    let start = start.map(|start| start.strip_suffix('?').unwrap_or(start));
    if matches!(&*last_word(before), "limit" | "offset")
        || start.is_some_and(|start| last_word(start) == "limit")
    {
        return true;
    }
    // The function that it is for: `lag(price, 2)`.
    let mut open = 0;
    let bracket = before.char_indices().rev().find(|(_, c)| {
        open += match c {
            '(' => 1,
            ')' => -1,
            _ => 0,
        };
        open == 1
    });
    bracket.is_some_and(|(at, _)| {
        matches!(
            &*last_word(&before[..at]),
            "lag" | "lead" | "ntile" | "nth_value"
        )
    })
}

/// `a is ${value}` is true if both are the same, also if both are `null`. Only SQLite says it like
/// this, so the end of the query changes for the others. Gives what has to come after the value.
fn compare_with(dialect: Dialect, query: &mut String) -> &'static str {
    /// What comes before this word, if it is the last one.
    fn before<'q>(query: &'q str, word: &str) -> Option<&'q str> {
        let query = query.trim_end();
        let at = query.len().checked_sub(word.len())?;
        let (before, last) = query.split_at_checked(at)?;
        let is_word = !before.ends_with(|c| is_in_name(c) || c == '.');
        (is_word && last.eq_ignore_ascii_case(word)).then_some(before)
    }
    let without_not = before(query, "not");
    let Some(start) = before(without_not.unwrap_or(query), "is") else {
        return "";
    };
    let (is, end) = match (dialect, without_not.is_some()) {
        (Dialect::Sqlite, _) => return "",
        (Dialect::Postgres, false) => ("is not distinct from ", ""),
        (Dialect::Postgres, true) => ("is distinct from ", ""),
        // This is the same as `(a <=> value) = 0`.
        (Dialect::Mysql, not) => ("<=> ", if not { " = 0" } else { "" }),
    };
    let size = start.len();
    query.truncate(size);
    *query += is;
    end
}

fn is_in_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '$' || !c.is_ascii()
}

/// What is wrong with a value that no String can have.
pub const TEXT_TOO_LONG: &str = "this text is longer than a String can be";

/// The same for Bytes.
pub const TOO_MANY_BYTES: &str = "these are more bytes than Bytes can have";

pub fn failed(why: impl Into<String>) -> SqlError {
    SqlError::Failed(why.into())
}

/// A query without rows, which stands for a List without values. There are always brackets
/// around it.
fn nothing(dialect: Dialect, kind: &Value) -> String {
    let null = match (dialect, kind) {
        // It would take the null for a text, and not compare that with a number.
        (Dialect::Postgres, Value::Int(_)) => "null::bigint",
        (Dialect::Postgres, Value::Float(_)) => "null::double precision",
        (Dialect::Postgres, Value::Bool(_)) => "null::boolean",
        (Dialect::Postgres, Value::Decimal(_)) => "null::numeric",
        (Dialect::Postgres, Value::Date(_)) => "null::date",
        (Dialect::Postgres, Value::Time(_)) => "null::timestamptz",
        (Dialect::Postgres, Value::Json(_)) => "null::jsonb",
        (Dialect::Postgres, Value::Bytes(_)) => "null::bytea",
        _ => "null",
    };
    let from = match dialect {
        Dialect::Mysql => " from dual",
        _ => "",
    };
    format!("select {null}{from} where 1 = 0")
}

fn in_dialect(dialect: Dialect, value: &Value) -> Result<Cow<'_, Value>, SqlError> {
    let changed = match (dialect, value) {
        // SQLite would make a null out of it.
        (Dialect::Sqlite, Value::Float(float)) if float.is_nan() => {
            return Err(failed("SQLite cannot keep a Float that is not a number"));
        }
        (Dialect::Mysql, Value::Float(float)) if !float.is_finite() => {
            return Err(failed(
                "MySQL cannot keep a Float that is not a normal number",
            ));
        }
        (Dialect::Mysql, Value::Decimal(text))
            if text
                .split_once('.')
                .is_some_and(|(_, after)| after.len() > 30) =>
        {
            return Err(failed("MySQL can only keep 30 digits after the point"));
        }
        (Dialect::Postgres, Value::Text(text)) if text.contains('\0') => {
            return Err(failed("PostgreSQL cannot keep a text with a NUL character"));
        }
        (Dialect::Sqlite | Dialect::Mysql, Value::Bool(value)) => Value::Int(i64::from(*value)),
        (Dialect::Sqlite, Value::Time(time)) => Value::Text(time_text(*time)),
        _ => return Ok(Cow::Borrowed(value)),
    };
    Ok(Cow::Owned(changed))
}

/// Such as `2026-12-24T09:30:00.000000Z`. It always has the same length, so the order of the
/// texts is that of the times.
pub fn time_text(time: i64) -> String {
    let text = cns_vm::time_text(time);
    let text = text.trim_end_matches('Z');
    let (seconds, fraction) = text.split_once('.').unwrap_or((text, ""));
    format!("{seconds}.{fraction:0<6}Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Dialect; 3] = [Dialect::Sqlite, Dialect::Postgres, Dialect::Mysql];

    fn text(text: &str) -> String {
        text.to_string()
    }

    /// What each database would be sent, in the order of `ALL`.
    fn sent(texts: &[&str], values: &[Value]) -> [String; 3] {
        ALL.map(|dialect| match render(dialect, texts, values) {
            Ok((query, values)) => {
                let values: Vec<_> = values.iter().map(|value| format!("{value:?}")).collect();
                format!("{query} | {}", values.join(", "))
            }
            Err(error) => format!("{error:?}"),
        })
    }

    #[test]
    fn each_database_gets_its_own_placeholders() {
        let texts = ["select * from t where a = ", " and b in (", ", ", ")"];
        let values = [Value::Int(1), Value::Text(text("x")), Value::Null];
        assert_eq!(
            sent(&texts, &values),
            [
                "select * from t where a = :cns1 and b in (:cns2, :cns3) | Int(1), Text(\"x\"), Null",
                "select * from t where a = $1 and b in ($2, null) | Int(1), Text(\"x\")",
                "select * from t where a = cast(? as signed) and b in (?, null) | Int(1), Text(\"x\")",
            ]
        );
        // Next to a word, it would become a part of it.
        let values = [Value::Int(1), Value::Int(2), Value::Int(3), Value::Int(4)];
        let texts = ["limit", "offset", "é", "::int, a$", "(b)"];
        assert_eq!(
            sent(&texts, &values)[1],
            "limit $1 offset $2 é $3 ::int, a$ $4 (b) | Int(1), Int(2), Int(3), Int(4)"
        );
        assert_eq!(
            sent(&["(", ") + (", ")"], &values[..2])[0],
            "(:cns1) + (:cns2) | Int(1), Int(2)"
        );
    }

    #[test]
    fn a_value_can_be_compared_with_nothing() {
        let texts = ["a is ", " and b IS\n NOT ", " or c is not ", ""];
        let values = [Value::Int(1), Value::Int(2), Value::Null];
        assert_eq!(
            sent(&texts, &values),
            [
                "a is :cns1 and b IS\n NOT :cns2 or c is not :cns3 | Int(1), Int(2), Null",
                "a is not distinct from $1 and b is distinct from $2 or c is not null \
                 | Int(1), Int(2)",
                "a <=> cast(? as signed) and b <=> cast(? as signed) = 0 or c is not null \
                 | Int(1), Int(2)",
            ]
        );
        // These only look like it.
        for text in [
            "this ",
            "t.is ",
            "\"is\" ",
            "not ",
            "a and not ",
            "é is_not ",
            "is",
            "",
        ] {
            let query = format!("{text}{}", if text == "is" { " + " } else { "" });
            let [_, postgres, mysql] = sent(&[&query, ""], &values[..1]);
            assert_eq!(postgres, format!("{query}$1 | Int(1)"));
            assert_eq!(mysql, format!("{query}cast(? as signed) | Int(1)"));
        }
    }

    #[test]
    fn mysql_hears_which_type_a_value_has() {
        let place = |before: &str, value: Value, after: &str| {
            let (query, _) = render(Dialect::Mysql, &[before, after], &[value]).unwrap();
            let place = query.strip_prefix(before).unwrap();
            place.strip_suffix(after).unwrap().trim().to_string()
        };
        for (value, wanted) in [
            (Value::Text(text("a")), "?"),
            (Value::Bool(true), "cast(? as signed)"),
            (Value::Float(0.5), "cast(? as double)"),
            (Value::Decimal(text("-19.90")), "cast(? as decimal(65, 2))"),
            (Value::Decimal(text("7")), "cast(? as decimal(65, 0))"),
            (Value::Date(text("2026-12-24")), "cast(? as date)"),
            (Value::Time(0), "cast(? as datetime(6))"),
            (Value::Json(text("{}")), "cast(? as json)"),
        ] {
            assert_eq!(place("select ", value, ""), wanted);
        }
        for (before, after) in [
            ("select a from t limit ", ""),
            ("select a from t LIMIT\n", " offset 1"),
            ("select a from t limit 1 offset ", ""),
            ("select a from t limit 5, ", ""),
            ("select a from t limit ?, ", ""),
            ("select sum(a) over (order by a rows ", " preceding) from t"),
            ("... rows between 1 preceding and ", " Following) from t"),
            ("select lag(coalesce(a, 1), ", ") over w from t"),
            ("select NTILE (", ") over w from t"),
        ] {
            assert_eq!(place(before, Value::Int(1), after), "?", "{before}");
        }
        for (before, after) in [
            ("select ", ""),
            ("select a_limit + ", ""),
            ("select lag(a, 1) over w + ", " as preceding_a from t"),
            ("select a, ", ""),
            ("select (é), ", ""),
            ("select limits, ", ""),
        ] {
            let wanted = "cast(? as signed)";
            assert_eq!(place(before, Value::Int(1), after), wanted, "{before}");
        }
    }

    #[test]
    fn values_become_what_the_database_has() {
        // 2026-12-24T09:30:00.5Z
        let time = 1_798_104_600_500_000;
        let values = [
            Value::Bool(true),
            Value::Decimal(text("19.90")),
            Value::Date(text("2026-12-24")),
            Value::Time(time),
            Value::Json(text("{}")),
        ];
        let [sqlite, postgres, mysql] = ALL.map(|dialect| {
            let texts = ["", " ", " ", " ", " ", ""];
            let (_, sent) = render(dialect, &texts, &values).unwrap();
            sent.into_iter().map(Cow::into_owned).collect::<Vec<_>>()
        });
        assert_eq!(sqlite[0], Value::Int(1));
        assert_eq!(sqlite[3], Value::Text(text("2026-12-24T09:30:00.500000Z")));
        assert_eq!((&sqlite[1..3], &sqlite[4]), (&values[1..3], &values[4]));
        assert_eq!(postgres, values);
        assert_eq!(mysql[0], Value::Int(1));
        assert_eq!(mysql[1..], values[1..]);
        assert_eq!(time_text(time - 500_000), "2026-12-24T09:30:00.000000Z");
        assert_eq!(time_text(time + 1), "2026-12-24T09:30:00.500001Z");
    }

    #[test]
    fn a_list_without_values_is_a_query_without_rows() {
        let nothing = |kind: Value| sent(&["a in (", ")"], &[Value::Empty(Box::new(kind))]);
        assert_eq!(
            nothing(Value::Int(0)),
            [
                "a in (select null where 1 = 0) | ",
                "a in (select null::bigint where 1 = 0) | ",
                "a in (select null from dual where 1 = 0) | ",
            ]
        );
        assert_eq!(
            nothing(Value::Text(text("")))[1],
            "a in (select null where 1 = 0) | "
        );
        // It has no number, so the next one gets it.
        let values = [Value::Empty(Box::new(Value::Null)), Value::Int(5)];
        assert_eq!(
            sent(&["a in (", ") and b = ", ""], &values)[1],
            "a in (select null where 1 = 0) and b = $1 | Int(5)"
        );
    }

    #[test]
    fn some_values_cannot_be_kept() {
        let works = |value: Value| sent(&["", ""], &[value]).map(|sent| !sent.contains("Failed"));
        assert_eq!(works(Value::Float(f64::NAN)), [false, true, false]);
        assert_eq!(works(Value::Float(f64::INFINITY)), [true, true, false]);
        assert_eq!(works(Value::Float(-0.0)), [true, true, true]);
        assert_eq!(works(Value::Text(text("a\0b"))), [true, false, true]);
        let digits = |count: usize| Value::Decimal(format!("0.{:01$}", 1, count));
        assert_eq!(works(digits(30)), [true, true, true]);
        assert_eq!(works(digits(31)), [true, true, false]);
        for dialect in ALL {
            assert!(render(dialect, &["select '\0'"], &[]).is_err());
        }
    }
}
