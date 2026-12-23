//! Hand-written recursive descent, with precedence climbing for expressions.
//!
//! Statements end at a line break. An expression continues onto the next line
//! if that line starts with a binary operator other than `-`, or anywhere
//! inside parentheses.

use crate::ast::*;
use crate::lexer::{StrTok, Tok, Token};
use crate::{Diagnostic, Span};

/// Nesting limit for blocks and expressions.
const MAX_DEPTH: u32 = 100;
/// Height limit for expression trees; long `a + b + c ...` chains are tall.
const MAX_HEIGHT: u32 = 250;

/// Words set aside for features that do not exist yet.
const RESERVED: &[&str] = &[
    "struct", "enum", "match", "trait", "impl", "import", "pub", "const", "mut", "take", "scope",
    "spawn", "actor", "unsafe",
];

/// Marks that an error was already added to the diagnostics.
struct Reported;
type Parse<T> = Result<T, Reported>;

pub fn parse(tokens: &[Token], diags: &mut Vec<Diagnostic>) -> Program {
    let mut p = Parser {
        tokens,
        pos: 0,
        depth: 0,
        parens: 0,
        diags,
    };
    let mut program = Program::default();
    while p.peek() != &Tok::Eof {
        let start = p.pos;
        match p.func() {
            Ok(func) => program.funcs.push(func),
            Err(Reported) => {
                p.depth = 0;
                p.parens = 0;
                p.skip_item(start);
            }
        }
    }
    program
}

struct Parser<'t, 'd> {
    /// Always ends with `Eof`.
    tokens: &'t [Token],
    pos: usize,
    depth: u32,
    /// How many parentheses we are inside; line breaks are ignored there.
    parens: u32,
    diags: &'d mut Vec<Diagnostic>,
}

