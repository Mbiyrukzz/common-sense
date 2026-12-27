//! What a query for a server must not do, going by its words.
//!
//! SQLite says itself what a query is about to do. Here, only the text can tell. That finds
//! mistakes, and does not have to keep anybody out: a query is always a part of the program.

use std::borrow::Cow;

use cns_vm::SqlError;

use crate::sql::{Dialect, failed};

/// Where something ends that does not consist of words.
enum Inside {
    /// A text, or a name in double quotes. With a `\`, the next character does not end it.
    Quotes {
        quote: char,
        has_escapes: bool,
    },
    /// Between two times the same `$tag$`.
    Dollars(String),
    Line,
    /// In PostgreSQL, comments can be in others. This is how many, or 0 if they cannot.
    Comment(usize),
}

/// A word, a name in quotes or a sign. Everything else is not of interest.
#[derive(Debug, PartialEq, Eq)]
pub enum Token {
    /// In small letters.
    Word(String),
    Name(String),
    Sign(char),
    /// Something such as `$1` or `?`.
    Place,
    /// The start of `/*! ... */`. MySQL reads what is in there.
    NoComment,
}

fn starts_word(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_' || !c.is_ascii()
}

fn is_in_word(c: char) -> bool {
    starts_word(c) || c.is_ascii_digit() || c == '$'
}

/// What `text` starts with, as far as `is_part` goes, and the rest.
fn split(text: &str, is_part: impl Fn(char) -> bool) -> (&str, &str) {
    text.split_at(text.find(|c| !is_part(c)).unwrap_or(text.len()))
}

/// Reads one of the texts of a query, and gives what it ends in the middle of. `add` gets each token,
/// and the text from there on. If there is code between two times the same `$tag$`, this reads it too.
fn read(
    dialect: Dialect,
    text: &str,
    has_code: bool,
    add: &mut dyn FnMut(Token, &str),
) -> Option<Inside> {
    let is_mysql = dialect == Dialect::Mysql;
    // What is around a name that could be anything.
    let for_names = if is_mysql { '`' } else { '"' };
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let after = &rest[c.len_utf8()..];
        let inside = match c {
            _ if c.is_whitespace() => {
                rest = after;
                continue;
            }
            '\'' | '"' => {
                rest = after;
                Inside::Quotes {
                    quote: c,
                    has_escapes: is_mysql,
                }
            }
            '`' if is_mysql => {
                rest = after;
                Inside::Quotes {
                    quote: c,
                    has_escapes: false,
                }
            }
            'e' | 'E' if after.starts_with('\'') && !is_mysql => {
                rest = &after[1..];
                Inside::Quotes {
                    quote: '\'',
                    has_escapes: true,
                }
            }
            // For MySQL, `1--1` is 2.
            '-' if is_mysql && !is_comment(after) => {
                rest = after;
                continue;
            }
            '-' if after.starts_with('-') => Inside::Line,
            '#' if is_mysql => Inside::Line,
            '/' if after.starts_with('*') => {
                rest = &after[1..];
                if is_mysql && rest.starts_with('!') {
                    add(Token::NoComment, rest);
                }
                Inside::Comment(usize::from(!is_mysql))
            }
            '?' if is_mysql => {
                add(Token::Place, rest);
                rest = after;
                continue;
            }
            '$' if !is_mysql => {
                let (digits, end) = split(after, |c| c.is_ascii_digit());
                if !digits.is_empty() {
                    add(Token::Place, rest);
                    rest = end;
                    continue;
                }
                let (tag, end) = split(after, |c| is_in_word(c) && c != '$');
                let Some(end) = end.strip_prefix('$') else {
                    rest = after;
                    continue;
                };
                rest = end;
                if has_code {
                    continue;
                }
                Inside::Dollars(format!("${tag}$"))
            }
            _ if starts_word(c) || c == '$' => {
                let (word, end) = split(rest, is_in_word);
                add(Token::Word(word.to_ascii_lowercase()), rest);
                rest = end;
                continue;
            }
            _ if c.is_ascii_digit() => {
                rest = split(rest, is_in_word).1;
                continue;
            }
            _ => {
                add(Token::Sign(c), rest);
                rest = after;
                continue;
            }
        };
        let start = rest;
        let Some(end) = skip(start, &inside) else {
            return Some(inside);
        };
        rest = end;
        if let Inside::Quotes { quote, .. } = inside
            && quote == for_names
        {
            let name = &start[..start.len() - end.len() - 1];
            add(Token::Name(name.to_string()), start);
        }
    }
    None
}

