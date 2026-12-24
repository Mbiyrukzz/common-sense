//! Finds mistakes in the text of an `sql"..."` that no database could forgive.
//!
//! The databases differ in what they allow, so this only knows quotes and comments. For these,
//! it takes the rules of the SQL standard, and `$tag$` of PostgreSQL.

use crate::{Diagnostic, Span};

/// A character of a query, or a `${...}`, and where that is in the source.
pub type Piece = (Span, Option<char>);

/// Checks that all quotes and comments are closed, as queries can be joined, and that no value
/// is in one: it goes to the database separately, so there it would have no effect. Gives true
/// if the last line ends in a comment.
pub fn check(query: &[Piece]) -> Result<bool, Diagnostic> {
    let at = |i: usize| query.get(i).and_then(|&(_, c)| c);
    let is_at = |i: usize, text: &str| {
        let mut chars = text.chars().enumerate();
        chars.all(|(n, c)| at(i + n) == Some(c))
    };
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let mut next = 0;
    while let Some(&(open, piece)) = query.get(next) {
        let before = next.checked_sub(1).and_then(at);
        let (length, close) = match piece {
            Some(quote @ ('\'' | '"' | '`')) => (1, quote.to_string()),
            Some('-') if is_at(next, "--") => (2, "\n".to_string()),
            Some('/') if is_at(next, "/*") => (2, "*/".to_string()),
            // As in `$body$ ... $body$`. A `$` can also be in a name, and `$1` is none.
            Some('$') if !before.is_some_and(is_name) => {
                let name = (next + 1..).map_while(at).take_while(|&c| is_name(c));
                let name: String = name.collect();
                let tag = format!("${name}$");
                let is_number = name.starts_with(|c: char| c.is_ascii_digit());
                if is_number || !is_at(next, &tag) {
                    next += 1;
                    continue;
                }
                (tag.chars().count(), tag)
            }
            _ => {
                next += 1;
                continue;
            }
        };
        next += length;
        while !is_at(next, &close) {
            match query.get(next) {
                Some(&(span, None)) => return Err(value_inside(span, &close)),
                Some(_) => next += 1,
                None if close == "\n" => return Ok(true),
                None => return Err(not_closed(open, &close)),
            }
        }
        next += close.chars().count();
    }
    Ok(false)
}

fn value_inside(span: Span, close: &str) -> Diagnostic {
    let (place, help) = match close {
        "\n" | "*/" => ("in a comment", "the database would never see it"),
        "\"" | "`" => (
            "in the name of a table or column",
            "a value cannot be a name; for one of several names, use an `sql\"...\"` for each, and \
             choose with `match`",
        ),
        _ => (
            "inside of quotes",
            "a value goes to the database separately, so leave out the quotes around it",
        ),
    };
    let message = format!("this value is {place}");
    Diagnostic::new("E0107", span, message, "cannot be used here").help(help)
}

fn not_closed(span: Span, close: &str) -> Diagnostic {
    let (message, help) = match close {
        "*/" => ("this comment is not closed", "end it with `*/`".to_string()),
        _ => {
            let twice = "; for one that belongs to the text, write it twice";
            let twice = if close.len() == 1 { twice } else { "" };
            (
                "this quote is not closed",
                format!("the query needs another `{close}`{twice}"),
            )
        }
    };
    Diagnostic::new("E0108", span, message, "starts here").help(help)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks a query in which `@` stands for a value.
    fn code(query: &str) -> Result<bool, (&'static str, u32)> {
        let pieces = query.char_indices().map(|(at, c)| {
            let span = Span::new(at, at + c.len_utf8());
            (span, (c != '@').then_some(c))
        });
        check(&pieces.collect::<Vec<_>>()).map_err(|diag| (diag.code, diag.span.start))
    }

    #[test]
    fn values_belong_outside_of_quotes_and_comments() {
        for query in [
            "",
            "@",
            "select @ from t where a = @ and b in @",
            "select 'it''s', @",
            "select ''@''",
            "select 'a -- b' || @",
            "select '/*' || @ || '*/'",
            "select \"a'b\", `c\"d`, @",
            "select 1 /* it's */, @",
            "select 1 -- it's\n, @",
            "select 1 - - @",
            "select 1 / 2 * @",
            "select $$it's$$, @",
            "select $a$ $b$ $$ $a$, @",
            "select a$b$, @, c$b$",
            "select $1, @, $2",
            "select $a, @",
            "select 'ä', @",
        ] {
            assert_eq!(code(query), Ok(false), "{query}");
        }
        for query in ["select @ -- the end", "--", "select '--' --'"] {
            assert_eq!(code(query), Ok(true), "{query}");
        }
        for (query, wrong) in [
            ("a = '@'", ("E0107", 5)),
            ("a like 'x@%'", ("E0107", 9)),
            ("\"@\"", ("E0107", 1)),
            ("`@`", ("E0107", 1)),
            ("a -- @", ("E0107", 5)),
            ("a /* @ */", ("E0107", 5)),
            ("a /* '*/ '@'", ("E0107", 10)),
            ("$$@$$", ("E0107", 2)),
            ("$x$@$x$", ("E0107", 3)),
            ("a = 'b", ("E0108", 4)),
            ("a = 'it's'", ("E0108", 9)),
            ("a \"", ("E0108", 2)),
            ("a /* b", ("E0108", 2)),
            ("a $x$ b $y$", ("E0108", 2)),
            ("/*/", ("E0108", 0)),
        ] {
            assert_eq!(code(query), Err(wrong), "{query}");
        }
    }
}