impl<'t> Parser<'t, '_> {
    fn token(&self) -> &'t Token {
        &self.tokens[self.pos]
    }

    fn peek(&self) -> &'t Tok {
        &self.token().tok
    }

    fn span(&self) -> Span {
        self.token().span
    }

    fn prev_span(&self) -> Span {
        self.tokens[self.pos.saturating_sub(1)].span
    }

    fn advance(&mut self) -> &'t Token {
        let token = self.token();
        if token.tok != Tok::Eof {
            self.pos += 1;
        }
        token
    }

    fn eat(&mut self, tok: &Tok) -> bool {
        let found = self.peek() == tok;
        if found {
            self.advance();
        }
        found
    }

    fn fail<T>(&mut self, diag: Diagnostic) -> Parse<T> {
        self.diags.push(diag);
        Err(Reported)
    }

    fn unexpected<T>(&mut self, wanted: &str) -> Parse<T> {
        let found = describe(self.peek());
        let mut diag = Diagnostic::new(
            "E0201",
            self.span(),
            format!("expected {wanted}, found {found}"),
            format!("expected {wanted}"),
        );
        if let Tok::Ident(word) = self.peek() {
            if let Some(help) = word_help(word) {
                diag = diag.help(help);
            }
        } else if self.peek() == &Tok::Assign && wanted == "`{`" {
            diag = diag.help("to compare two values, use `==`");
        }
        self.fail(diag)
    }

    fn expect(&mut self, tok: Tok) -> Parse<Span> {
        if self.peek() == &tok {
            Ok(self.advance().span)
        } else {
            self.unexpected(&describe(&tok))
        }
    }

    fn ident(&mut self, what: &str) -> Parse<Ident> {
        match self.peek() {
            Tok::Ident(name) if word_help(name).is_none() => {
                let span = self.advance().span;
                Ok(Ident {
                    name: name.clone(),
                    span,
                })
            }
            _ => self.unexpected(what),
        }
    }

    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Parse<T>) -> Parse<T> {
        if self.depth == MAX_DEPTH {
            return self.fail(Diagnostic::new(
                "E0202",
                self.span(),
                "code is nested too deeply",
                "split this into smaller functions",
            ));
        }
        self.depth += 1;
        let result = parse(self);
        self.depth -= 1;
        result
    }

    // Items

    /// After an error, moves to the next line outside any braces.
    fn skip_item(&mut self, start: usize) {
        let mut braces = 0u32;
        loop {
            let token = self.token();
            match token.tok {
                Tok::Eof => return,
                _ if braces == 0 && token.newline && self.pos > start => return,
                Tok::LBrace => braces += 1,
                Tok::RBrace => braces = braces.saturating_sub(1),
                _ => {}
            }
            self.advance();
        }
    }

    fn func(&mut self) -> Parse<Func> {
        if self.peek() != &Tok::Fn {
            return self.unexpected("a function");
        }
        self.advance();
        let name = self.ident("a function name")?;
        self.expect(Tok::LParen)?;
        let mut params = Vec::new();
        while self.peek() != &Tok::RParen {
            let name = self.ident("a parameter name")?;
            self.expect(Tok::Colon)?;
            let ty = self.ident("a type")?;
            params.push(Param { name, ty });
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        self.expect(Tok::RParen)?;
        let ret = if self.eat(&Tok::Arrow) {
            Some(self.ident("a return type")?)
        } else {
            None
        };
        let body = self.block()?;
        Ok(Func {
            name,
            params,
            ret,
            body,
        })
    }

    // Statements

    fn block(&mut self) -> Parse<Block> {
        self.nested(|p| {
            let open = p.expect(Tok::LBrace)?;
            let mut stmts = Vec::new();
            loop {
                match p.peek() {
                    Tok::RBrace => break,
                    Tok::Eof => {
                        let diag =
                            Diagnostic::new("E0203", open, "unclosed block", "this `{` has no `}`");
                        return p.fail(diag);
                    }
                    _ => {}
                }
                let (start, depth) = (p.pos, p.depth);
                match p.stmt() {
                    Ok(stmt) => stmts.push(stmt),
                    Err(Reported) => {
                        p.depth = depth;
                        p.parens = 0;
                        p.skip_stmt(start);
                    }
                }
            }
            let close = p.advance().span;
            Ok(Block {
                stmts,
                span: open.to(close),
            })
        })
    }

    /// After an error, moves to the next line that could start a statement.
    fn skip_stmt(&mut self, start: usize) {
        let mut braces = 0u32;
        loop {
            let token = self.token();
            match token.tok {
                Tok::Eof => return,
                Tok::RBrace if braces == 0 => return,
                _ if braces == 0 && token.newline && self.pos > start => return,
                Tok::LBrace => braces += 1,
                Tok::RBrace => braces -= 1,
                _ => {}
            }
            self.advance();
        }
    }

    fn stmt(&mut self) -> Parse<Stmt> {
        let start = self.span();
        let kind = match self.peek() {
            Tok::Let | Tok::Var => {
                let mutable = self.advance().tok == Tok::Var;
                let name = self.ident("a variable name")?;
                let ty = if self.eat(&Tok::Colon) {
                    Some(self.ident("a type")?)
                } else {
                    None
                };
                self.expect(Tok::Assign)?;
                let init = self.expr()?;
                self.end_of_stmt()?;
                StmtKind::Let {
                    name,
                    ty,
                    mutable,
                    init,
                }
            }
            Tok::Return => {
                self.advance();
                let value = if self.at_end_of_stmt() {
                    None
                } else {
                    Some(self.expr()?)
                };
                self.end_of_stmt()?;
                StmtKind::Return(value)
            }
            Tok::If => self.if_stmt()?,
            Tok::While => {
                self.advance();
                let cond = self.expr()?;
                let body = self.block()?;
                StmtKind::While { cond, body }
            }
            Tok::For => {
                self.advance();
                let name = self.ident("a variable name")?;
                self.expect(Tok::In)?;
                let start = self.expr()?;
                self.expect(Tok::DotDot)?;
                let end = self.expr()?;
                let body = self.block()?;
                StmtKind::For {
                    name,
                    start,
                    end,
                    body,
                }
            }
            Tok::Break => {
                self.advance();
                self.end_of_stmt()?;
                StmtKind::Break
            }
            Tok::Continue => {
                self.advance();
                self.end_of_stmt()?;
                StmtKind::Continue
            }
            _ => self.expr_stmt()?,
        };
        let mut span = start.to(self.prev_span());
        // A trailing `;` is not part of the statement.
        if self.pos > 0 && self.tokens[self.pos - 1].tok == Tok::Semi {
            span.end -= 1;
        }
        Ok(Stmt { kind, span })
    }

    fn if_stmt(&mut self) -> Parse<StmtKind> {
        let mut arms = Vec::new();
        loop {
            self.expect(Tok::If)?;
            let cond = self.expr()?;
            arms.push((cond, self.block()?));
            if !self.eat(&Tok::Else) {
                return Ok(StmtKind::If {
                    arms,
                    otherwise: None,
                });
            }
            if self.peek() != &Tok::If {
                let otherwise = Some(self.block()?);
                return Ok(StmtKind::If { arms, otherwise });
            }
        }
    }

    fn expr_stmt(&mut self) -> Parse<StmtKind> {
        let target = self.expr()?;
        let op = match self.peek() {
            Tok::Assign => None,
            Tok::PlusAssign => Some(BinOp::Add),
            Tok::MinusAssign => Some(BinOp::Sub),
            Tok::StarAssign => Some(BinOp::Mul),
            Tok::SlashAssign => Some(BinOp::Div),
            Tok::PercentAssign => Some(BinOp::Rem),
            _ => {
                self.end_of_stmt()?;
                return Ok(StmtKind::Expr(target));
            }
        };
        let ExprKind::Name(name) = target.kind else {
            let diag = Diagnostic::new(
                "E0204",
                target.span,
                "cannot assign to this",
                "only a variable can be assigned to",
            );
            return self.fail(diag);
        };
        self.advance();
        let value = self.expr()?;
        self.end_of_stmt()?;
        Ok(StmtKind::Assign {
            name: Ident {
                name,
                span: target.span,
            },
            op,
            value,
        })
    }

    fn at_end_of_stmt(&self) -> bool {
        self.token().newline || matches!(self.peek(), Tok::RBrace | Tok::Semi)
    }

    fn end_of_stmt(&mut self) -> Parse<()> {
        if !self.at_end_of_stmt() {
            return self.unexpected("a new line");
        }
        self.eat(&Tok::Semi);
        Ok(())
    }

    // Expressions

    fn expr(&mut self) -> Parse<Expr> {
        self.nested(|p| p.binary(0))
    }

    fn binary(&mut self, min_power: u8) -> Parse<Expr> {
        let mut left = self.unary()?;
        loop {
            let token = self.token();
            let Some((op, power)) = binary_op(&token.tok) else {
                return Ok(left);
            };
            if token.newline && self.parens == 0 && op == BinOp::Sub {
                return Ok(left);
            }
            if power < min_power {
                return Ok(left);
            }
            self.advance();
            let right = self.binary(power + 1)?;
            let span = left.span.to(right.span);
            let height = 1 + left.height.max(right.height);
            left = self.node(
                ExprKind::Binary(op, Box::new(left), Box::new(right)),
                span,
                height,
            )?;

            let comparison = |power| power == EQUALITY || power == ORDERING;
            let next = self.token();
            if comparison(power)
                && let Some((_, next_power)) = binary_op(&next.tok)
                && comparison(next_power)
            {
                let diag = Diagnostic::new(
                    "E0205",
                    next.span,
                    "comparisons cannot be chained",
                    "second comparison here",
                )
                .help("write `a < b && b < c`, or add parentheses");
                return self.fail(diag);
            }
        }
    }

    fn unary(&mut self) -> Parse<Expr> {
        let start = self.span();
        let op = match self.peek() {
            Tok::Minus => UnOp::Neg,
            Tok::Bang => UnOp::Not,
            _ => return self.primary(),
        };
        self.advance();
        // Fold the sign in here so that the smallest Int can be written.
        if let (UnOp::Neg, &Tok::Int(n)) = (op, self.peek())
            && n <= i64::MIN.unsigned_abs()
        {
            let span = start.to(self.advance().span);
            return self.node(ExprKind::Int((n as i64).wrapping_neg()), span, 1);
        }
        let operand = self.nested(Self::unary)?;
        let span = start.to(operand.span);
        let height = 1 + operand.height;
        self.node(ExprKind::Unary(op, Box::new(operand)), span, height)
    }

    fn primary(&mut self) -> Parse<Expr> {
        let span = self.span();
        let kind = match self.peek() {
            &Tok::Int(n) => {
                let Ok(n) = i64::try_from(n) else {
                    let diag = Diagnostic::new(
                        "E0103",
                        span,
                        "number is too large for Int",
                        "the largest Int is 9223372036854775807",
                    );
                    return self.fail(diag);
                };
                ExprKind::Int(n)
            }
            &Tok::Float(f) => ExprKind::Float(f),
            Tok::True => ExprKind::Bool(true),
            Tok::False => ExprKind::Bool(false),
            Tok::Str(parts) => return self.string(parts),
            Tok::Ident(_) => return self.name_or_call(),
            Tok::LParen => {
                self.advance();
                self.parens += 1;
                let mut inner = self.expr()?;
                let close = self.expect(Tok::RParen)?;
                self.parens -= 1;
                inner.span = span.to(close);
                return Ok(inner);
            }
            _ => return self.unexpected("an expression"),
        };
        self.advance();
        self.node(kind, span, 1)
    }

    fn string(&mut self, parts: &'t [StrTok]) -> Parse<Expr> {
        let span = self.advance().span;
        let mut out = Vec::new();
        let mut height = 1;
        for part in parts {
            out.push(match part {
                StrTok::Text(text) => StrPart::Text(text.clone()),
                StrTok::Hole(tokens) => {
                    let mut hole = Parser {
                        tokens,
                        pos: 0,
                        depth: self.depth,
                        parens: 1,
                        diags: self.diags,
                    };
                    let expr = hole.expr()?;
                    if hole.peek() != &Tok::Eof {
                        return hole.unexpected("`}`");
                    }
                    height = height.max(1 + expr.height);
                    StrPart::Expr(expr)
                }
            });
        }
        self.node(ExprKind::Str(out), span, height)
    }

    fn name_or_call(&mut self) -> Parse<Expr> {
        let name = self.ident("an expression")?;
        let next = self.token();
        if next.tok != Tok::LParen || (next.newline && self.parens == 0) {
            let span = name.span;
            return self.node(ExprKind::Name(name.name), span, 1);
        }
        self.advance();
        self.parens += 1;
        let mut args = Vec::new();
        let mut height = 1;
        while self.peek() != &Tok::RParen {
            let arg = self.expr()?;
            height = height.max(1 + arg.height);
            args.push(arg);
            if !self.eat(&Tok::Comma) {
                break;
            }
        }
        let close = self.expect(Tok::RParen)?;
        self.parens -= 1;
        let span = name.span.to(close);
        self.node(ExprKind::Call { name, args }, span, height)
    }

    fn node(&mut self, kind: ExprKind, span: Span, height: u32) -> Parse<Expr> {
        if height > MAX_HEIGHT {
            return self.fail(Diagnostic::new(
                "E0202",
                span,
                "expression is too long",
                "split this into several variables",
            ));
        }
        Ok(Expr { kind, span, height })
    }
}

