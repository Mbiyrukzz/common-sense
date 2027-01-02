use crate::ast::Decimal;
use crate::sql::{self, Piece};
use crate::{Diagnostic, Source, Span};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    Ident(String),
    Int(u64),
    Float(f64),
    Decimal(Decimal),
    Str(Vec<StrTok>),
    /// `sql"..."`
    Sql(Vec<StrTok>),
    Fn,
    Struct,
    Enum,
    Const,
    Match,
    Mut,
    Take,
    Let,
    Var,
    Return,
    If,
    Else,
    While,
    For,
    In,
    Break,
    Continue,
    Import,
    Pub,
    Trait,
    Private,
    Scope,
    Spawn,
    /// `self`
    This,
    True,
    False,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semi,
    Arrow,
    FatArrow,
    Question,
    Dot,
    DotDot,
    Assign,
    PlusAssign,
    MinusAssign,
    StarAssign,
    SlashAssign,
    PercentAssign,
    AmpAssign,
    PipeAssign,
    CaretAssign,
    ShlAssign,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    AndAnd,
    OrOr,
    Bang,
    Amp,
    Pipe,
    Caret,
    Tilde,
    /// `<<`. There is none for `>>`, as `List<List<Int>>` has two that belong to different things.
    Shl,
    Eof,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StrTok {
    Text(String),
    /// The tokens inside `${...}`, ending with `Eof`.
    Hole(Vec<Token>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
    /// True if a line break separates this token from the previous one.
    pub newline: bool,
}

impl Token {
    /// Whether this token is one like that, or has one inside of a `${...}`.
    pub fn any(&self, is_wanted: &impl Fn(&Tok) -> bool) -> bool {
        let in_hole = |part: &StrTok| match part {
            StrTok::Text(_) => false,
            StrTok::Hole(tokens) => tokens.iter().any(|token| token.any(is_wanted)),
        };
        is_wanted(&self.tok)
            || matches!(&self.tok, Tok::Str(parts) | Tok::Sql(parts) if parts.iter().any(in_hole))
    }
}

/// How deeply strings may nest inside `${...}` holes.
const MAX_STRING_NESTING: u32 = 8;

/// `base` is the position that the text starts at.
pub fn lex(src: &str, base: u32, diags: &mut Vec<Diagnostic>) -> Vec<Token> {
    let mut lexer = Lexer {
        src,
        base: base as usize,
        pos: 0,
        nesting: 0,
        diags,
    };
    lexer.tokens(None).0
}

/// Each character of the `sql"..."` at this place, and each `${...}` in it. The file has to be one without
/// mistakes.
pub fn query_at(source: &Source, span: Span) -> Vec<Piece> {
    let mut diags = Vec::new();
    let mut lexer = Lexer {
        src: &source.text,
        base: source.start as usize,
        pos: (span.start - source.start) as usize + "sql".len(),
        nesting: 0,
        diags: &mut diags,
    };
    let mut pieces = Vec::new();
    if lexer.byte(0) == b'"' {
        lexer.string(Some(&mut pieces));
    }
    pieces
}

struct Lexer<'s, 'd> {
    src: &'s str,
    base: usize,
    /// Counted from the start of `src`.
    pos: usize,
    nesting: u32,
    diags: &'d mut Vec<Diagnostic>,
}

impl Lexer<'_, '_> {
    fn span(&self, start: usize, end: usize) -> Span {
        Span::new(self.base + start, self.base + end)
    }

    fn peek(&self) -> Option<char> {
        self.src[self.pos..].chars().next()
    }

    fn byte(&self, ahead: usize) -> u8 {
        *self.src.as_bytes().get(self.pos + ahead).unwrap_or(&0)
    }

    fn take_while(&mut self, pred: impl Fn(char) -> bool) -> &str {
        let start = self.pos;
        while let Some(c) = self.peek().filter(|&c| pred(c)) {
            self.pos += c.len_utf8();
        }
        &self.src[start..self.pos]
    }

    /// Lexes to the end of the file or, when `hole` is the span of a `${`, to
    /// its closing brace. The flag is false if that brace is missing.
    fn tokens(&mut self, hole: Option<Span>) -> (Vec<Token>, bool) {
        let mut out = Vec::new();
        let mut newline = false;
        let mut braces = 0u32;
        let closed = loop {
            let start = self.pos;
            let Some(c) = self.peek() else {
                break hole.is_none();
            };
            if c == '\n' {
                if hole.is_some() {
                    break false;
                }
                newline = true;
                self.pos += 1;
                continue;
            }
            // Some editors put a byte order mark at the start of a file.
            if c.is_whitespace() || (c == '\u{feff}' && start == 0) {
                self.pos += c.len_utf8();
                continue;
            }
            if self.src[self.pos..].starts_with("//") {
                self.take_while(|c| c != '\n');
                continue;
            }
            if hole.is_some() {
                match c {
                    '{' => braces += 1,
                    '}' if braces == 0 => break true,
                    '}' => braces -= 1,
                    _ => {}
                }
            }
            if let Some(mut tok) = self.token(c) {
                // A `godot.MultiplayerSpawner` has a function with this name, and only a name can come after a dot.
                let is_after_dot = out.last().is_some_and(|last: &Token| last.tok == Tok::Dot);
                if tok == Tok::Spawn && is_after_dot {
                    tok = Tok::Ident("spawn".to_string());
                }
                out.push(Token {
                    tok,
                    span: self.span(start, self.pos),
                    newline: std::mem::take(&mut newline),
                });
            }
        };
        if let (Some(open), false) = (hole, closed) {
            self.diags.push(Diagnostic::new(
                "E0102",
                open,
                "unclosed `${` in string",
                "this needs a matching `}` on the same line",
            ));
        }
        out.push(Token {
            tok: Tok::Eof,
            span: self.span(self.pos, self.pos),
            newline: true,
        });
        (out, closed)
    }

    /// Lexes one token starting with `c`, or reports an error and skips it.
    fn token(&mut self, c: char) -> Option<Tok> {
        if c.is_ascii_digit() {
            return self.number();
        }
        if c == '"' {
            return Some(Tok::Str(self.string(None)));
        }
        if c.is_alphabetic() || c == '_' {
            let word = self.take_while(|c| c.is_alphanumeric() || c == '_');
            let word = keyword(word).unwrap_or_else(|| Tok::Ident(word.to_string()));
            let is_query = self.byte(0) == b'"' && word == Tok::Ident("sql".to_string());
            return Some(if is_query { self.query() } else { word });
        }

        if self.src[self.pos..].starts_with("<<=") {
            self.pos += 3;
            return Some(Tok::ShlAssign);
        }
        let two = match (self.byte(0), self.byte(1)) {
            (b'-', b'>') => Some(Tok::Arrow),
            (b'=', b'>') => Some(Tok::FatArrow),
            (b'.', b'.') => Some(Tok::DotDot),
            (b'+', b'=') => Some(Tok::PlusAssign),
            (b'-', b'=') => Some(Tok::MinusAssign),
            (b'*', b'=') => Some(Tok::StarAssign),
            (b'/', b'=') => Some(Tok::SlashAssign),
            (b'%', b'=') => Some(Tok::PercentAssign),
            (b'=', b'=') => Some(Tok::EqEq),
            (b'!', b'=') => Some(Tok::NotEq),
            (b'<', b'=') => Some(Tok::Le),
            (b'>', b'=') => Some(Tok::Ge),
            (b'&', b'&') => Some(Tok::AndAnd),
            (b'|', b'|') => Some(Tok::OrOr),
            (b'&', b'=') => Some(Tok::AmpAssign),
            (b'|', b'=') => Some(Tok::PipeAssign),
            (b'^', b'=') => Some(Tok::CaretAssign),
            (b'<', b'<') => Some(Tok::Shl),
            _ => None,
        };
        if two.is_some() {
            self.pos += 2;
            return two;
        }

        let start = self.pos;
        self.pos += c.len_utf8();
        Some(match c {
            '(' => Tok::LParen,
            ')' => Tok::RParen,
            '{' => Tok::LBrace,
            '}' => Tok::RBrace,
            '[' => Tok::LBracket,
            ']' => Tok::RBracket,
            ',' => Tok::Comma,
            '.' => Tok::Dot,
            '?' => Tok::Question,
            ':' => Tok::Colon,
            ';' => Tok::Semi,
            '=' => Tok::Assign,
            '+' => Tok::Plus,
            '-' => Tok::Minus,
            '*' => Tok::Star,
            '/' => Tok::Slash,
            '%' => Tok::Percent,
            '<' => Tok::Lt,
            '>' => Tok::Gt,
            '!' => Tok::Bang,
            '&' => Tok::Amp,
            '|' => Tok::Pipe,
            '^' => Tok::Caret,
            '~' => Tok::Tilde,
            _ => {
                let mut diag = Diagnostic::new(
                    "E0101",
                    self.span(start, self.pos),
                    format!("unexpected character `{}`", c.escape_debug()),
                    "not part of the language",
                );
                if c == '\'' {
                    diag = diag.help("strings use double quotes");
                }
                self.diags.push(diag);
                return None;
            }
        })
    }

    fn number(&mut self) -> Option<Tok> {
        let start = self.pos;
        let digit = |c: char| c.is_ascii_digit() || c == '_';
        let hex = self.byte(0) == b'0' && self.byte(1) == b'x';
        let mut float = false;
        let mut exponent = false;
        if hex {
            self.pos += 2;
        } else {
            self.take_while(digit);
            // `1..5` is a range, so a point only belongs to the number when a
            // digit follows it.
            if self.byte(0) == b'.' && self.byte(1).is_ascii_digit() {
                float = true;
                self.pos += 1;
                self.take_while(digit);
            }
            let sign = usize::from(matches!(self.byte(1), b'+' | b'-'));
            if matches!(self.byte(0), b'e' | b'E') && self.byte(1 + sign).is_ascii_digit() {
                (float, exponent) = (true, true);
                self.pos += 1 + sign;
                self.take_while(digit);
            }
        }
        // Swallow anything glued on, so `12abc` is one error and not two tokens.
        let suffix = self.take_while(|c| c.is_alphanumeric() || c == '_');
        let exact = suffix == "d" && !hex;

        let text = self.src[start..self.pos].replace('_', "");
        let parsed = if hex {
            u64::from_str_radix(&text[2..], 16).ok().map(Tok::Int)
        } else if exact && !exponent {
            decimal(text.trim_end_matches('d')).map(Tok::Decimal)
        } else if float {
            text.parse()
                .ok()
                .filter(|f: &f64| f.is_finite())
                .map(Tok::Float)
        } else {
            text.parse().ok().map(Tok::Int)
        };
        if parsed.is_none() {
            let mut diag = Diagnostic::new(
                "E0103",
                self.span(start, self.pos),
                "invalid number",
                "malformed or too large",
            );
            if exact {
                diag = diag.help(match exponent {
                    true => "write all digits of a Decimal, as in `1000d`".to_string(),
                    false => format!("a Decimal has at most {} digits", Decimal::DIGITS),
                });
            }
            self.diags.push(diag);
        }
        // Still yield a number, so the parser does not report a second error.
        Some(parsed.unwrap_or(Tok::Int(0)))
    }

    /// The part of `sql"..."` that starts with the quote.
    fn query(&mut self) -> Tok {
        let mut pieces = Vec::new();
        let before = self.diags.len();
        let mut parts = self.string(Some(&mut pieces));
        // After other mistakes, a part can be missing.
        if self.diags.len() == before {
            match sql::check(&pieces) {
                Ok(false) => {}
                // What gets joined to this must not become a part of the comment.
                Ok(true) => match parts.last_mut() {
                    Some(StrTok::Text(text)) => text.push('\n'),
                    _ => parts.push(StrTok::Text("\n".to_string())),
                },
                Err(diag) => self.diags.push(diag),
            }
        }
        Tok::Sql(parts)
    }

    /// The parts of a string. With `pieces`, it is a query, which can go over several lines.
    /// They get each character and each `${...}` of it.
    fn string(&mut self, mut pieces: Option<&mut Vec<Piece>>) -> Vec<StrTok> {
        let start = self.pos;
        self.pos += 1;
        let mut parts = Vec::new();
        let mut text = String::new();
        loop {
            let at = self.pos;
            let c = match self.peek() {
                None if pieces.is_some() => {
                    let message = "unterminated query";
                    let label = "this needs a closing `\"`";
                    let open = self.span(start, start + 1);
                    self.diags
                        .push(Diagnostic::new("E0104", open, message, label));
                    break;
                }
                Some('\n') if pieces.is_some() => '\n',
                // Editors on Windows can end lines with both. The query has to stay the same there, as databases remember it.
                Some('\r') if pieces.is_some() && self.byte(1) == b'\n' => {
                    self.pos += 1;
                    continue;
                }
                None | Some('\n') => {
                    self.diags.push(Diagnostic::new(
                        "E0104",
                        self.span(start, self.pos),
                        "unterminated string",
                        "this string needs a closing `\"` on the same line",
                    ));
                    break;
                }
                Some(c) => c,
            };
            self.pos += c.len_utf8();
            let length = text.len();
            match c {
                '"' => break,
                '\\' => {
                    let escape = self.peek().filter(|&c| c != '\n');
                    self.pos += escape.map_or(0, char::len_utf8);
                    match escape {
                        Some('n') => text.push('\n'),
                        Some('t') => text.push('\t'),
                        Some('r') => text.push('\r'),
                        Some('0') => text.push('\0'),
                        Some(c @ ('"' | '\\' | '$')) => text.push(c),
                        _ => self.diags.push(
                            Diagnostic::new(
                                "E0105",
                                self.span(at, self.pos),
                                "unknown escape sequence",
                                "not a valid escape",
                            )
                            .help("valid escapes: \\n \\t \\r \\0 \\\" \\\\ \\$"),
                        ),
                    }
                }
                '$' if self.byte(0) == b'{' => {
                    self.pos += 1;
                    let open = self.span(at, self.pos);
                    if self.nesting == MAX_STRING_NESTING {
                        self.diags.push(Diagnostic::new(
                            "E0106",
                            open,
                            "strings are nested too deeply",
                            "move this into a variable",
                        ));
                        self.take_while(|c| c != '\n');
                        break;
                    }
                    if !text.is_empty() {
                        parts.push(StrTok::Text(std::mem::take(&mut text)));
                    }
                    self.nesting += 1;
                    let (tokens, closed) = self.tokens(Some(open));
                    self.nesting -= 1;
                    parts.push(StrTok::Hole(tokens));
                    if !closed {
                        break;
                    }
                    self.pos += 1;
                    if let Some(pieces) = &mut pieces {
                        pieces.push((self.span(at, self.pos), None));
                    }
                }
                c => text.push(c),
            }
            if let Some(pieces) = &mut pieces
                && let Some(c) = text[length.min(text.len())..].chars().next()
            {
                pieces.push((self.span(at, self.pos), Some(c)));
            }
        }
        if !text.is_empty() || parts.is_empty() {
            parts.push(StrTok::Text(text));
        }
        parts
    }
}

/// Reads digits that may have a point between them. `None` if there are too many.
fn decimal(text: &str) -> Option<Decimal> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let scale = u32::try_from(fraction.len()).ok()?;
    let digits = format!("{whole}{fraction}");
    let significant = digits.trim_start_matches('0');
    if scale > Decimal::DIGITS || significant.len() > Decimal::DIGITS as usize {
        return None;
    }
    let coefficient = match significant {
        "" => 0,
        _ => significant.parse().ok()?,
    };
    Some(Decimal { coefficient, scale })
}

fn keyword(word: &str) -> Option<Tok> {
    Some(match word {
        "fn" => Tok::Fn,
        "struct" => Tok::Struct,
        "enum" => Tok::Enum,
        "const" => Tok::Const,
        "match" => Tok::Match,
        "mut" => Tok::Mut,
        "take" => Tok::Take,
        "let" => Tok::Let,
        "var" => Tok::Var,
        "return" => Tok::Return,
        "if" => Tok::If,
        "else" => Tok::Else,
        "while" => Tok::While,
        "for" => Tok::For,
        "in" => Tok::In,
        "break" => Tok::Break,
        "continue" => Tok::Continue,
        "import" => Tok::Import,
        "pub" => Tok::Pub,
        "trait" => Tok::Trait,
        "private" => Tok::Private,
        "scope" => Tok::Scope,
        "spawn" => Tok::Spawn,
        "self" => Tok::This,
        "true" => Tok::True,
        "false" => Tok::False,
        _ => return None,
    })
}
