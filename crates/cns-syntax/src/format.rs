//! Writes a file the way all files look. Line breaks stay where the author has put them.
//!
//! This only works with tokens, and the text of each stays as it is. The parser never looks at spaces,
//! only at line breaks. So whether the result is the same program is easy to check.

use std::collections::HashSet;

use crate::lexer::{self, Tok, Token};
use crate::{Diagnostic, parser};

/// The spaces for each level.
const LEVEL: usize = 4;

/// Why a file stays as it is.
#[derive(Debug)]
pub enum Unformatted {
    /// It has mistakes in its grammar.
    Wrong(Vec<Diagnostic>),
    /// The result would have been another program. This is a mistake in here.
    Changed,
}

/// `in_std` is as for the parser.
pub fn format(text: &str, in_std: bool) -> Result<String, Unformatted> {
    let mut diags = Vec::new();
    let tokens = lexer::lex(text, 0, &mut diags);
    let types = parser::type_brackets(&tokens, in_std, &mut diags);
    if !diags.is_empty() {
        return Err(Unformatted::Wrong(diags));
    }
    let result = write(&lines(text, &tokens, &types));
    match is_same(text, &tokens, &result) {
        true => Ok(result),
        false => Err(Unformatted::Changed),
    }
}

/// A line of the result.
struct Line<'t> {
    /// True if there was an empty line before it.
    after_gap: bool,
    indent: usize,
    code: String,
    comment: Option<Comment<'t>>,
}

struct Comment<'t> {
    text: &'t str,
    /// Where the author has put it, counted from the first code in its line. Zero if there is none.
    at: usize,
}

/// What stands between two tokens.
struct Gap<'t> {
    /// The first line is what comes after the token in its line. The others have no code.
    lines: Vec<Option<&'t str>>,
}

impl<'t> Gap<'t> {
    fn new(text: &'t str) -> Self {
        // Nothing else than comments and spaces can be here.
        let lines = text.split('\n').map(|line| {
            let comment = line.find("//").map(|at| line[at..].trim_end());
            comment.filter(|comment| !comment.is_empty())
        });
        Gap {
            lines: lines.collect(),
        }
    }
}

/// How far the lines in a bracket are to the right.
struct Open {
    /// Lines in it.
    inside: usize,
    /// The line with the bracket at its end.
    end: usize,
    /// The line of a word such as `if` or `match` whose `{` comes later.
    header: Option<usize>,
    /// Whether a line has started in here. If not, what is in here started behind the bracket.
    has_lines: bool,
}

/// What a token does, as far as this decides about the spaces around it.
#[derive(Clone, Copy, PartialEq)]
enum Role {
    /// A word, a number or a String.
    Word,
    /// A word that something has to follow.
    Keyword,
    Open,
    Close,
    /// `{` and `}`
    OpenBlock,
    CloseBlock,
    /// `<` and `>` of a type.
    OpenTypes,
    CloseTypes,
    /// Such as `+`, `=` and `=>`.
    Between,
    /// `-`, `!` and `~` in front of a value.
    Sign,
    /// `.` and `..`, and the `/` in the path of an import.
    Dots,
    /// `,`, `;` and `:`
    After,
    Question,
}