const EQUALITY: u8 = 3;
const ORDERING: u8 = 4;

fn binary_op(tok: &Tok) -> Option<(BinOp, u8)> {
    Some(match tok {
        Tok::OrOr => (BinOp::Or, 1),
        Tok::AndAnd => (BinOp::And, 2),
        Tok::EqEq => (BinOp::Eq, EQUALITY),
        Tok::NotEq => (BinOp::Ne, EQUALITY),
        Tok::Lt => (BinOp::Lt, ORDERING),
        Tok::Le => (BinOp::Le, ORDERING),
        Tok::Gt => (BinOp::Gt, ORDERING),
        Tok::Ge => (BinOp::Ge, ORDERING),
        Tok::Plus => (BinOp::Add, 5),
        Tok::Minus => (BinOp::Sub, 5),
        Tok::Star => (BinOp::Mul, 6),
        Tok::Slash => (BinOp::Div, 6),
        Tok::Percent => (BinOp::Rem, 6),
        _ => return None,
    })
}

/// Explains words that cannot be used as names.
fn word_help(word: &str) -> Option<String> {
    if word == "async" || word == "await" {
        return Some(format!(
            "Common Sense has no `{word}`: any function may wait, and only its own task is paused"
        ));
    }
    RESERVED
        .contains(&word)
        .then(|| format!("`{word}` is reserved for a feature that is not implemented yet"))
}

