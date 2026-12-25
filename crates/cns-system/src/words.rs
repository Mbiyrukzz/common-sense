//! What a query for PostgreSQL must not do, going by its words.
//!
//! SQLite says itself what a query is about to do. Here, only the text can tell. That finds
//! mistakes, and does not have to keep anybody out: a query is always a part of the program.

use cns_vm::SqlError;

use crate::sql::failed;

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
    /// Comments can be in others.
    Comment(usize),
}

/// A word, a name in quotes or a sign. Everything else is not of interest.
#[derive(Debug, PartialEq, Eq)]
enum Token {
    /// In small letters.
    Word(String),
    Name(String),
    Sign(char),
    /// Something such as `$1`.
    Place,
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

/// Reads one of the texts of a query, and gives what it ends in the middle of.
fn read(text: &str, tokens: &mut Vec<Token>) -> Option<Inside> {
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
                    has_escapes: false,
                }
            }
            'e' | 'E' if after.starts_with('\'') => {
                rest = &after[1..];
                Inside::Quotes {
                    quote: '\'',
                    has_escapes: true,
                }
            }
            '-' if after.starts_with('-') => Inside::Line,
            '/' if after.starts_with('*') => {
                rest = &after[1..];
                Inside::Comment(1)
            }
            '$' => {
                let (digits, end) = split(after, |c| c.is_ascii_digit());
                if !digits.is_empty() {
                    tokens.push(Token::Place);
                    rest = end;
                    continue;
                }
                let (tag, end) = split(after, |c| is_in_word(c) && c != '$');
                let Some(end) = end.strip_prefix('$') else {
                    rest = after;
                    continue;
                };
                rest = end;
                Inside::Dollars(format!("${tag}$"))
            }
            _ if starts_word(c) => {
                let (word, end) = split(rest, is_in_word);
                tokens.push(Token::Word(word.to_ascii_lowercase()));
                rest = end;
                continue;
            }
            _ if c.is_ascii_digit() => {
                rest = split(rest, is_in_word).1;
                continue;
            }
            _ => {
                tokens.push(Token::Sign(c));
                rest = after;
                continue;
            }
        };
        let start = rest;
        let Some(end) = skip(start, &inside) else {
            return Some(inside);
        };
        rest = end;
        if let Inside::Quotes { quote: '"', .. } = inside {
            let name = &start[..start.len() - end.len() - 1];
            tokens.push(Token::Name(name.to_string()));
        }
    }
    None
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

const NOT_A_VALUE: &str = "a value in a query is written as `${...}`";

/// Finds what a query must not do. `texts` are those between the values.
pub fn check(texts: &[&str]) -> Result<(), SqlError> {
    let mut tokens = Vec::new();
    for (i, text) in texts.iter().enumerate() {
        let inside = read(text, &mut tokens);
        if i + 1 == texts.len() {
            break;
        }
        // PostgreSQL would take the place of the value for a part of the text.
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
    match find(&tokens) {
        Some(why) => Err(failed(why)),
        None => Ok(()),
    }
}

fn find(tokens: &[Token]) -> Option<String> {
    let word = |at: usize| match tokens.get(at) {
        Some(Token::Word(word)) => word.as_str(),
        _ => "",
    };
    let first = tokens.iter().position(|token| *token != Token::Sign('('));
    let first = first.map_or("", word);
    match first {
        "begin" | "start" | "commit" | "end" | "rollback" | "abort" | "savepoint" | "release" => {
            return Some(
                "`begin`, `commit` and the like cannot be used in a query; for a transaction, \
                 there is `db.begin()`"
                    .to_string(),
            );
        }
        "set" | "reset" | "discard" | "listen" | "unlisten" | "prepare" | "execute"
        | "deallocate" | "declare" | "fetch" | "move" | "close" | "load" => {
            return Some(format!(
                "`{first}` is for one connection, but the next query can have another one"
            ));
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
            Token::Sign(_) => continue,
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
            let why = "nothing can be `temp`, as the next query can have another connection";
            return Some(why.to_string());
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
                return Some(format!(
                    "`{name}()` is for one connection, but the next query can have another one"
                ));
            }
            // It would stay locked for as long as the connection is there.
            _ if name.contains("advisory") && !name.contains("_xact_") => {
                return Some(format!(
                    "`{name}()` is for one connection, but the next query can have another one; \
                     use one with `xact` in a transaction"
                ));
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn why(texts: &[&str]) -> String {
        match check(texts) {
            Ok(()) => String::new(),
            Err(SqlError::Failed(why)) => why,
            Err(other) => panic!("{other:?}"),
        }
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
            &[""],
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
}