fn role(tokens: &[Token], index: usize, is_type: bool, in_brackets: bool, in_path: bool) -> Role {
    let token = &tokens[index];
    match &token.tok {
        Tok::Slash if in_path => Role::Dots,
        Tok::LParen | Tok::LBracket => Role::Open,
        Tok::RParen | Tok::RBracket => Role::Close,
        Tok::LBrace => Role::OpenBlock,
        Tok::RBrace => Role::CloseBlock,
        Tok::Lt if is_type => Role::OpenTypes,
        Tok::Gt if is_type => Role::CloseTypes,
        Tok::Dot | Tok::DotDot => Role::Dots,
        Tok::Comma | Tok::Semi | Tok::Colon => Role::After,
        Tok::Question => Role::Question,
        Tok::Bang | Tok::Tilde => Role::Sign,
        Tok::Minus => {
            // As in the parser: at the start of a line, a statement starts with it.
            let starts = token.newline && !in_brackets;
            let before = index.checked_sub(1).map(|before| &tokens[before].tok);
            match before {
                Some(before) if ends_value(before) && !starts => Role::Between,
                _ => Role::Sign,
            }
        }
        Tok::Ident(_) | Tok::Int(_) | Tok::Float(_) | Tok::Decimal(_) | Tok::Str(_) => Role::Word,
        Tok::Sql(_) | Tok::This | Tok::True | Tok::False | Tok::Eof => Role::Word,
        // In a type, as in `fn(Int) -> Int`.
        Tok::Fn if tokens[index + 1].tok == Tok::LParen => Role::Word,
        Tok::Fn
        | Tok::Struct
        | Tok::Enum
        | Tok::Match
        | Tok::Mut
        | Tok::Take
        | Tok::Let
        | Tok::Var
        | Tok::Const
        | Tok::Return
        | Tok::If
        | Tok::Else
        | Tok::While
        | Tok::For
        | Tok::In
        | Tok::Break
        | Tok::Continue
        | Tok::Import
        | Tok::Pub
        | Tok::Trait
        | Tok::Private
        | Tok::Scope
        | Tok::Spawn => Role::Keyword,
        Tok::Arrow
        | Tok::FatArrow
        | Tok::Assign
        | Tok::PlusAssign
        | Tok::MinusAssign
        | Tok::StarAssign
        | Tok::SlashAssign
        | Tok::PercentAssign
        | Tok::AmpAssign
        | Tok::PipeAssign
        | Tok::CaretAssign
        | Tok::ShlAssign
        | Tok::Plus
        | Tok::Star
        | Tok::Slash
        | Tok::Percent
        | Tok::EqEq
        | Tok::NotEq
        | Tok::Lt
        | Tok::Le
        | Tok::Gt
        | Tok::Ge
        | Tok::AndAnd
        | Tok::OrOr
        | Tok::Amp
        | Tok::Pipe
        | Tok::Caret
        | Tok::Shl => Role::Between,
    }
}

/// Whether a value can end with this token, so that a `-` after it takes something away.
fn ends_value(tok: &Tok) -> bool {
    matches!(
        tok,
        Tok::Ident(_)
            | Tok::Int(_)
            | Tok::Float(_)
            | Tok::Decimal(_)
            | Tok::Str(_)
            | Tok::Sql(_)
            | Tok::This
            | Tok::True
            | Tok::False
            | Tok::RParen
            | Tok::RBracket
            | Tok::RBrace
            | Tok::Question
    )
}

/// Whether there is a space between two tokens in a line.
fn has_space((tok, before): (&Tok, Role), (next, after): (&Tok, Role)) -> bool {
    match (before, after) {
        // Two of them together look like something else.
        (Role::Sign, Role::Sign) => *tok == Tok::Minus && *next == Tok::Minus,
        // `>>` and `>>=`
        (Role::Between, Role::Between) => *tok != Tok::Gt,
        // `[:]`
        (Role::After, Role::Close) => false,
        (Role::OpenBlock, Role::CloseBlock) => false,
        (Role::Open | Role::OpenTypes | Role::Sign | Role::Dots, _) => false,
        (_, Role::Close | Role::CloseTypes | Role::OpenTypes) => false,
        (_, Role::After | Role::Question | Role::Dots) => false,
        // A call, an element, or the parameters of a function.
        (Role::Word | Role::Close | Role::CloseTypes | Role::Question, Role::Open) => false,
        (Role::CloseBlock, Role::Open) => false,
        _ => true,
    }
}

/// Words that something with a `{` belongs to.
fn starts_header(tok: &Tok) -> bool {
    matches!(
        tok,
        Tok::Fn
            | Tok::Struct
            | Tok::Enum
            | Tok::Trait
            | Tok::Match
            | Tok::If
            | Tok::While
            | Tok::For
            | Tok::Scope
    )
}

/// Whether the line after this token goes on with the same thing.
fn goes_on(tok: &Tok, role: Role) -> bool {
    let is_header = matches!(
        tok,
        Tok::If | Tok::While | Tok::For | Tok::In | Tok::Match | Tok::Let | Tok::Var | Tok::Const
    );
    matches!(role, Role::Between | Role::Sign | Role::Dots) || is_header || *tok == Tok::Colon
}