/// Whether a comment starts here, after the first `-`.
fn is_comment(after: &str) -> bool {
    let after = after.strip_prefix('-');
    after.is_some_and(|after| after.starts_with(char::is_whitespace))
}

/// What comes after the end of something. Gives nothing if there is no end.
fn skip<'a>(text: &'a str, inside: &Inside) -> Option<&'a str> {
    match inside {
        Inside::Line => {
            // The end of a query ends it as well, but then no value can follow.
            text.split_once('\n').map(|(_, rest)| rest)
        }
        Inside::Dollars(tag) => text.split_once(tag.as_str()).map(|(_, rest)| rest),
        Inside::Quotes { quote, has_escapes } => {
            let mut chars = text.char_indices().peekable();
            while let Some((at, c)) = chars.next() {
                if c == '\\' && *has_escapes {
                    chars.next();
                } else if c == *quote {
                    // Two of them are one that belongs to it.
                    if chars.next_if(|(_, next)| next == quote).is_none() {
                        return Some(&text[at + 1..]);
                    }
                }
            }
            None
        }
        Inside::Comment(0) => text.split_once("*/").map(|(_, rest)| rest),
        Inside::Comment(depth) => {
            let (mut depth, mut rest) = (*depth, text);
            while depth > 0 {
                let at = rest.find("/*").unwrap_or(rest.len());
                let end = rest.find("*/")?;
                if at < end {
                    depth += 1;
                    rest = &rest[at + 2..];
                } else {
                    depth -= 1;
                    rest = &rest[end + 2..];
                }
            }
            Some(rest)
        }
    }
}

/// Words of PostgreSQL that give the time of its own clock.
const TIMES: [&str; 5] = [
    "current_timestamp",
    "current_date",
    "current_time",
    "localtimestamp",
    "localtime",
];

/// A `uuid()` of MySQL that `set rand_seed1` can choose.
const UUID: &str = "\
    insert(insert(insert(insert(insert(insert(md5(concat(rand(), rand())), \
    13, 1, '4'), 17, 1, '8'), 9, 0, '-'), 14, 0, '-'), 19, 0, '-'), 24, 0, '-')";

/// Lets a query ask for the time of a simulated run, and for what it has instead of chance. Most functions
/// can be replaced on the server. This changes the others: words that mean the clock of the server in
/// PostgreSQL call a function with this name, and MySQL gets functions that listen to its settings.
pub fn with_our_time(dialect: Dialect, text: &str) -> Cow<'_, str> {
    let mut tokens = Vec::new();
    // What is between dollars is mostly a text. But here, it is a function.
    let (first, _) = split(text.trim_start(), is_in_word);
    let has_code = first.eq_ignore_ascii_case("create") || first.eq_ignore_ascii_case("do");
    let _ = read(dialect, text, has_code, &mut |token, rest: &str| {
        tokens.push((token, text.len() - rest.len()))
    });
    let is_sign = |at: usize, wanted: char| {
        let token = tokens.get(at).map(|(token, _)| token);
        matches!(token, Some(Token::Sign(sign)) if *sign == wanted)
    };
    // Numbers and texts are no tokens, so only the text itself can tell.
    let has_no_values = |at: usize| {
        let inside = text[tokens[at].1 + 1..].trim_start();
        is_sign(at, '(') && inside.starts_with(')')
    };
    let mut new = String::new();
    let mut done = 0;
    for (at, (token, start)) in tokens.iter().enumerate() {
        let Token::Word(word) = token else { continue };
        let before = at.checked_sub(1);
        // This is only a name.
        if before.is_some_and(|before| {
            is_sign(before, '.') || tokens[before].0 == Token::Word("as".to_string())
        }) {
            continue;
        }
        let is_called = is_sign(at + 1, '(');
        // With how many tokens after the word belong to it.
        let (instead, more) = match (dialect, word.as_str()) {
            (Dialect::Postgres, name) if TIMES.contains(&name) => match is_called {
                false => (format!("\"{name}\"()"), 0),
                // How many digits there are after the seconds.
                true => {
                    let kind = match name {
                        "localtimestamp" => "timestamp",
                        "current_time" => "timetz",
                        "localtime" => "time",
                        _ => "timestamptz",
                    };
                    (format!("now()::{kind}"), 0)
                }
            },
            (Dialect::Mysql, "sysdate") if is_called => ("now".to_string(), 0),
            (Dialect::Mysql, "uuid") if is_called && has_no_values(at + 1) => (UUID.to_string(), 2),
            _ => continue,
        };
        new += &text[done..*start];
        new += &instead;
        done = match more {
            0 => start + word.len(),
            more => tokens[at + more].1 + 1,
        };
    }
    match done {
        0 => Cow::Borrowed(text),
        _ => Cow::Owned(new + &text[done..]),
    }
}