fn describe(tok: &Tok) -> String {
    let text = match tok {
        Tok::Ident(name) => return format!("`{name}`"),
        Tok::Int(_) | Tok::Float(_) => "a number",
        Tok::Str(_) => "a string",
        Tok::Eof => "the end of the code",
        Tok::Fn => "`fn`",
        Tok::Let => "`let`",
        Tok::Var => "`var`",
        Tok::Return => "`return`",
        Tok::If => "`if`",
        Tok::Else => "`else`",
        Tok::While => "`while`",
        Tok::For => "`for`",
        Tok::In => "`in`",
        Tok::Break => "`break`",
        Tok::Continue => "`continue`",
        Tok::True => "`true`",
        Tok::False => "`false`",
        Tok::LParen => "`(`",
        Tok::RParen => "`)`",
        Tok::LBrace => "`{`",
        Tok::RBrace => "`}`",
        Tok::Comma => "`,`",
        Tok::Colon => "`:`",
        Tok::Semi => "`;`",
        Tok::Arrow => "`->`",
        Tok::DotDot => "`..`",
        Tok::Assign => "`=`",
        Tok::PlusAssign => "`+=`",
        Tok::MinusAssign => "`-=`",
        Tok::StarAssign => "`*=`",
        Tok::SlashAssign => "`/=`",
        Tok::PercentAssign => "`%=`",
        Tok::Plus => "`+`",
        Tok::Minus => "`-`",
        Tok::Star => "`*`",
        Tok::Slash => "`/`",
        Tok::Percent => "`%`",
        Tok::EqEq => "`==`",
        Tok::NotEq => "`!=`",
        Tok::Lt => "`<`",
        Tok::Le => "`<=`",
        Tok::Gt => "`>`",
        Tok::Ge => "`>=`",
        Tok::AndAnd => "`&&`",
        Tok::OrOr => "`||`",
        Tok::Bang => "`!`",
    };
    text.to_string()
}