fn lines<'t>(text: &'t str, tokens: &[Token], types: &HashSet<usize>) -> Vec<Line<'t>> {
    let mut lines: Vec<Line> = Vec::new();
    let mut open = vec![Open {
        inside: 0,
        end: 0,
        header: None,
        has_lines: true,
    }];
    // Which of them are `(` or `[`, where line breaks mean nothing.
    let mut brackets = vec![false];
    let mut before: Option<(&Tok, Role)> = None;
    let mut end = 0;
    let mut after_gap = false;
    let mut in_import = false;
    // Where the author has started the line.
    let mut started = 0;
    for (index, token) in tokens.iter().enumerate() {
        let (start, stop) = (token.span.start as usize, token.span.end as usize);
        let gap = Gap::new(&text[end..start]);
        let in_brackets = *brackets.last().expect("the file is around all");
        in_import = token.tok == Tok::Import || in_import && !token.newline;
        let role = role(
            tokens,
            index,
            types.contains(&index),
            in_brackets,
            in_import,
        );

        let around = open.last_mut().expect("the file is around all");
        let closes = matches!(role, Role::Close | Role::CloseBlock | Role::CloseTypes);
        let level = match before {
            _ if closes => around.end,
            Some((tok, last))
                if token.tok != Tok::LBrace
                    && (goes_on(tok, last) || matches!(role, Role::Between | Role::Dots)) =>
            {
                around.inside + if around.has_lines { LEVEL } else { 0 }
            }
            _ => around.inside,
        };
        // A comment in front of the end of a block still belongs into it.
        let comments = if closes { around.inside } else { level };

        let (first, others) = gap.lines.split_first().expect("there is at least one");
        if let Some(comment) = *first {
            let at = comment.as_ptr() as usize - text.as_ptr() as usize;
            match lines.last_mut() {
                Some(line) if before.is_some() => {
                    let at = text[started..at].chars().count();
                    line.comment = Some(Comment { text: comment, at });
                }
                // At the start of the file.
                _ => lines.push(alone(comment, 0, false)),
            }
        }
        for (i, comment) in others.iter().enumerate() {
            match comment {
                Some(comment) => {
                    lines.push(alone(comment, comments, std::mem::take(&mut after_gap)));
                }
                // The last one is the start of the line with the token.
                None => after_gap |= i + 1 < others.len(),
            }
        }
        if token.tok == Tok::Eof {
            break;
        }

        let is_new = before.is_none() || !others.is_empty();
        if is_new {
            around.has_lines |= !closes;
            started = start;
            lines.push(Line {
                after_gap: std::mem::take(&mut after_gap),
                indent: level,
                code: String::new(),
                comment: None,
            });
        }
        let line = lines.last_mut().expect("there is one for the token");
        if !is_new && before.is_some_and(|before| has_space(before, (&token.tok, role))) {
            line.code.push(' ');
        }
        line.code.push_str(&text[start..stop]);
        // The last line of a query is what counts for a comment after it.
        if let Some(last) = text[start..stop].rfind('\n') {
            started = start + last + 1;
        }
        let indent = line.indent;

        let around = open.last_mut().expect("the file is around all");
        if starts_header(&token.tok) && role == Role::Keyword {
            around.header.get_or_insert(indent);
        }
        match role {
            Role::Open | Role::OpenBlock | Role::OpenTypes => {
                let header = match role {
                    Role::OpenBlock => around.header.take(),
                    _ => None,
                };
                let end = header.unwrap_or(indent);
                open.push(Open {
                    inside: end + LEVEL,
                    end,
                    header: None,
                    has_lines: false,
                });
                brackets.push(role == Role::Open);
            }
            _ if closes => {
                open.pop();
                brackets.pop();
            }
            _ => {}
        }
        before = Some((&token.tok, role));
        end = stop;
    }
    lines
}