/// All words, names and signs of a query. Numbers and texts are left out.
pub fn tokens(dialect: Dialect, text: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    read(dialect, text, false, &mut |token, _| tokens.push(token));
    tokens
}

const NOT_A_VALUE: &str = "a value in a query is written as `${...}`";

/// Finds what a query must not do. `texts` are those between the values. Gives whether the query
/// is about rows, and not about tables and the like.
pub fn check(dialect: Dialect, texts: &[&str], in_transaction: bool) -> Result<bool, SqlError> {
    let mut tokens = Vec::new();
    for (i, text) in texts.iter().enumerate() {
        let inside = read(dialect, text, false, &mut |token, _| tokens.push(token));
        if i + 1 == texts.len() {
            break;
        }
        // The server would take the place of the value for a part of the text.
        match inside {
            None => tokens.push(Token::Sign('$')),
            Some(Inside::Line | Inside::Comment(_)) => {
                return Err(failed("there is a value in a comment"));
            }
            Some(_) => {
                return Err(failed(
                    "there is a value between quotes, but it already stands for a whole text",
                ));
            }
        }
    }
    if tokens.is_empty() {
        return Err(failed("there is no query in it"));
    }
    let first = tokens.iter().find(|token| **token != Token::Sign('('));
    let first = match first {
        Some(Token::Word(word)) => word.as_str(),
        _ => "",
    };
    let wrong = match dialect {
        Dialect::Mysql => find_in_mysql(first, &tokens, in_transaction),
        _ => find(first, &tokens),
    };
    match wrong {
        Some(why) => Err(failed(why)),
        None => Ok(is_about_rows(first)),
    }
}

const TRANSACTIONS: &str = "`begin`, `commit` and the like cannot be used in a query; for a \
                            transaction, there is `db.begin()`";

fn for_one_connection(what: &str) -> String {
    format!("`{what}` is for one connection, but the next query can have another one")
}

fn word(tokens: &[Token], at: usize) -> &str {
    match tokens.get(at) {
        Some(Token::Word(word)) => word.as_str(),
        _ => "",
    }
}

/// Going by the first word of a query.
fn is_about_rows(first: &str) -> bool {
    matches!(
        first,
        "" | "select"
            | "insert"
            | "update"
            | "delete"
            | "replace"
            | "with"
            | "values"
            | "table"
            | "do"
            | "show"
            | "explain"
            | "describe"
            | "desc"
    )
}

/// What is wrong with a query for MySQL. There, a query that is not about rows ends the
/// transaction.
fn find_in_mysql(first: &str, tokens: &[Token], in_transaction: bool) -> Option<String> {
    match first {
        "begin" | "start" | "commit" | "rollback" | "savepoint" | "release" | "xa" => {
            return Some(TRANSACTIONS.to_string());
        }
        "set" | "use" | "lock" | "unlock" | "prepare" | "execute" | "deallocate" | "handler" => {
            return Some(for_one_connection(first));
        }
        // A procedure can end the transaction, and give more than one answer.
        "call" | "load" => return Some(format!("`{first}` cannot be used here")),
        _ => {}
    }
    let is_about_rows = is_about_rows(first);
    if in_transaction && !is_about_rows {
        return Some(format!(
            "MySQL cannot undo `{first}`, so it cannot be in a transaction"
        ));
    }
    // There can be several queries in one of these, and names that are only for it.
    let has_body = matches!(first, "create" | "alter")
        && tokens.iter().any(|token| {
            matches!(token, Token::Word(word)
                if matches!(word.as_str(), "trigger" | "procedure" | "function" | "event"))
        });
    let sign = |at: usize| match tokens.get(at) {
        Some(Token::Sign(sign)) => *sign,
        _ => ' ',
    };
    for (at, token) in tokens.iter().enumerate() {
        let before = at.checked_sub(1);
        let name = match token {
            Token::Place => return Some(NOT_A_VALUE.to_string()),
            Token::NoComment => return Some("`/*! ... */` cannot be used here".to_string()),
            Token::Sign(';') if at + 1 < tokens.len() && !has_body => {
                return Some("this is more than one query".to_string());
            }
            // `@@name` is a setting. In others than these, it can be `user@host`.
            Token::Sign('@') if is_about_rows => {
                if sign(at + 1) == '@' || before.is_some_and(|before| sign(before) == '@') {
                    continue;
                }
                return Some(for_one_connection(&format!("@{}", word(tokens, at + 1))));
            }
            Token::Sign(_) => continue,
            Token::Word(name) | Token::Name(name) => name.as_str(),
        };
        if name == "temporary" && before.is_some_and(|before| word(tokens, before) == "create") {
            return Some(NO_TEMPORARY.replace("temp", name));
        }
        if !is_about_rows || sign(at + 1) != '(' {
            continue;
        }
        match name.to_ascii_lowercase().as_str() {
            "last_insert_id" if sign(at + 2) == ')' && !in_transaction => {
                return Some(
                    "`last_insert_id()` could be about the row of another task; use it in a \
                     transaction, after the `insert`"
                        .to_string(),
                );
            }
            "row_count" | "found_rows" => {
                return Some(format!(
                    "`{name}()` could be about another query; `run` gives how many rows have changed"
                ));
            }
            "get_lock" | "release_lock" | "release_all_locks" => {
                return Some(for_one_connection(&format!("{name}()")));
            }
            _ => {}
        }
    }
    None
}