fn alone(comment: &str, indent: usize, after_gap: bool) -> Line<'_> {
    Line {
        after_gap,
        indent,
        code: String::new(),
        comment: Some(Comment {
            text: comment,
            at: 0,
        }),
    }
}

fn write(lines: &[Line]) -> String {
    let mut out = String::new();
    let mut lines = lines;
    while let Some(first) = lines.first() {
        // Comments at the ends of several lines start in the same column.
        // The lines of a query have their own spaces, so this is not for them.
        let has_both = |line: &Line| {
            !line.code.is_empty() && !line.code.contains('\n') && line.comment.is_some()
        };
        let same = |line: &&Line| has_both(line) && line.indent == first.indent;
        let more = lines[1..]
            .iter()
            .take_while(|line| same(line) && !line.after_gap);
        let count = if has_both(first) { 1 + more.count() } else { 1 };
        let (these, rest) = lines.split_at(count);
        let width = |line: &Line| {
            let last = line.code.rsplit('\n').next();
            last.map_or(0, |last| last.chars().count())
        };
        let longest = these.iter().map(width).max().unwrap_or(0);
        let wanted = these.iter().filter_map(|line| line.comment.as_ref());
        let wanted = wanted.map(|comment| comment.at).min().unwrap_or(0);
        let column = wanted.max(longest + 1);
        for line in these {
            if line.after_gap && !out.is_empty() {
                out.push('\n');
            }
            out.extend(std::iter::repeat_n(' ', line.indent));
            out.push_str(&line.code);
            if let Some(comment) = &line.comment {
                if !line.code.is_empty() {
                    out.extend(std::iter::repeat_n(' ', column - width(line)));
                }
                out.push_str(comment.text);
            }
            out.push('\n');
        }
        lines = rest;
    }
    out
}

/// Whether both texts have the same tokens, line breaks and comments. Nothing counts that is in
/// front of the first token, except for comments.
fn is_same(text: &str, tokens: &[Token], result: &str) -> bool {
    let mut diags = Vec::new();
    let others = lexer::lex(result, 0, &mut diags);
    let parts = |text: &str, tokens: &[Token]| {
        let mut end = 0;
        let parts = tokens.iter().enumerate().map(|(index, token)| {
            let (start, stop) = (token.span.start as usize, token.span.end as usize);
            let mut gap = Gap::new(&text[end..start]);
            end = stop;
            if index == 0 {
                gap.lines.insert(0, None);
            }
            // Whether a comment comes after code or has its own line counts as well.
            let after_code = gap.lines[0].map(str::to_string);
            let alone = gap.lines[1..].iter().flatten();
            let alone: Vec<String> = alone.map(|comment| comment.to_string()).collect();
            let kind = std::mem::discriminant(&token.tok);
            let code = text[start..stop].to_string();
            (kind, code, token.newline || index == 0, after_code, alone)
        });
        parts.collect::<Vec<_>>()
    };
    diags.is_empty() && parts(text, tokens) == parts(result, &others)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::lexer::StrTok;

    #[track_caller]
    fn formatted(text: &str) -> String {
        format(text, false).unwrap_or_else(|why| panic!("{why:?}:\n{text}"))
    }

    #[test]
    fn spaces_and_lines() {
        for (from, to) in [
            ("fn main( ){print( 1+2 )}", "fn main() { print(1 + 2) }\n"),
            ("\n\n\nfn main() { }\n\n\n", "fn main() {}\n"),
            ("", ""),
            (
                "fn f(){let a=b . spawn( 1 )}",
                "fn f() { let a = b.spawn(1) }\n",
            ),
            ("\n \n", ""),
            ("// only this  \n", "// only this\n"),
            ("\n\n// first\n\n\n\n// second", "// first\n\n// second\n"),
            ("\u{feff}import std / http\r\n", "import std/http\n"),
            (
                "import a / b as c\nfn f(a:Int,b :Map<Int ,List<A . B>>)->Int{return a/b}",
                "import a/b as c\nfn f(a: Int, b: Map<Int, List<A.B>>) -> Int { return a / b }\n",
            ),
            (
                "fn f() {\nlet x=-1- -2 -(- 3)\nx=- - 4;y+=! a\nlet z=[ : ]\n}",
                "fn f() {\n    let x = -1 - -2 - (-3)\n    x = - -4; y += !a\n    let z = [:]\n}\n",
            ),
            (
                "fn f() { return a [ 0 ] . b (1) ? . c ( mut d ) [ 1 ] }",
                "fn f() { return a[0].b(1)?.c(mut d)[1] }\n",
            ),
            // Not types, although they look like some.
            ("fn f() { g(a<b,c>d) }", "fn f() { g(a < b, c > d) }\n"),
            (
                "struct A<T:Key+Text>:B<T>{x :T as \"y\"}\nenum E{A(Int),B}",
                "struct A<T: Key + Text>: B<T> { x: T as \"y\" }\nenum E { A(Int), B }\n",
            ),
            (
                "fn f() { for i in 0 .. n+1 { if(a){} else{} } while ! b{} }",
                "fn f() { for i in 0..n + 1 { if (a) {} else {} } while !b {} }\n",
            ),
            (
                "fn f() { let p=Point{x:1,y:- 2} ; spawn g ( ) ; match a{A=>b,_=>{}} }",
                "fn f() { let p = Point { x: 1, y: -2 }; spawn g(); match a { A => b, _ => {} } }\n",
            ),
            // These would be another word.
            ("fn f() { g(sql) }", "fn f() { g(sql) }\n"),
            (
                "fn f() { g(sql\"a\n  b ${ c+d }\"  , \"${ e+f }  //\") }// g",
                "fn f() { g(sql\"a\n  b ${ c+d }\", \"${ e+f }  //\") }  // g\n",
            ),
            (
                "test   \"a  b\"with faults{ assert(true) }",
                "test \"a  b\" with faults { assert(true) }\n",
            ),
        ] {
            assert_eq!(formatted(from), to, "{from}");
            assert_eq!(formatted(to), to);
        }
    }

    #[test]
    fn levels() {
        let to = "\
fn f(
    a: Int,
    b: Int,
) -> Int {
    // in here
    if a
        && b {
        g()
    } else if c {
        h([
            1,
            2,
        ], x)
        // at the end
    }
    let x = a
        .b()
        // about c
        .c([
            d
        ])
        + 5
    -x
    assert(a == 1
        && b == 2)
    g(
        a
            + b,
        c,
    )
    let y =
        match x {
            A =>
                b
            C => {
                d
            }
        }
    return g(a, [
        b
    ])
}

struct A<
    T,
>: B {
    x: T
}
// the end
";
        let flat: Vec<&str> = to.lines().map(str::trim_start).collect();
        assert_eq!(formatted(&flat.join("\n")), to);
        let deep: Vec<String> = flat.iter().map(|line| format!("\t   {line}\t ")).collect();
        let result = formatted(&deep.join("\r\n\n"));
        assert_eq!(result.replace("\n\n", "\n"), to.replace("\n\n", "\n"));
    }

    #[test]
    fn comments_at_the_ends_of_lines() {
        for (from, to) in [
            // One alone stays where it is, but not without a space.
            ("a()// b", "a() // b"),
            ("a()      // b", "a()      // b"),
            // Several start in the same column.
            ("a() // b\naa() // c", "a()  // b\naa() // c"),
            ("a()    // b\naa()    // c", "a()    // b\naa()   // c"),
            (
                "a()   // b\naaaaaaaa() // c",
                "a()        // b\naaaaaaaa() // c",
            ),
            // An empty line, or one without, is between two groups.
            ("a() // b\n\naa() // c", "a() // b\n\naa() // c"),
            ("a() // b\nc()\naa() // c", "a() // b\nc()\naa() // c"),
            // The last line of a query has its own spaces, so what comes after it is no neighbour.
            (
                "a(sql\"\n b\")  // c\nd() // e",
                "a(sql\"\n b\")  // c\nd() // e",
            ),
            (
                "a(\"ä\") // b\naaaaaa() // c",
                "a(\"ä\")   // b\naaaaaa() // c",
            ),
        ] {
            let within = |text: &str| format!("fn f() {{\n{text}\n}}\n");
            let deeper = |text: &str| {
                let lines = text.split('\n').map(|line| match line {
                    "" => String::new(),
                    // This is in a query.
                    _ if line.starts_with(' ') => line.to_string(),
                    _ => format!("    {line}"),
                });
                within(&lines.collect::<Vec<_>>().join("\n"))
            };
            assert_eq!(formatted(&within(from)), deeper(to), "{from}");
            assert_eq!(formatted(&deeper(to)), deeper(to));
        }
    }

    #[test]
    fn files_with_mistakes_stay() {
        for text in [
            "fn main() {",
            "fn main() { \"a }",
            "fn main() { a | }",
            "fn main() { a > > b }",
            "struct",
        ] {
            let Err(Unformatted::Wrong(diags)) = format(text, false) else {
                panic!("{text}");
            };
            assert!(!diags.is_empty());
        }
    }

    /// All programs of this project, and whether they are in the standard library.
    fn programs() -> Vec<(PathBuf, String, bool)> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut folders = vec![
            (root.join("std"), true),
            (root.join("../../examples"), false),
            (root.join("../../tests"), false),
        ];
        let mut programs = Vec::new();
        while let Some((folder, in_std)) = folders.pop() {
            for entry in fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push((path, in_std));
                } else if path.extension().is_some_and(|e| e == "cns") {
                    let text = fs::read_to_string(&path).unwrap();
                    programs.push((path, text, in_std));
                }
            }
        }
        programs.sort();
        assert!(programs.len() > 250, "{}", programs.len());
        programs
    }

    /// If this fails: `CNS_FORMAT=1 cargo test -p cns-syntax formatted` writes the files.
    #[test]
    fn all_programs_are_formatted() {
        let writes = std::env::var_os("CNS_FORMAT").is_some();
        let mut others = Vec::new();
        for (path, text, in_std) in programs() {
            // Those that are about mistakes in the grammar stay as they are.
            let Ok(result) = format(&text, in_std) else {
                continue;
            };
            if result != text {
                if writes {
                    fs::write(&path, result).unwrap();
                }
                others.push(path);
            }
        }
        assert!(writes || others.is_empty(), "not formatted: {others:?}");
    }

    /// Prints what each word of all programs is. `editors/vscode/test` compares the colours with that.
    #[test]
    #[ignore = "it is for another test, and checks nothing itself"]
    fn words() {
        fn show(tokens: &[Token], text: &str, in_hole: bool, out: &mut String) {
            let mut last = 0;
            for token in tokens {
                let (start, end) = (token.span.start as usize, token.span.end as usize);
                let mut line = |kind: &str, start: usize, end: usize| {
                    out.push_str(&format!("{kind} {start} {end}\n"));
                };
                // What is between two words are spaces and comments.
                while let Some(at) = text[last..start].find("//").filter(|_| !in_hole) {
                    let length = text[last + at..].find('\n');
                    let after = length.map_or(text.len(), |length| last + at + length);
                    line("comment", last + at, after);
                    last = after;
                }
                last = end;
                let (kind, parts) = match &token.tok {
                    Tok::Eof => continue,
                    Tok::Str(parts) => ("string", &parts[..]),
                    Tok::Sql(parts) => ("query", &parts[..]),
                    Tok::Ident(_) => ("name", &[][..]),
                    Tok::Int(_) | Tok::Float(_) | Tok::Decimal(_) => ("number", &[][..]),
                    _ if text[start..end].starts_with(char::is_alphabetic) => ("keyword", &[][..]),
                    _ => ("sign", &[][..]),
                };
                line(kind, start, end);
                for part in parts {
                    if let StrTok::Hole(tokens) = part {
                        let first = tokens[0].span.start as usize;
                        let open = text[..first].rfind("${").unwrap();
                        let close = tokens.last().unwrap().span.end as usize + 1;
                        out.push_str(&format!("hole {open} {close}\n"));
                        show(tokens, text, true, out);
                    }
                }
            }
        }
        let mut out = String::new();
        for (path, text, _) in programs() {
            let mut diags = Vec::new();
            let tokens = lexer::lex(&text, 0, &mut diags);
            // Colours for what is no program at all are a matter of taste.
            if diags.is_empty() {
                out.push_str(&format!("file {}\n", path.display()));
                show(&tokens, &text, false, &mut out);
            }
        }
        println!("{out}");
    }

    /// A small random generator (xorshift).
    struct Random(u64);

    impl Random {
        fn below(&mut self, n: u64) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0 % n
        }

        fn spaces(&mut self) -> &'static str {
            ["", " ", "  ", "\t", " \u{a0} ", "        "][self.below(6) as usize]
        }
    }

    /// Writes a program with other spaces and more empty lines. With `comments`, some are added.
    /// Without, those that are there are left out.
    fn mess_up(text: &str, tokens: &[Token], random: &mut Random, comments: bool) -> String {
        let mut out = String::new();
        let mut end = 0;
        for token in tokens {
            let (start, stop) = (token.span.start as usize, token.span.end as usize);
            let gap = &text[end..start];
            // `>>` moves bits only if both are next to each other. After a type, it does not matter.
            if gap.is_empty() && text[start..].starts_with('>') && text[..end].ends_with(" >") {
                out.push_str(&text[start..stop]);
                end = stop;
                continue;
            }
            let count = gap.matches('\n').count();
            for (i, line) in gap.split('\n').enumerate() {
                if i > 0 {
                    out.push_str(if random.below(9) == 0 { "\r\n" } else { "\n" });
                    // One empty line can become more, but there is none where was none.
                    if i > 1 && line.trim().is_empty() && random.below(3) == 0 {
                        out.push_str("\n \n");
                    }
                }
                out.push_str(random.spaces());
                match line.find("//") {
                    Some(at) if comments => out.push_str(&line[at..]),
                    _ if comments && i < count && random.below(8) == 0 => {
                        out.push_str("//  what? \"${ // ");
                        out.push_str(random.spaces());
                    }
                    _ => {}
                }
            }
            let code = &text[start..stop];
            // Without anything in between, this could be read as one token.
            let is_word = |c: char| c.is_alphanumeric() || "_.\"".contains(c);
            let joins = |a: char, b: char| {
                is_word(a) && is_word(b) || "+-*/%=<>!&|.".contains(a) && "=>&|./".contains(b)
            };
            if let (Some(a), Some(b)) = (out.chars().last(), code.chars().next())
                && joins(a, b)
            {
                out.push(' ');
            }
            out.push_str(code);
            end = stop;
        }
        out
    }

    #[test]
    fn spaces_make_no_difference() {
        let mut random = Random(0xf0a7);
        let mut tried = 0;
        for (path, text, in_std) in programs() {
            let lexed = |text: &str| lexer::lex(text, 0, &mut Vec::new());
            let tokens = lexed(&text);
            if format(&text, in_std).is_err() {
                continue;
            }
            let try_format = |text: &str| {
                format(text, in_std)
                    .unwrap_or_else(|why| panic!("{}: {why:?}\n{text}", path.display()))
            };
            let plain = |tokens: &[Token], text: &str| {
                let tokens = tokens.iter().map(|token| {
                    let code = &text[token.span.start as usize..token.span.end as usize];
                    (code.to_string(), token.newline)
                });
                tokens.collect::<Vec<_>>()
            };
            // Without comments, only one text can come out.
            let bare = mess_up(&text, &tokens, &mut random, false);
            let result = try_format(&bare);
            for _ in 0..3 {
                let other = mess_up(&text, &tokens, &mut random, false);
                assert_eq!(try_format(&other), result, "{}:\n{other}", path.display());
            }
            // With comments, they stay, and a second time changes nothing.
            for _ in 0..3 {
                let other = mess_up(&text, &tokens, &mut random, true);
                let result = try_format(&other);
                assert_eq!(try_format(&result), result, "{}", path.display());
                assert!(plain(&lexed(&result), &result) == plain(&tokens, &text));
                let count = |text: &str| text.matches("//  what? \"${ //").count();
                assert_eq!(count(&result), count(&other));
                assert!(!result.contains(" \n") || text.contains(" \n"));
                tried += 1;
            }
        }
        assert!(tried > 700, "{tried}");
    }
}