const NO_TEMPORARY: &str = "nothing can be `temp`, as the next query can have another connection";

/// What is wrong with a query for PostgreSQL.
fn find(first: &str, tokens: &[Token]) -> Option<String> {
    let word = |at: usize| word(tokens, at);
    match first {
        "begin" | "start" | "commit" | "end" | "rollback" | "abort" | "savepoint" | "release" => {
            return Some(TRANSACTIONS.to_string());
        }
        "set" | "reset" | "discard" | "listen" | "unlisten" | "prepare" | "execute"
        | "deallocate" | "declare" | "fetch" | "move" | "close" | "load" => {
            return Some(for_one_connection(first));
        }
        "copy" => return Some("`copy` cannot be used here".to_string()),
        _ => {}
    }
    for (at, token) in tokens.iter().enumerate() {
        let before = |count: usize| at.checked_sub(count).map_or("", word);
        let name = match token {
            Token::Place => return Some(NOT_A_VALUE.to_string()),
            Token::Sign(';') if at + 1 < tokens.len() => {
                return Some("this is more than one query".to_string());
            }
            Token::Sign(_) | Token::NoComment => continue,
            Token::Word(name) | Token::Name(name) => name.as_str(),
        };
        let is_temporary = match name {
            "pg_temp" => true,
            "temp" | "temporary" if matches!(token, Token::Word(_)) => match before(1) {
                "create" | "local" | "global" => true,
                "replace" => before(2) == "or",
                // `insert into temp` is about a table with this name.
                "into" => !matches!(before(2), "insert" | "merge"),
                _ => false,
            },
            _ => false,
        };
        if is_temporary {
            return Some(NO_TEMPORARY.to_string());
        }
        if tokens.get(at + 1) != Some(&Token::Sign('(')) {
            continue;
        }
        match name {
            "lastval" | "currval" => {
                return Some(format!(
                    "`{name}()` could be about the row of another task; use `returning`"
                ));
            }
            "set_config" => {
                return Some(for_one_connection(&format!("{name}()")));
            }
            // It would stay locked for as long as the connection is there.
            _ if name.contains("advisory") && !name.contains("_xact_") => {
                let why = for_one_connection(&format!("{name}()"));
                return Some(format!("{why}; use one with `xact` in a transaction"));
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why_in(dialect: Dialect, texts: &[&str], in_transaction: bool) -> String {
        match check(dialect, texts, in_transaction) {
            Ok(_) => String::new(),
            Err(SqlError::Failed(why)) => why,
            Err(other) => panic!("{other:?}"),
        }
    }

    fn why(texts: &[&str]) -> String {
        why_in(Dialect::Postgres, texts, false)
    }

    fn why_in_mysql(texts: &[&str]) -> String {
        why_in(Dialect::Mysql, texts, false)
    }

    #[test]
    fn most_queries_are_fine() {
        for texts in [
            &["select * from items"][..],
            &["select * from t where a = ", " and b = ", ""],
            &[
                "select 'it''s; begin', E'a\\'; set', \"commit\" from t where a = ",
                "",
            ],
            &["select $$ $1; begin $$, $a$ $$ $1 $b$ $a$ where b = ", ""],
            &["-- $1; begin\nselect 1 /* $1 /* ; */ ' */ + ", ""],
            &["select 1;"],
            &["select 1; -- the end"],
            &["select 1 -- the end"],
            &["insert into temp values (", ")"],
            &["insert into \"temp\" (temp) select temp from temp"],
            &[
                "update t set begin_at = ",
                ", temp = 1, lastval = 2, a$1 = 3",
            ],
            &["create table t (temp int, \"end\" int)"],
            &["select replace(temp, 'a', 'b') from t"],
            &["select pg_advisory_xact_lock(", ")"],
            &["with a as (select 1) select * from a"],
            &["(select 1) union (select 2)"],
            &["do $$ begin perform set_config('a', 'b', true); end $$"],
            &["select '", "'"][..1],
        ] {
            assert_eq!(why(texts), "", "{texts:?}");
        }
    }

    #[test]
    fn what_is_for_one_connection_is_found() {
        for (query, part) in [
            ("begin", "db.begin()"),
            ("  -- a\n /* b */ COMMIT", "db.begin()"),
            ("((Rollback))", "db.begin()"),
            ("savepoint a", "db.begin()"),
            ("start transaction", "db.begin()"),
            ("set search_path = a", "`set` is for one connection"),
            ("Set Local a = b", "`set` is for one connection"),
            ("listen a", "`listen` is for one connection"),
            ("copy t from stdin", "`copy` cannot be used"),
            ("create temp table t (a int)", "nothing can be `temp`"),
            (
                "create temporary view t as select 1",
                "nothing can be `temp`",
            ),
            ("create local temp table t (a int)", "nothing can be `temp`"),
            (
                "create or replace temp view t as select 1",
                "nothing can be `temp`",
            ),
            ("create table pg_temp.t (a int)", "nothing can be `temp`"),
            (
                "create table \"pg_temp\".t (a int)",
                "nothing can be `temp`",
            ),
            ("select * into temp t from u", "nothing can be `temp`"),
            ("select lastval()", "use `returning`"),
            ("select pg_catalog.CurrVal ('a')", "use `returning`"),
            ("select \"lastval\"()", "use `returning`"),
            (
                "select set_config('a', 'b', false)",
                "is for one connection",
            ),
            ("select pg_try_advisory_lock(1)", "use one with `xact`"),
            ("select 1; select 2", "more than one query"),
            ("", "there is no query"),
            (" /* a */ -- b", "there is no query"),
            ("select $1", NOT_A_VALUE),
            ("select 1+$2::int", NOT_A_VALUE),
        ] {
            let found = why(&[query]);
            assert!(found.contains(part), "{query}: {found}");
        }
    }

    #[test]
    fn values_cannot_be_inside_of_something() {
        for (texts, part) in [
            (["select 'a ", " b'"], "between quotes"),
            (["select E'a\\'", " b'"], "between quotes"),
            (["select \"", "\" from t"], "between quotes"),
            (["select $a$ ", " $a$"], "between quotes"),
            (["select 1 -- ", ""], "in a comment"),
            (["select 1 /* /* */ ", " */"], "in a comment"),
        ] {
            let found = why(&texts);
            assert!(found.contains(part), "{texts:?}: {found}");
        }
    }

    #[test]
    fn most_queries_for_mysql_are_fine() {
        for texts in [
            &["select * from t where a = ", " and b = ", ""][..],
            &[
                "select 'it''s \\'; begin ?', \"a \\\" ? '\", `a ? \\` from t where a = ",
                "",
            ],
            &[
                "select 1 # it's ?\n + ",
                " -- ? \n + ",
                " /* /* ? ' */ + ",
                "",
            ],
            &["select 5--", ""],
            &["select 1;"],
            &["select @@version, @@session.sql_mode"],
            &["insert into t (temporary, begin) values (", ", 'a@b')"],
            &["update t set id = last_insert_id(id + 1)"],
            &["select a$b, $c, row_count from t"],
            &["create user 'a'@'%' identified by 'b'"],
            &[
                "create definer = a@b trigger c before insert on t for each row begin \
               set @x = 1; set new.a = last_insert_id(); end",
            ],
            &["drop temporary table t"],
            &["(select 1) union (select 2)"],
        ] {
            assert_eq!(why_in_mysql(texts), "", "{texts:?}");
        }
        let id = ["select last_insert_id()"];
        assert_eq!(why_in(Dialect::Mysql, &id, true), "");
    }

    #[test]
    fn what_mysql_cannot_do_here_is_found() {
        for (query, part) in [
            ("begin", "db.begin()"),
            ("# a\n-- b\n/* c */ COMMIT", "db.begin()"),
            ("start transaction", "db.begin()"),
            ("xa start 'a'", "db.begin()"),
            ("set @a = 1", "`set` is for one connection"),
            ("Use shop", "`use` is for one connection"),
            ("lock tables t read", "`lock` is for one connection"),
            ("call p()", "`call` cannot be used"),
            ("load data infile 'a' into table t", "`load` cannot be used"),
            (
                "create temporary table t (a int)",
                "nothing can be `temporary`",
            ),
            ("select @a := 1", "`@a` is for one connection"),
            ("select 1 into @a", "`@a` is for one connection"),
            ("select last_insert_id()", "use it in a transaction"),
            ("select `last_insert_id` ( )", "use it in a transaction"),
            ("select row_count()", "could be about another query"),
            ("select Found_Rows()", "could be about another query"),
            ("do get_lock('a', 1)", "`get_lock()` is for one connection"),
            ("select 1; select 2", "more than one query"),
            (
                "create table t (a int); drop table t",
                "more than one query",
            ),
            ("select /*!80000 1 */", "`/*! ... */` cannot be used"),
            ("select ?", NOT_A_VALUE),
            (" # nothing", "there is no query"),
        ] {
            let found = why_in_mysql(&[query]);
            assert!(found.contains(part), "{query}: {found}");
        }
        for (texts, part) in [
            (["select 'a\\'", " b'"], "between quotes"),
            (["select \"a\\\"", " b\""], "between quotes"),
            (["select `", "` from t"], "between quotes"),
            (["select 1 -- ", ""], "in a comment"),
            (["select 1 # ", ""], "in a comment"),
            (["select 1 /* ", " */"], "in a comment"),
        ] {
            let found = why_in_mysql(&texts);
            assert!(found.contains(part), "{texts:?}: {found}");
        }
    }

    #[test]
    fn a_simulated_run_has_its_own_time() {
        for (query, wanted) in [
            (
                "select now(), current_date - 1",
                "select now(), \"current_date\"() - 1",
            ),
            (
                "insert into t values (Current_Timestamp, current_timestamp(3), localtime (0))",
                "insert into t values (\"current_timestamp\"(), now()::timestamptz(3), \
                 now()::time (0))",
            ),
            (
                "create function f() returns trigger as $a$ begin new.at = current_timestamp; -- it's\n\
                 return new; end $a$ language plpgsql",
                "create function f() returns trigger as $a$ begin new.at = \"current_timestamp\"(); \
                 -- it's\nreturn new; end $a$ language plpgsql",
            ),
        ] {
            assert_eq!(with_our_time(Dialect::Postgres, query), wanted);
        }
        for query in [
            "select t.current_date, a as current_date, 'current_date', \"current_date\" from t",
            "select $$ current_date $$ -- current_date",
            "select uuid(), sysdate()",
        ] {
            assert_eq!(with_our_time(Dialect::Postgres, query), query);
        }

        let mysql = |query| with_our_time(Dialect::Mysql, query).into_owned();
        assert_eq!(
            mysql("select SysDate(3), uuid ( ) as uuid, 1"),
            format!("select now(3), {UUID} as uuid, 1")
        );
        for query in [
            "select uuid, sysdate, `uuid`(), 'uuid()', uuid_short(), current_timestamp",
            "select uuid(1), uuid('a'), uuid(b)",
        ] {
            assert_eq!(mysql(query), query);
        }
    }

    #[test]
    fn mysql_can_only_undo_what_is_about_rows() {
        let is_about_rows = |query| check(Dialect::Mysql, &[query], false).unwrap();
        for query in [
            "select 1",
            "((select 1))",
            "with a as (select 1) table a",
            "Insert into t",
        ] {
            assert!(is_about_rows(query), "{query}");
            assert_eq!(why_in(Dialect::Mysql, &[query], true), "", "{query}");
        }
        for query in [
            "create table t (a int)",
            "drop table t",
            "analyze table t",
            "grant a to b",
        ] {
            assert!(!is_about_rows(query), "{query}");
            let found = why_in(Dialect::Mysql, &[query], true);
            assert!(
                found.contains("cannot be in a transaction"),
                "{query}: {found}"
            );
        }
    }
}
